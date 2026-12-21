//! Explicit, offline migration. A committed SQLite undo record bridges the
//! gap between NTFS renames and the transaction that updates the queue.
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::MoveFileW;

use crate::{
    config::Config,
    db, history,
    naming::Version,
    scan::{path_key, resume},
};

pub const JOURNAL: &str = "video_migration_undo";

#[derive(clap::Args, Default)]
pub struct Options {
    /// 创建备份后执行，默认仅预览
    #[arg(long)]
    apply: bool,
    /// 回滚意外中断且尚未提交的更名
    #[arg(long, conflicts_with = "apply")]
    recover: bool,
    /// 限定单个番号目录名称
    #[arg(long)]
    folder: Option<String>,
    /// 允许把已核对的缺失历史输出关联到同版本的唯一成品
    #[arg(long, value_delimiter = ',')]
    relink: Vec<i64>,
    #[arg(skip)]
    resumed: Option<(i64, PathBuf, PathBuf)>,
}

#[derive(Serialize, Deserialize, Debug)]
struct Rename {
    from: PathBuf,
    to: PathBuf,
    identity: history::FileId,
    size: u64,
}

fn key(p: &Path) -> String {
    path_key(&p.to_string_lossy())
}
fn text(p: &Path) -> Result<&str> {
    p.to_str().context("路径不是有效的 Unicode")
}
fn identify(path: &Path) -> Result<history::FileId> {
    Ok(history::identity(&File::open(path).with_context(
        || format!("无法打开 {}", path.display()),
    )?)?)
}

// MoveFileW refuses to replace an existing destination, even in a race.
fn rename(from: &Path, to: &Path) -> Result<()> {
    ensure!(from.parent() == to.parent(), "仅允许同目录更名");
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let (a, b) = (wide(from), wide(to));
    // Both vectors own NUL-terminated strings for the duration of this call.
    if unsafe { MoveFileW(a.as_ptr(), b.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("{} → {}", from.display(), to.display()));
    }
    Ok(())
}

impl Rename {
    fn stage(&self) -> PathBuf {
        self.from.with_file_name(format!(
            ".javq-{}-{}.rename",
            self.identity.1, self.identity.2
        ))
    }
    fn check(&self, path: &Path) -> Result<()> {
        ensure!(
            identify(path)? == self.identity && path.metadata()?.len() == self.size,
            "文件已改变 {}",
            path.display()
        );
        Ok(())
    }
    fn perform(&self) -> Result<()> {
        self.check(&self.from)?;
        if key(&self.from) == key(&self.to) {
            rename(&self.from, &self.stage())?;
            rename(&self.stage(), &self.to)?;
        } else {
            rename(&self.from, &self.to)?;
        }
        self.check(&self.to)
    }
    fn undo(&self) -> Result<()> {
        let stage = self.stage();
        let case_only = key(&self.from) == key(&self.to);
        if case_only && stage.try_exists()? {
            self.check(&stage)?;
            rename(&stage, &self.from)?;
        } else if case_only {
            self.check(&self.from)?;
            let exact = fs::read_dir(self.from.parent().context("缺少父目录")?)?.any(|entry| {
                entry.is_ok_and(|e| Some(e.file_name().as_os_str()) == self.from.file_name())
            });
            if !exact {
                rename(&self.to, &stage)?;
                rename(&stage, &self.from)?;
            }
        } else if !self.from.try_exists()? {
            self.check(&self.to)?;
            rename(&self.to, &self.from)?;
        }
        self.check(&self.from)
    }
}

#[derive(Serialize)]
struct Change {
    id: i64,
    status: String,
    src: String,
    out: Option<String>,
    new_src: String,
    new_out: Option<String>,
}
#[derive(Default, Serialize)]
struct Plan {
    files: Vec<Rename>,
    jobs: Vec<Change>,
    deferred: Vec<(i64, String)>,
}

fn idle(db: &Connection) -> Result<()> {
    let owner = db::get(db, "worker_pid")?;
    ensure!(
        (owner.is_empty() || owner == std::process::id().to_string())
            && db::get(db, "jasna_pid")?.is_empty()
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE status='running')",
                [],
                |r| r.get::<_, bool>(0)
            )?,
        "队列正在运行或未正常释放，拒绝迁移"
    );
    Ok(())
}

fn version(p: &Path) -> Result<Version> {
    let folder = p
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .context("无法识别影片目录")?;
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .context("无法识别文件名")?;
    Ok(Version::parse(folder, stem))
}
fn target(p: &Path) -> Result<PathBuf> {
    let v = version(p)?;
    let name = if v.finished { v.restored } else { v.original };
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .context("缺少扩展名")?;
    Ok(p.with_file_name(format!("{name}.{ext}")))
}

fn plan(db: &Connection, cfg: &Config, args: &Options) -> Result<Plan> {
    let mut plan = Plan::default();
    let mut stack = vec![match &args.resumed {
        Some((_, src, _)) => src.parent().context("缺少断点目录")?.to_owned(),
        None => cfg.scan.input_root.clone(),
    }];
    let mut destinations = HashSet::new();
    let mut paths = HashMap::new();
    let mut protected = HashSet::new();
    let mut custom =
        db.prepare("SELECT custom_output_key FROM jobs WHERE custom_output_key IS NOT NULL")?;
    for row in custom.query_map([], |r| r.get::<_, String>(0))? {
        protected.insert(row?);
    }
    while let Some(dir) = stack.pop() {
        let mut videos = Vec::new();
        let mut checkpoint = false;
        for entry in fs::read_dir(&dir)? {
            let e = entry?;
            let p = e.path();
            let meta = e.metadata()?;
            if meta.file_attributes() & 0x400 != 0 {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            if meta.is_dir() {
                if name.ends_with(".jasna-resume") {
                    checkpoint = true;
                } else if args.resumed.is_none()
                    && !name.ends_with(".jasna-resume.old")
                    && name != "trailers"
                {
                    stack.push(p);
                }
            } else if meta.is_file() && (name.ends_with(".mp4") || name.ends_with(".mov")) {
                videos.push(p);
            }
        }
        let folder = dir.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if args.folder.as_ref().is_some_and(|f| f != folder) || videos.is_empty() {
            continue;
        }
        if checkpoint {
            if args.resumed.is_none() {
                println!("[断点保留] {}", dir.display());
            }
            for p in videos {
                if version(&p)?.finished
                    || p == target(&p)?
                    || !target(&p)?
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(&format!("{folder} - Original"))
                {
                    continue;
                }
                let mut stmt=db.prepare("SELECT id FROM jobs WHERE src_key=? AND status='pending' AND custom_output_key IS NULL")?;
                for row in stmt.query_map([key(&p)], |r| r.get::<_, i64>(0))? {
                    let id = row?;
                    if db::get(db, &deferred_key(id))?.is_empty() {
                        plan.deferred.push((id, key(&p)));
                    }
                }
            }
            continue;
        }
        for p in videos {
            if args
                .resumed
                .as_ref()
                .is_some_and(|(_, src, out)| p != *src && p != *out)
            {
                continue;
            }
            if protected.contains(&key(&p)) {
                continue;
            }
            let to = target(&p)?;
            if !to
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{folder} - "))
            {
                continue;
            }
            ensure!(
                destinations.insert(key(&to)) && !protected.contains(&key(&to)),
                "目标路径冲突 {}",
                to.display()
            );
            paths.insert(key(&p), to.clone());
            if p == to {
                continue;
            }
            ensure!(
                key(&p) == key(&to) || !to.try_exists()?,
                "目标文件已存在 {}",
                to.display()
            );
            let item = Rename {
                identity: identify(&p)?,
                size: p.metadata()?.len(),
                from: p,
                to,
            };
            ensure!(
                !item.stage().try_exists()?,
                "存在未清理的中间文件 {}",
                item.stage().display()
            );
            plan.files.push(item);
        }
    }
    let mut stmt = db.prepare(
        "SELECT id,status,src_path,out_path,src_key,custom_output_key FROM jobs ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut claims = HashMap::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let status: String = r.get(1)?;
        let src: String = r.get(2)?;
        let out: Option<String> = r.get(3)?;
        let mut new_src = src.clone();
        let mut new_out = out.clone();
        if let Some(dst) = paths.get(&path_key(&src)) {
            ensure!(
                path_key(&src) == r.get::<_, String>(4)?,
                "#{id} 源路径键不匹配"
            );
            new_src = text(dst)?.to_owned();
            let custom: Option<String> = r.get(5)?;
            if let Some(old) = out.as_deref().filter(|s| !s.is_empty() && custom.is_none()) {
                let p = Path::new(old);
                let candidate = target(p)?;
                ensure!(!resume(p).try_exists()?, "#{id} 输出有断点");
                if let Some(new) = paths.get(&path_key(old)) {
                    new_out = Some(text(new)?.to_owned());
                } else if !p.try_exists()?
                    && version(p)?.finished
                    && version(p)?.original == version(dst)?.original
                    && p.parent() == dst.parent()
                {
                    if status == "done" {
                        ensure!(
                            args.relink.contains(&id) && destinations.contains(&key(&candidate)),
                            "完成任务 #{id} 的历史输出缺失，请先核对 {}",
                            p.display()
                        );
                    }
                    new_out = Some(text(&candidate)?.to_owned());
                } else {
                    ensure!(new_src == src, "#{id} 输出路径无法安全关联");
                }
            }
        } else if args.resumed.is_none() && !Path::new(&src).try_exists()? {
            println!("[缺源保留] #{id} {src}");
        }
        for path in [Some(&new_src), new_out.as_ref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
        {
            ensure!(
                claims.insert(path_key(path), id).is_none(),
                "任务路径冲突 #{id} {path}"
            );
        }
        if new_src != src || new_out != out {
            plan.jobs.push(Change {
                id,
                status,
                src,
                out,
                new_src,
                new_out,
            });
        }
    }
    Ok(plan)
}
fn recover(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // A worker may have crashed between the deferred rename and commit.
    // With the journal present, no worker may start or claim the pending job.
    let json = db::get(&tx, JOURNAL)?;
    if json.is_empty() {
        return Ok(());
    }
    ensure!(
        db::get(&tx, "jasna_pid")?.is_empty()
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE status='running')",
                [],
                |r| r.get::<_, bool>(0)
            )?,
        "执行中的任务不可恢复更名"
    );
    let files: Vec<Rename> = serde_json::from_str(&json)?;
    for item in files.iter().rev() {
        item.undo()?;
    }
    tx.execute("DELETE FROM meta WHERE key=?", [JOURNAL])?;
    tx.commit()?;
    println!("已恢复迁移前的文件名");
    Ok(())
}

fn execute(db: &mut Connection, plan: &Plan, json: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    idle(&tx)?;
    ensure!(db::get(&tx, JOURNAL)? == json, "迁移已取消");
    for job in &plan.jobs {
        let n = tx.execute(
            "UPDATE jobs SET src_path=?1,src_key=?2,out_path=?3
        WHERE id=?4 AND status=?5 AND src_path=?6 AND out_path IS ?7",
            params![
                job.new_src,
                path_key(&job.new_src),
                job.new_out,
                job.id,
                job.status,
                job.src,
                job.out
            ],
        )?;
        ensure!(n == 1, "任务 #{} 已变化", job.id);
    }
    for item in &plan.files {
        item.perform()?;
    }
    for job in &plan.jobs {
        tx.execute("DELETE FROM meta WHERE key=?", [deferred_key(job.id)])?;
    }
    for (id, path) in &plan.deferred {
        db::set(&tx, &deferred_key(*id), path)?;
    }
    tx.execute("DELETE FROM meta WHERE key=?", [JOURNAL])?;
    tx.commit()?;
    Ok(())
}

pub fn run(cfg: &Config, args: Options) -> Result<()> {
    ensure!(Path::new("queue.db").is_file(), "请在现有队列目录运行迁移");
    let mut db = if args.apply || args.recover {
        db::open_for_migration()?
    } else {
        Connection::open_with_flags("queue.db", rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
    };
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    if args.recover {
        return recover(&mut db);
    }
    if args.apply {
        idle(&db)?;
    }
    ensure!(
        db::get(&db, JOURNAL)?.is_empty(),
        "请先执行 migrate --recover"
    );
    let tx = db.transaction_with_behavior(if args.apply {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    ensure!(db::get(&tx, JOURNAL)?.is_empty(), "已有迁移正在执行");
    let plan = plan(&tx, cfg, &args)?;
    if let Some((id, _, _)) = &args.resumed {
        ensure!(
            plan.jobs.len() == 1 && plan.jobs[0].id == *id && plan.jobs[0].status == "done",
            "断点任务未满足改名条件"
        );
    }
    if args.resumed.is_none() {
        for file in &plan.files {
            println!("{} → {}", file.from.display(), file.to.display());
        }
        println!(
            "{} 个视频，{} 条任务记录",
            plan.files.len(),
            plan.jobs.len()
        );
        for (id, _) in &plan.deferred {
            println!("[续跑后更名] #{id}");
        }
    }
    if !args.apply || (plan.files.is_empty() && plan.jobs.is_empty() && plan.deferred.is_empty()) {
        return Ok(());
    }
    idle(&tx)?;
    let dir = PathBuf::from(format!("migration-{}", (db::now() * 1000.) as u64));
    fs::create_dir(&dir)?;
    let mut manifest = File::create_new(dir.join("plan.json"))?;
    manifest.write_all(&serde_json::to_vec_pretty(&plan)?)?;
    manifest.sync_all()?;
    let backup = dir.join("queue.db");
    // The write transaction freezes the snapshot read by this second WAL connection.
    let reader = Connection::open("queue.db")?;
    reader.execute("VACUUM INTO ?1", [text(&backup)?])?;
    let saved = Connection::open(&backup)?;
    ensure!(
        saved.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))? == "ok",
        "队列备份校验失败"
    );
    let json = serde_json::to_string(&plan.files)?;
    db::set(&tx, JOURNAL, &json)?;
    tx.commit()?;
    if let Err(error) = execute(&mut db, &plan, &json) {
        recover(&mut db)
            .with_context(|| format!("自动恢复失败，请执行 migrate --recover。初始错误 {error}"))?;
        return Err(error);
    }
    if args.resumed.is_none() {
        println!("迁移完成，备份与清单 {}", dir.display());
    }
    Ok(())
}

fn deferred_key(id: i64) -> String {
    format!("migrate_after_resume:{id}")
}

/// Only jobs explicitly deferred by --apply can rename their original here.
pub fn after_resume(db: &Connection, cfg: &Config, job: &db::Job, out: &Path) -> Result<()> {
    if job.custom_output || db::get(db, &deferred_key(job.id))? != key(&job.src) {
        return Ok(());
    }
    ensure!(
        out.is_file() && out.metadata()?.len() > 0 && !resume(out).try_exists()?,
        "成品未就绪或仍有断点，保留旧路径"
    );
    run(
        cfg,
        Options {
            apply: true,
            resumed: Some((job.id, job.src.clone(), out.to_owned())),
            ..Options::default()
        },
    )
}
