use std::path::PathBuf;
use std::process;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::data::{Row, Status};
use crate::platform;

pub const PENDING_ORDER: &str = "COALESCE(queue_order,id),id";

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn open() -> Result<Connection> {
    let db = open_for_migration()?;
    ensure!(
        get(&db, crate::migrate::JOURNAL)?.is_empty(),
        "存在未完成的文件迁移，请先执行 javq migrate --recover"
    );
    Ok(db)
}

pub fn open_for_migration() -> Result<Connection> {
    let mut db = Connection::open("queue.db")?;
    db.busy_timeout(Duration::from_secs(8))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    migrate(&mut db)?;
    Ok(db)
}

fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(include_str!("schema.sql"))?;
    for (name, kind) in [
        ("stage", "TEXT"),
        ("stage_pct", "REAL"),
        ("stage_timings", "TEXT"),
        ("out_size", "INTEGER"),
        ("queue_order", "INTEGER"),
        ("custom_output_key", "TEXT"),
    ] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('jobs') WHERE name=?)",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(&format!("ALTER TABLE jobs ADD COLUMN {name} {kind}"))?;
        }
    }
    // These indexes depend on columns that were missing in older queues.
    tx.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_jobs_order ON jobs(status,{PENDING_ORDER});
         CREATE UNIQUE INDEX IF NOT EXISTS idx_custom_outputs ON jobs(custom_output_key)
         WHERE custom_output_key IS NOT NULL;"
    ))?;
    tx.commit()?;
    Ok(())
}

pub fn get(db: &Connection, key: &str) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT COALESCE(value,'') FROM meta WHERE key=?",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

pub fn set(db: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [key,value],
    )?;
    Ok(())
}

pub fn owner(db: &Connection, stale: f64) -> Result<Option<u32>> {
    let Ok(pid) = get(db, "worker_pid")?.parse::<u32>() else {
        return Ok(None);
    };
    let Some(current) = platform::identity(pid)? else {
        return Ok(None);
    };
    let token = get(db, "worker_identity")?;
    let alive = if !token.is_empty() {
        token == current
    } else {
        get(db, "worker_heartbeat")?
            .parse::<f64>()
            .is_ok_and(|time| now() - time <= stale)
    };
    Ok(alive.then_some(pid))
}

pub fn clear_child(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE meta SET value='' WHERE key IN ('jasna_pid','jasna_identity','jasna_command')",
        [],
    )?;
    Ok(())
}

pub fn acquire(db: &mut Connection, stale: f64) -> Result<()> {
    claim(db, stale, false)
}

pub fn resume(db: &mut Connection, stale: f64) -> Result<()> {
    claim(db, stale, true)
}

fn claim(db: &mut Connection, stale: f64, continuing: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        get(&tx, crate::migrate::JOURNAL)?.is_empty(),
        "文件迁移未完成"
    );
    if let Some(pid) = owner(&tx, stale)? {
        anyhow::bail!("已有队列 worker 在运行 (PID {pid})");
    }
    if continuing {
        ensure!(
            platform::INTERRUPTS.load(std::sync::atomic::Ordering::SeqCst) == 0,
            "继续已取消"
        );
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE status='pending')",
                [],
                |r| r.get::<_, bool>(0)
            )?,
            "暂无待处理任务"
        );
    }
    if let Ok(pid) = get(&tx, "jasna_pid")?.parse::<u32>() {
        let token = get(&tx, "jasna_identity")?;
        if let Some(live) = platform::identity(pid)? {
            ensure!(
                !token.is_empty(),
                "旧子进程 PID {pid} 缺少创建时间，无法安全接管"
            );
            if token == live {
                ensure!(pid != process::id(), "旧子进程 PID 指向当前进程");
                platform::terminate_tree(pid, &token)?;
            }
        }
    }
    clear_child(&tx)?;
    tx.execute(
        "UPDATE jobs SET status='pending' WHERE status='running'",
        [],
    )?;
    let pid = process::id();
    set(&tx, "worker_pid", &pid.to_string())?;
    set(
        &tx,
        "worker_identity",
        &platform::identity(pid)?.unwrap_or_default(),
    )?;
    set(&tx, "worker_heartbeat", &now().to_string())?;
    set(&tx, "stop_flag", "")?;
    tx.commit()?;
    Ok(())
}

fn clear_lock(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE meta SET value=''
         WHERE key IN ('worker_pid','worker_identity','worker_heartbeat','stop_flag')",
        [],
    )?;
    Ok(())
}

pub fn release(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get(&tx, "worker_pid")? == process::id().to_string() {
        clear_lock(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn stop(db: &mut Connection, stale: f64, immediate: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(pid) = owner(&tx, stale)? {
        let immediate = immediate || get(&tx, "stop_flag")? == "now";
        set(&tx, "stop_flag", if immediate { "now" } else { "graceful" })?;
        tx.commit()?;
        println!(
            "已通知 worker (PID {pid}) {}",
            if immediate {
                "立即中断并保留断点"
            } else {
                "完成当前任务后停止"
            }
        );
    } else {
        clear_lock(&tx)?;
        tx.commit()?;
        println!("当前没有运行中的 worker，无需停止");
    }
    Ok(())
}

pub struct Job {
    pub id: i64,
    pub src: PathBuf,
    pub out: Option<PathBuf>,
    pub custom_output: bool,
    pub attempts: u32,
}

pub fn next(db: &Connection) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        &format!(
            "SELECT id,src_path,NULLIF(out_path,''),attempts,custom_output_key IS NOT NULL
         FROM jobs WHERE status='pending' ORDER BY {PENDING_ORDER} LIMIT 1"
        ),
        [],
        |r| {
            Ok(Job {
                id: r.get(0)?,
                src: r.get::<_, String>(1)?.into(),
                out: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
                attempts: r.get(3)?,
                custom_output: r.get(4)?,
            })
        },
    )
    .optional()
}

#[derive(Clone, Default)]
pub struct Summary {
    pub pending: u64,
    pub running: u64,
    pub done: u64,
    pub failed: u64,
    pub skipped: u64,
    pub bytes: f64,
    pub seconds_per_byte: Option<f64>,
    pub unknown: bool,
    pub max_id: i64,
    pub failure: Option<(i64, String)>,
}

pub fn summary(db: &Connection) -> Result<Summary> {
    let tx = db.unchecked_transaction()?;
    let mut s = Summary::default();
    {
        let mut stmt =
            tx.prepare("SELECT status,COUNT(*),TOTAL(src_size),COUNT(CASE WHEN src_size>0 THEN 1 END),MAX(id) FROM jobs GROUP BY status")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let count = row.get(1)?;
            s.max_id = s.max_id.max(row.get(4)?);
            match row.get::<_, String>(0)?.as_str() {
                "done" => s.done = count,
                "failed" => s.failed = count,
                "skipped" => s.skipped = count,
                "running" => s.running = count,
                "pending" => {
                    s.pending = count;
                    s.bytes = row.get(2)?;
                    s.unknown = row.get::<_, u64>(3)? != count;
                }
                _ => {}
            }
        }
    }
    s.seconds_per_byte = tx.query_row(
        "SELECT TOTAL(finished_at-started_at)/TOTAL(src_size) FROM jobs
         WHERE status='done' AND finished_at>started_at AND src_size>0",
        [],
        |r| r.get(0),
    )?;
    s.failure = tx
        .query_row(
            "SELECT id,src_path FROM jobs WHERE status='failed' ORDER BY id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    tx.commit()?;
    Ok(s)
}

pub fn retry(db: &Connection, id: Option<i64>) -> Result<()> {
    let n = db.execute(
        "UPDATE jobs SET status='pending',attempts=0,error=NULL,exit_code=NULL,finished_at=NULL
         WHERE (?1 IS NULL OR id=?1) AND status IN ('failed','skipped')",
        [id],
    )?;
    println!("已重置 {n} 个失败或跳过的任务");
    Ok(())
}

pub fn skip(db: &Connection, id: i64) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE jobs SET status='skipped' WHERE id=? AND status IN ('pending','failed')",
        [id],
    )
}

fn edit<'a>(
    db: &'a mut Connection,
    selected: &[Row],
    expected: Status,
    running: bool,
    stale: f64,
) -> Result<Transaction<'a>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let holder = owner(&tx, stale)?;
    ensure!(holder == running.then(process::id), "执行权已变化，已刷新");
    ensure!(
        platform::INTERRUPTS.load(std::sync::atomic::Ordering::SeqCst) == 0,
        "操作已取消"
    );
    if running {
        ensure!(get(&tx, "stop_flag")?.is_empty(), "正在停止");
    }
    ensure!(!selected.is_empty(), "未选择任务");
    ensure!(
        Row::unchanged(&tx, selected, expected)?,
        "任务状态已变化，已刷新"
    );
    Ok(tx)
}

pub fn change(
    db: &mut Connection,
    selected: &[Row],
    expected: Status,
    running: bool,
    stale: f64,
) -> Result<()> {
    let tx = edit(db, selected, expected, running, stale)?;
    let ids = serde_json::to_string(&selected.iter().map(|row| row.id).collect::<Vec<_>>())?;
    let n = match expected {
        Status::Pending => tx.execute(
            "UPDATE jobs SET status='skipped',error='手动跳过',finished_at=?2
             WHERE id IN (SELECT value FROM json_each(?1)) AND status='pending'",
            params![ids, now()],
        )?,
        Status::Done | Status::Failed | Status::Skipped => tx.execute(
            "UPDATE jobs SET status='pending',attempts=0,error=NULL,exit_code=NULL,finished_at=NULL,out_size=NULL,
             progress=CASE WHEN status='done' THEN 0 ELSE progress END
             WHERE id IN (SELECT value FROM json_each(?1)) AND status=?2",
            params![ids, expected.key()],
        )?,
        Status::Running => 0,
    };
    ensure!(n == selected.len(), "任务状态已变化，已刷新");
    tx.commit()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
pub struct OutputPath(String);

// Run outside the dashboard event loop. Even a metadata check on an
// unavailable network drive can take longer than the worker heartbeat.
pub fn check_output(path: &str) -> Result<OutputPath> {
    ensure!(
        !path.ends_with(['/', '\\', ' ', '.']),
        "输出路径须以文件名结尾"
    );
    let path = PathBuf::from(path);
    ensure!(path.is_absolute(), "请输入绝对输出路径");
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    ensure!(
        path.extension().is_some_and(|s| !s.is_empty())
            && !name.contains(['<', '>', ':', '"', '|', '?', '*'])
            && !name.contains(char::is_control),
        "请输入包含扩展名的有效输出文件名"
    );
    ensure!(
        path.parent().is_some_and(|p| p.is_dir()),
        "输出目录不存在或无法访问"
    );
    ensure!(!path.try_exists()? || path.is_file(), "输出路径不是文件");
    let path = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("输出路径无效"))?;
    Ok(OutputPath(path.to_owned()))
}

pub fn set_output(
    db: &mut Connection,
    selected: &Row,
    OutputPath(path): &OutputPath,
    running: bool,
    stale: f64,
) -> Result<()> {
    let key = crate::scan::path_key(path);
    ensure!(
        key != crate::scan::path_key(&selected.src),
        "输出不能与输入相同"
    );
    let tx = edit(
        db,
        std::slice::from_ref(selected),
        Status::Pending,
        running,
        stale,
    )?;
    let conflict: bool = tx.query_row(
        r"SELECT EXISTS(SELECT 1 FROM jobs WHERE id<>?1 AND
            (src_key=?2 OR custom_output_key=?2 OR lower(replace(out_path,'/','\'))=?2))",
        params![selected.id, key],
        |r| r.get(0),
    )?;
    ensure!(!conflict, "路径已被其他任务使用");
    tx.execute(
        "UPDATE jobs SET out_path=?,custom_output_key=? WHERE id=?",
        params![path, key, selected.id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Rotate only the affected pending slots. Their keys remain a permutation of
/// job IDs, so retries keep their slot and fresh inserts always append.
pub fn move_pending(
    db: &mut Connection,
    selected: &Row,
    target: usize,
    running: bool,
    stale: f64,
) -> Result<()> {
    let tx = edit(
        db,
        std::slice::from_ref(selected),
        Status::Pending,
        running,
        stale,
    )?;
    let from = selected.queue_order.unwrap_or(selected.id);
    let to: i64 = tx
        .query_row(
            &format!(
                "SELECT COALESCE(queue_order,id) FROM jobs WHERE status='pending'
                  ORDER BY {PENDING_ORDER} LIMIT 1 OFFSET ?"
            ),
            [target],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("目标位置已变化，已刷新"))?;
    if from != to {
        let mut slots = tx.prepare(&format!(
            "SELECT id,COALESCE(queue_order,id) FROM jobs WHERE status='pending'
             AND COALESCE(queue_order,id) BETWEEN ? AND ? ORDER BY {PENDING_ORDER}"
        ))?;
        let rows = slots
            .query_map([from.min(to), from.max(to)], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut update = tx.prepare("UPDATE jobs SET queue_order=NULLIF(?1,id) WHERE id=?2")?;
        let offset = if from < to { 1 } else { rows.len() - 1 };
        for (i, &(_, slot)) in rows.iter().enumerate() {
            let id = rows[(i + offset) % rows.len()].0;
            update.execute(params![slot, id])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Pack towards the leading edge of the move, then shift the entire block.
/// Positions among the unmarked rows are also valid insertion indices.
pub fn shift_pending(
    db: &mut Connection,
    marked: &mut [Row],
    delta: isize,
    limit: usize,
    running: bool,
    stale: f64,
) -> Result<()> {
    let tx = edit(db, marked, Status::Pending, running, stale)?;
    let slots = tx
        .prepare(&format!(
            "SELECT id,COALESCE(queue_order,id) FROM jobs WHERE status='pending'
         ORDER BY {PENDING_ORDER} LIMIT ?"
        ))?
        .query_map([limit], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut orders = marked
        .iter()
        .map(|r| (r.id, r.queue_order))
        .collect::<std::collections::HashMap<_, _>>();
    let mut block = Vec::with_capacity(marked.len());
    let mut ids = Vec::with_capacity(slots.len());
    let mut start = 0;
    for &(id, _) in &slots {
        if orders.contains_key(&id) {
            if block.is_empty() || delta > 0 {
                start = ids.len();
            }
            block.push(id);
        } else {
            ids.push(id);
        }
    }
    ensure!(block.len() == marked.len(), "选中任务已离开列表");
    let target = start.saturating_add_signed(delta).min(ids.len());
    ids.splice(target..target, block);
    {
        let mut update = tx.prepare("UPDATE jobs SET queue_order=?1 WHERE id=?2")?;
        for ((original, slot), id) in slots.into_iter().zip(ids) {
            if original != id {
                let order = (slot != id).then_some(slot);
                update.execute(params![order, id])?;
                if let Some(value) = orders.get_mut(&id) {
                    *value = order;
                }
            }
        }
    }
    tx.commit()?;
    for row in marked {
        row.queue_order = orders[&row.id];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, data::Data, scan::Rules};
    use std::fs;

    fn config() -> Config {
        serde_json::from_str(include_str!("../defaults.json")).unwrap()
    }

    #[test]
    fn test_db_legacy_migration_lock_and_recovery() -> anyhow::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let legacy = include_str!("schema.sql")
            .lines()
            .filter(|l| {
                !l.trim().starts_with("stage")
                    && !l.contains("out_size")
                    && !l.contains("queue_order")
                    && !l.contains("custom_output_key")
            })
            .collect::<Vec<_>>()
            .join("\n");
        db.execute_batch(&legacy)?;
        db.execute_batch("INSERT INTO jobs(id,src_path,src_key,out_path,status,attempts) VALUES(89,'A','a','saved','running',2)")?;
        migrate(&mut db)?;
        migrate(&mut db)?;
        assert_eq!(Row::load(&db, 89)?.out_size, None);
        set(&db, "jasna_pid", &std::process::id().to_string())?;
        set(&db, "jasna_identity", "old-token")?;
        acquire(&mut db, 60.)?;
        let job = next(&db)?.unwrap();
        assert_eq!((job.id, job.attempts), (89, 2));
        assert!(!job.custom_output);
        assert_eq!(job.out.unwrap().to_str(), Some("saved"));
        set(&db, "worker_heartbeat", "0")?;
        assert!(acquire(&mut db, 60.).is_err());
        stop(&mut db, 60., true)?;
        assert_eq!(get(&db, "stop_flag")?, "now");
        release(&mut db)?;
        assert_eq!(get(&db, "worker_pid")?, "");
        Ok(())
    }

    #[test]
    fn pending_order_follows_ids_across_pages_and_retries() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        migrate(&mut db)?;
        db.execute_batch(
            "INSERT INTO jobs(src_key,src_path) VALUES ('a','a'),('b','b'),('c','c'),('d','d');
             UPDATE jobs SET status='failed' WHERE id=2;",
        )?;
        let mut data = Data::new(&config());
        data.refresh(&db, Some(2), true)?;
        let first = Row::load(&db, 1)?;
        let failed = Row::load(&db, 2)?;
        assert!(move_pending(&mut db, &failed, 0, false, 60.).is_err());
        assert!(move_pending(&mut db, &first, 3, false, 60.).is_err());
        move_pending(&mut db, &first, 2, false, 60.)?;
        assert!(move_pending(&mut db, &first, 1, false, 60.).is_err());
        assert_eq!(next(&db)?.unwrap().id, 3);
        let page = data.page(&db, Status::Pending, false, 0, Some(1), 0..2)?;
        assert_eq!(
            (page.offset, page.selected, page.row().unwrap().id),
            (1, 2, 1)
        );
        let page = data.page(&db, Status::Pending, true, 0, Some(4), 0..2)?;
        assert_eq!(
            (page.total, page.selected, page.row().unwrap().id),
            (2, 1, 4)
        );
        move_pending(&mut db, page.row().unwrap(), 0, false, 60.)?;
        assert_eq!(next(&db)?.unwrap().id, 4);
        retry(&db, Some(2))?;
        db.execute("INSERT INTO jobs(src_key,src_path) VALUES ('e','e')", [])?;
        data.refresh(&db, None, true)?;
        let page = data.page(&db, Status::Pending, false, 0, None, 0..10)?;
        assert_eq!(
            page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [4, 2, 3, 1, 5]
        );
        acquire(&mut db, 60.)?;
        assert!(move_pending(&mut db, page.row().unwrap(), 1, false, 60.).is_err());
        set(&db, "stop_flag", "now")?;
        assert!(move_pending(&mut db, page.row().unwrap(), 1, true, 60.).is_err());
        assert_eq!(next(&db)?.unwrap().id, 4);
        Ok(())
    }

    #[test]
    fn custom_output_is_checked_preserved_and_excluded_from_scan() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cfg = config();
        cfg.scan.input_root = dir.path().to_owned();
        let rules = Rules::new(&cfg);
        let mut db = Connection::open_in_memory()?;
        migrate(&mut db)?;
        fs::write(dir.path().join("a.mp4"), "a")?;
        fs::write(dir.path().join("b.mp4"), "b")?;
        rules.scan(&cfg, Some(&mut db))?;
        let first = Row::load(&db, 1)?;
        let second = Row::load(&db, 2)?;
        for invalid in ["", "relative.mp4", "foo\\"] {
            assert!(check_output(invalid).is_err());
        }
        for conflict in [&first.src, &second.src] {
            assert!(set_output(&mut db, &first, &check_output(conflict)?, false, 60.).is_err());
        }
        let custom = dir.path().join("自定义 01.mp4");
        let path = &check_output(custom.to_str().unwrap())?;
        set_output(&mut db, &first, path, false, 60.)?;
        assert!(set_output(&mut db, &first, path, false, 60.).is_err());
        assert!(set_output(&mut db, &second, path, false, 60.).is_err());
        let edited = Row::load(&db, 1)?;
        change(&mut db, &[edited], Status::Pending, false, 60.)?;
        retry(&db, Some(1))?;
        let job = next(&db)?.unwrap();
        assert!(job.custom_output);
        assert_eq!(job.out.as_deref(), Some(custom.as_path()));
        fs::write(dir.path().join("a_restored.mp4"), "legacy")?;
        let resolve = || rules.output(&job.src, job.out.as_deref(), job.custom_output);
        assert_eq!(resolve()?, (custom.clone(), None));
        fs::write(&custom, "keep")?;
        assert_eq!(resolve()?.1.as_ref(), Some(&custom));
        rules.scan(&cfg, Some(&mut db))?;
        assert_eq!(summary(&db)?.pending, 2);
        assert_eq!(fs::read(custom)?, b"keep");
        Ok(())
    }
}
