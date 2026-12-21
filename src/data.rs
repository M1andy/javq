//! Read models for the run dashboard. Only the worker reports local commits.
//! No session state is written to the queue.
mod preview;
mod search;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};

use crate::config::Config;
use crate::db::{self, Summary};
use crate::progress::Progress;
use preview::Previews;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl Status {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Skipped,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "待处理",
            Self::Running => "运行",
            Self::Done => "完成",
            Self::Failed => "失败",
            Self::Skipped => "跳过",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    fn order(self) -> &'static str {
        match self {
            Self::Pending => db::PENDING_ORDER,
            Self::Done => "finished_at DESC,id DESC",
            _ => "id",
        }
    }

    fn count(self, s: &Summary) -> usize {
        (match self {
            Self::Pending => s.pending,
            Self::Running => s.running,
            Self::Done => s.done,
            Self::Failed => s.failed,
            Self::Skipped => s.skipped,
        }) as usize
    }
}

pub fn number(src: &str) -> String {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]+-[0-9]+").unwrap());
    let path = Path::new(src);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut matches = CODE.find_iter(stem).filter(|m| {
        !stem[..m.start()].ends_with(|c: char| c.is_ascii_alphanumeric())
            && !stem[m.end()..].starts_with(|c: char| c.is_ascii_alphanumeric())
    });
    match (matches.next(), matches.next()) {
        (Some(m), None) => m.as_str().to_ascii_uppercase(),
        _ => path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(src)
            .to_owned(),
    }
}

pub fn file_size(path: impl AsRef<Path>) -> Option<u64> {
    path.as_ref()
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

#[derive(Default, Clone)]
pub struct Row {
    pub id: i64,
    pub src: String,
    pub size: Option<u64>,
    pub out_size: Option<u64>,
    // Background metadata checks must not change the persisted attempt identity.
    pub live_size: Option<u64>,
    pub modified: Option<f64>,
    pub out: Option<String>,
    pub custom_output: bool,
    pub queue_order: Option<i64>,
    pub attempts: u32,
    pub start: Option<f64>,
    pub finish: Option<f64>,
    pub error: Option<String>,
    pub code: Option<i64>,
    pub progress: Progress,
    pub preview: Option<String>,
    pub note: String,
}

const FIELDS: &str = "id,src_path,src_size,NULLIF(out_path,''),attempts,started_at,
    finished_at,error,exit_code,progress,stage,stage_pct,last_line,src_mtime,
    custom_output_key IS NOT NULL,queue_order,out_size";

impl Row {
    pub fn display_size(&self, status: Status) -> Option<u64> {
        if status == Status::Done {
            self.out_size.or(self.live_size)
        } else {
            self.live_size.or(self.size)
        }
    }

    // Ignore progress and asynchronous preview updates. A new attempt under
    // the same ID must never inherit an earlier destructive confirmation.
    pub fn same_attempt(&self, other: &Self) -> bool {
        self.id == other.id
            && self.src == other.src
            && self.out == other.out
            && self.custom_output == other.custom_output
            && self.size == other.size
            && self.out_size == other.out_size
            && self.modified == other.modified
            && self.attempts == other.attempts
            && self.start == other.start
            && self.finish == other.finish
            && self.error == other.error
            && self.code == other.code
    }
    pub fn load(db: &Connection, id: i64) -> Result<Self> {
        Ok(db.query_row(
            &format!("SELECT {FIELDS} FROM jobs WHERE id=?"),
            [id],
            Self::read,
        )?)
    }

    /// Check every marked attempt, including rows outside the current page.
    pub fn unchanged(db: &Connection, rows: &[Self], status: Status) -> Result<bool> {
        let mut stmt = db.prepare(&format!(
            "SELECT {FIELDS} FROM jobs WHERE id=? AND status=?"
        ))?;
        for row in rows {
            let current = stmt
                .query_row(params![row.id, status.key()], Self::read)
                .optional()?;
            if current.is_none_or(|r| !r.same_attempt(row) || r.queue_order != row.queue_order) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let error: Option<String> = r.get(7)?;
        // A rejected attempt never started. Older workers left a previous
        // attempt's exit code and start time in these fields.
        let no_log = error
            .as_deref()
            .is_some_and(|e| e.starts_with("无法写入日志"));
        Ok(Self {
            id: r.get(0)?,
            src: r.get(1)?,
            size: r.get(2)?,
            out_size: r.get(16)?,
            modified: r.get(13)?,
            custom_output: r.get(14)?,
            queue_order: r.get(15)?,
            out: r.get(3)?,
            attempts: r.get(4)?,
            start: if no_log { None } else { r.get(5)? },
            finish: r.get(6)?,
            error,
            code: if no_log { None } else { r.get(8)? },
            progress: Progress {
                pct: r.get::<_, Option<f64>>(9)?.unwrap_or_default(),
                stage: r.get(10)?,
                stage_pct: r.get::<_, Option<f64>>(11)?.unwrap_or_default(),
                last: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
            },
            ..Self::default()
        })
    }
}

#[derive(Default)]
pub struct Page {
    pub rows: Vec<Row>,
    pub offset: usize,
    pub total: usize,
    pub selected: usize,
    pub lost: bool,
}

impl Page {
    pub fn row(&self) -> Option<&Row> {
        self.rows.get(self.selected.checked_sub(self.offset)?)
    }

    pub fn viewport_top(
        top: usize,
        limit: usize,
        total: usize,
        previous: usize,
        index: usize,
    ) -> usize {
        // A two-row window only has room for a neighbour in the travel direction.
        let above = usize::from(limit >= 3 || (limit == 2 && index < previous));
        let below = usize::from(limit >= 3 || (limit == 2 && index > previous));
        top.clamp(
            (index + 1 + below).saturating_sub(limit),
            index.saturating_sub(above),
        )
        .min(total.saturating_sub(limit))
    }
}

pub struct Data {
    pub summary: Summary,
    loaded: bool,
    version: Option<i64>,
    remaining: usize,
    done: VecDeque<Row>,
    recorded: HashSet<i64>,
    failed: VecDeque<Row>,
    skipped: VecDeque<Row>,
    previews: Previews,
}

impl Data {
    pub fn new(cfg: &Config) -> Self {
        Self {
            summary: Summary::default(),
            loaded: false,
            version: None,
            remaining: usize::MAX,
            done: VecDeque::new(),
            recorded: HashSet::new(),
            failed: VecDeque::new(),
            skipped: VecDeque::new(),
            previews: Previews::new(cfg),
        }
    }

    /// Called after COMMIT only. Pending also covers automatic retries.
    pub fn record(&mut self, db: &Connection, id: i64, status: Status) -> Result<()> {
        self.loaded = false;
        self.previews.remove(id);
        if self.recorded.remove(&id) {
            self.done.retain(|r| r.id != id);
            self.failed.retain(|r| r.id != id);
            self.skipped.retain(|r| r.id != id);
        }
        let records = match status {
            Status::Done => &mut self.done,
            Status::Failed => &mut self.failed,
            Status::Skipped => &mut self.skipped,
            _ => return Ok(()),
        };
        let row = db
            .query_row(
                &format!("SELECT {FIELDS} FROM jobs WHERE id=? AND status=?"),
                params![id, status.key()],
                Row::read,
            )
            .optional()?;
        if let Some(row) = row {
            self.recorded.insert(id);
            records.push_front(row);
        }
        Ok(())
    }

    pub fn refresh(&mut self, db: &Connection, remaining: Option<u32>, force: bool) -> Result<()> {
        self.remaining = remaining.map_or(usize::MAX, |n| n as usize);
        if force || !self.loaded {
            self.summary = db::summary(db)?;
            let local_commit = !self.loaded;
            self.loaded = true;
            let version = db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
            if self.version != Some(version) || force && !local_commit {
                self.reconcile(db)?;
                self.version = Some(version);
            }
        }
        Ok(())
    }

    /// A different connection may have retried (and even finished) an item
    /// while we were on the finish page. Never import its new result.
    fn reconcile(&mut self, db: &Connection) -> Result<()> {
        if self.recorded.is_empty() {
            return Ok(());
        }
        // Join only IDs from this session. An external heartbeat must not
        // issue one SQL statement per local failure or load unrelated jobs.
        let ids = serde_json::to_string(&self.recorded)?;
        let mut stmt = db.prepare(
            "SELECT j.id,j.status,j.finished_at FROM json_each(?1) AS ids
             CROSS JOIN jobs AS j ON j.id=ids.value",
        )?;
        let current = stmt
            .query_map([ids], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    (r.get::<_, String>(1)?, r.get::<_, Option<f64>>(2)?),
                ))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        for (status, rows) in [
            (Status::Done, &mut self.done),
            (Status::Failed, &mut self.failed),
            (Status::Skipped, &mut self.skipped),
        ] {
            rows.retain(|r| {
                let valid = current
                    .get(&r.id)
                    .is_some_and(|(s, t)| s == status.key() && *t == r.finish);
                if !valid {
                    self.recorded.remove(&r.id);
                }
                valid
            });
        }
        Ok(())
    }

    fn session_rows(&self, status: Status, session: bool) -> Option<&VecDeque<Row>> {
        match (session, status) {
            (true, Status::Done) => Some(&self.done),
            (true, Status::Failed) => Some(&self.failed),
            (true, Status::Skipped) => Some(&self.skipped),
            _ => None,
        }
    }

    pub fn page(
        &self,
        db: &Connection,
        status: Status,
        session: bool,
        selected: usize,
        anchor: Option<i64>,
        viewport: std::ops::Range<usize>,
    ) -> Result<Page> {
        let local = self.session_rows(status, session);
        let total = match local {
            Some(rows) => rows.len(),
            None if session && status == Status::Pending => {
                self.remaining.min(status.count(&self.summary))
            }
            None => status.count(&self.summary),
        };
        let index = match (anchor, local) {
            (None, _) => None,
            (Some(id), Some(rows)) => rows.iter().position(|r| r.id == id),
            (Some(id), None) => rank(db, status, id)?.filter(|&i| i < total),
        };
        let previous = selected;
        let selected = index.unwrap_or(selected).min(total.saturating_sub(1));
        let limit = viewport.len().max(1);
        let offset = Page::viewport_top(viewport.start, limit, total, previous, selected);
        let take = limit.min(total - offset);
        let rows = if take == 0 {
            Vec::new()
        } else if let Some(rows) = local {
            rows.range(offset..offset + take).cloned().collect()
        } else {
            let order = status.order();
            let mut stmt = db.prepare(&format!(
                "SELECT {FIELDS} FROM jobs WHERE status=? ORDER BY {order} LIMIT ? OFFSET ?"
            ))?;
            let rows = stmt.query_map(params![status.key(), take, offset], Row::read)?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut page = Page {
            rows,
            offset,
            selected,
            total,
            lost: false,
        };
        page.lost = anchor.is_some_and(|id| page.row().is_none_or(|r| r.id != id));
        Ok(page)
    }

    pub fn verify<'a>(
        &mut self,
        rows: impl IntoIterator<Item = (Status, &'a mut Row)>,
        force: bool,
    ) {
        self.previews.verify(rows, force);
    }
}

fn rank(db: &Connection, status: Status, id: i64) -> rusqlite::Result<Option<usize>> {
    // Count strictly preceding rows in the same order as the paginated query.
    // NULL completion times sort after all recorded times, newest ID first.
    let before = match status {
        Status::Pending => {
            "(COALESCE(j.queue_order,j.id),j.id) < (COALESCE(a.queue_order,a.id),a.id)"
        }
        Status::Done => {
            "(j.finished_at > a.finished_at
          OR (a.finished_at IS NULL AND j.finished_at IS NOT NULL)
          OR (j.finished_at IS a.finished_at AND j.id > a.id))"
        }
        _ => "j.id < a.id",
    };
    db.query_row(
        &format!(
            "SELECT (SELECT count(*) FROM jobs j WHERE j.status=a.status AND {before})
         FROM jobs a WHERE a.id=? AND a.status=?"
        ),
        params![id, status.key()],
        |r| r.get(0),
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    fn change(
        db: &mut Connection,
        id: i64,
        status: Status,
        running: bool,
        stale: f64,
    ) -> Result<()> {
        let expected = Row::load(db, id)?;
        db::change(db, &[expected], status, running, stale)
    }
    fn config() -> Config {
        serde_json::from_str(include_str!("../defaults.json")).unwrap()
    }
    #[test]
    fn codes() {
        for (path, expected) in [
            (r"D:\ABC-04\dass-007-UC.mp4", "DASS-007"),
            ("DASS-123-C.mp4", "DASS-123"),
            ("a-03_b-32.mp4", "a-03_b-32.mp4"),
            ("旅行 2026.mp4", "旅行 2026.mp4"),
            ("55ab-99x.mp4", "55ab-99x.mp4"),
        ] {
            assert_eq!(number(path), expected)
        }
    }

    #[test]
    fn pages_and_commits() -> Result<()> {
        use Status::*;
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch("WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<10000)
            INSERT INTO jobs(src_key,src_path) SELECT i,i FROM s;
            UPDATE jobs SET status='done',finished_at=10 WHERE id<=100;
            UPDATE jobs SET finished_at=null WHERE id=100;
            UPDATE jobs SET status='failed',attempts=3,error='exit',exit_code=7,finished_at=30,out_path='saved' WHERE id IN (87,97);
            UPDATE jobs SET status='skipped' WHERE id IN (88,91);
            UPDATE jobs SET src_size=0 WHERE id=102;
            UPDATE jobs SET status='running' WHERE id=101;")?;
        let mut data = Data::new(&config());
        for (id, status) in [
            (99, Done),
            (100, Done),
            (97, Failed),
            (91, Skipped),
            (91, Skipped),
        ] {
            data.record(&db, id, status)?
        }
        data.refresh(&db, Some(1), true)?;
        assert!(data.summary.unknown);
        assert_eq!(Row::load(&db, 101)?.size, None);
        let p = data.page(&db, Pending, true, 0, None, 0..50)?;
        assert_eq!(p.total, 1);
        assert_eq!(p.row().unwrap().size, Some(0));
        assert_eq!(
            data.page(&db, Pending, false, usize::MAX, None, 0..13)?
                .row()
                .unwrap()
                .id,
            10000
        );
        assert_eq!(
            data.page(&db, Done, false, 0, None, 0..3)?
                .row()
                .unwrap()
                .id,
            99
        );
        assert_eq!(
            data.page(&db, Done, false, 0, Some(100), 0..3)?.selected,
            95
        );
        assert_eq!(
            data.page(&db, Done, true, 0, None, 0..3)?.row().unwrap().id,
            100
        );
        for s in [Failed, Skipped] {
            assert_eq!(data.page(&db, s, true, 0, None, 0..10)?.total, 1);
            assert_eq!(data.page(&db, s, false, 0, None, 0..10)?.total, 2);
        }
        change(&mut db, 97, Failed, false, 60.)?;
        assert!(change(&mut db, 97, Failed, false, 60.).is_err());
        let retried = Row::load(&db, 97)?;
        assert_eq!(retried.out.as_deref(), Some("saved"));
        assert_eq!(
            (
                retried.attempts,
                retried.code,
                retried.finish,
                retried.error
            ),
            (0, None, None, None)
        );
        change(&mut db, 91, Skipped, false, 60.)?;
        change(&mut db, 102, Pending, false, 60.)?;
        assert!(change(&mut db, 102, Failed, false, 60.).is_err());
        change(&mut db, 102, Skipped, false, 60.)?;
        db.execute_batch("UPDATE jobs SET status='done' WHERE id=101")?;
        data.refresh(&db, Some(0), true)?;
        assert_eq!(data.page(&db, Done, true, 0, None, 0..20)?.total, 2);
        for s in [Pending, Skipped, Failed] {
            assert_eq!(data.page(&db, s, true, 0, None, 0..20)?.total, 0)
        }
        let p = data.page(&db, Failed, false, 1, Some(97), 0..9)?;
        assert!(p.lost);
        assert_eq!(p.row().unwrap().id, 87);
        let mut fresh = Data::new(&config());
        fresh.refresh(&db, None, true)?;
        assert_eq!(fresh.page(&db, Done, true, 0, None, 0..3)?.total, 0);
        db::acquire(&mut db, 60.)?;
        assert!(change(&mut db, 102, Pending, false, 60.).is_err());
        db::set(&db, "stop_flag", "now")?;
        assert!(change(&mut db, 102, Pending, true, 60.).is_err());
        Ok(())
    }

    #[test]
    fn completed_page_uses_ordered_index() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<10000)
            INSERT INTO jobs(src_path,src_key,status,finished_at) SELECT i,i,'done',i/2 FROM s;",
        )?;
        let mut stmt=db.prepare(&format!("EXPLAIN QUERY PLAN SELECT {FIELDS} FROM jobs WHERE status=? ORDER BY finished_at DESC,id DESC LIMIT ? OFFSET ?"))?;
        let plan = stmt
            .query_map(params!["done", 25, 9950], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join(" ");
        assert!(
            plan.contains("idx_jobs_finished") && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
        let mut data = Data::new(&config());
        data.refresh(&db, None, true)?;
        let page = data.page(&db, Status::Done, false, 0, Some(26), 0..25)?;
        assert_eq!(
            (page.offset, page.selected, page.rows.len()),
            (9951, 9974, 25)
        );
        assert_eq!(page.row().unwrap().id, 26);
        assert_eq!(page.rows.last().unwrap().id, 25);
        Ok(())
    }

    #[test]
    fn visible_sizes_follow_status_without_changing_attempts() -> Result<()> {
        use Status::*;
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("sample.mp4");
        let out = dir.path().join("result.mp4");
        fs::write(&src, "input")?;
        fs::write(&out, "ok")?;
        let original = Row {
            id: 1,
            src: src.display().to_string(),
            out: Some(out.display().to_string()),
            size: Some(77),
            ..Default::default()
        };
        let mut row = original.clone();
        let mut data = Data::new(&config());
        for status in [Pending, Running, Done, Failed, Skipped] {
            let start = Instant::now();
            loop {
                data.verify([(status, &mut row)], false);
                if row.live_size.is_some() {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                row.display_size(status),
                Some(if status == Done { 2 } else { 5 })
            );
            assert!(original.same_attempt(&row));
        }
        row.out_size = Some(3);
        data.verify([(Done, &mut row)], true);
        assert_eq!(row.display_size(Done), Some(3));
        Ok(())
    }

    #[test]
    fn verify_saved_and_compatible_outputs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("DASS-007.mp4");
        let saved = dir.path().join("missing.mp4");
        let other = dir.path().join("DASS-007 - restored.mp4");
        fs::write(&src, "input")?;
        fs::write(&saved, "keep")?;
        fs::write(&other, "keep")?;
        let mut page = Page {
            rows: vec![Row {
                id: 1,
                src: src.display().to_string(),
                out: Some(saved.display().to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut data = Data::new(&config());
        for (path, exists) in [(&saved, true), (&other, true), (&saved, false)] {
            data.verify(page.rows.iter_mut().map(|r| (Status::Pending, r)), true);
            let start = Instant::now();
            while page.row().unwrap().preview.is_none() {
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
                data.verify(page.rows.iter_mut().map(|r| (Status::Pending, r)), false);
            }
            let r = page.row().unwrap();
            assert_eq!(r.preview.as_ref().unwrap(), &path.display().to_string());
            assert_eq!(r.note.contains("已有输出"), exists);
            if exists {
                assert_eq!(fs::read(path)?, b"keep");
                fs::remove_file(path)?
            }
        }
        // Leave the viewport, create a compatible product, then re-enter
        // without an explicit refresh. The cached prediction is no longer valid.
        data.verify([], false);
        fs::write(&other, "new")?;
        // Explicitly choosing the same saved path must invalidate the old
        // compatible-name prediction, even if the path text is unchanged.
        for (custom, expected) in [(false, &other), (true, &saved)] {
            page.rows[0].custom_output = custom;
            let start = Instant::now();
            loop {
                data.verify(page.rows.iter_mut().map(|r| (Status::Pending, r)), false);
                if page.rows[0].preview.is_some() {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(page.rows[0].preview.as_deref(), expected.to_str());
        }
        assert!(page.rows[0].note.is_empty());
        page.rows[0].out = Some(dir.path().display().to_string());
        let start = Instant::now();
        loop {
            data.verify(page.rows.iter_mut().map(|r| (Status::Pending, r)), false);
            if page.rows[0].note == "暂不可用" {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(page.rows[0].preview.is_none());
        assert_eq!(fs::read(&other)?, b"new");
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }
}
