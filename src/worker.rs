use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::{
    data::{file_size, Status},
    history,
};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};

use crate::config::{command_line, Config};
use crate::db::{self, Job};
use crate::platform::{self, Group, INTERRUPTS};
use crate::progress::{self, Progress, Tracker};
use crate::scan::{resume, Rules};
use crate::text::clean;
use crate::ui::{Dashboard, End};
use crate::Run;

pub fn run(db: &mut Connection, cfg: &Config, args: Run) -> Result<u8> {
    let rules = Rules::new(cfg);
    if !args.dry_run {
        ensure!(
            cfg.jasna.exe.is_file(),
            "请在 config.json 中配置有效的 jasna.exe"
        );
    }
    if !args.no_scan {
        rules.scan(cfg, Some(db))?;
    }
    if args.dry_run {
        if let Some(job) = db::next(db)? {
            let (out, existing) = rules.output(&job.src, job.out.as_deref(), job.custom_output)?;
            let count = db::summary(db)?.pending;
            println!("[dry-run] 待处理任务 {count} 个，首个任务 #{}", job.id);
            if let Some(path) = existing {
                println!("{}", existing_note(&path));
            } else {
                println!(
                    "  {}\n  输出: {}",
                    clean(&command_line(&cfg.command(&job.src, &out))),
                    out.display()
                );
            }
        } else {
            println!("队列为空，无可执行任务");
        }
        return Ok(0);
    }

    platform::install()?;
    db::acquire(db, cfg.queue.heartbeat_stale_sec)?;
    let mut worker = Worker {
        db,
        cfg,
        rules,
        ui: Dashboard::start(cfg),
        remaining: args.max,
    };
    let mut done = 0;
    let code = loop {
        let result = worker.process(&args, &mut done);
        let release = db::release(worker.db);
        let end = result?;
        release?;
        let Some(end) = end else { break 130 };
        if !worker.ui.finish(worker.db, end, worker.remaining, done)? {
            break 0;
        }
    };
    drop(worker);
    let s = db::summary(db)?;
    println!(
        "本次完成 {done} 个\n队列现状  待处理 {} | 完成 {} | 失败 {} | 跳过 {}",
        s.pending, s.done, s.failed, s.skipped
    );
    if let Some((id, _)) = s.failure {
        println!("查看失败日志  javq log --id {id}");
    }
    if s.pending > 0 {
        println!("继续处理  javq run");
    }
    Ok(code)
}

fn existing_note(path: &Path) -> String {
    let note = if resume(path).is_dir() {
        "（仍有断点目录，请核查完整性）"
    } else {
        ""
    };
    format!("已有输出，跳过 {}{note}", path.display())
}

enum Outcome {
    Done,
    Failed,
    Skipped,
    Interrupted,
    Changed,
}

struct Worker<'a> {
    db: &'a mut Connection,
    cfg: &'a Config,
    rules: Rules,
    ui: Dashboard,
    remaining: Option<u32>,
}

struct Attempt<'a> {
    job: &'a Job,
    output: String,
    command: String,
    start: f64,
}

impl Worker<'_> {
    fn process(&mut self, args: &Run, done: &mut u32) -> Result<Option<End>> {
        let mut attempted = false;
        loop {
            if INTERRUPTS.load(Ordering::SeqCst) > 0 || !db::get(self.db, "stop_flag")?.is_empty() {
                return Ok(None);
            }
            if self.remaining == Some(0) {
                return Ok(Some(End::Limit));
            }
            let Some(mut job) = db::next(self.db)? else {
                return Ok(Some(if attempted || *done > 0 {
                    End::Finished
                } else {
                    End::Empty
                }));
            };

            if attempted && self.ui.interactive() {
                self.ui.tick(self.db, self.remaining, "", None)?;
                if INTERRUPTS.load(Ordering::SeqCst) > 0
                    || !db::get(self.db, "stop_flag")?.is_empty()
                {
                    return Ok(None);
                }
                // Interactive edits can change either the head or its output.
                let Some(next) = db::next(self.db)? else {
                    return Ok(Some(End::Finished));
                };
                job = next;
            }
            let outcome = self.attempt(&job)?;
            if matches!(outcome, Outcome::Changed) {
                continue;
            }
            attempted = true;
            self.remaining = self.remaining.map(|n| n - 1);
            if matches!(outcome, Outcome::Done) {
                *done += 1
            }
            if matches!(outcome, Outcome::Interrupted)
                || INTERRUPTS.load(Ordering::SeqCst) > 0
                || !db::get(self.db, "stop_flag")?.is_empty()
            {
                return Ok(None);
            }
            if matches!(outcome, Outcome::Failed) && args.fail_fast {
                return Ok(Some(End::FailFast));
            }
        }
    }

    fn reject(&mut self, job: &Job, status: &str, note: &str) -> Result<Outcome> {
        if INTERRUPTS.load(Ordering::SeqCst) > 0 {
            return Ok(Outcome::Interrupted);
        }
        let changed = self.db.execute(
            "UPDATE jobs SET status=?,error=?,progress=0,finished_at=?,exit_code=NULL
             WHERE id=? AND status='pending' AND src_path=? AND NULLIF(out_path,'') IS ?
             AND NOT EXISTS (SELECT 1 FROM meta WHERE key='stop_flag' AND value!='')",
            params![
                status,
                note,
                db::now(),
                job.id,
                job.src.to_str(),
                job.out.as_deref().and_then(Path::to_str)
            ],
        )?;
        if changed == 0 {
            return Ok(Outcome::Changed);
        }
        self.ui.committed(
            self.db,
            job.id,
            if status == "failed" {
                Status::Failed
            } else {
                Status::Skipped
            },
            None,
        )?;
        self.ui.notice(&format!("[{status} #{}] {note}", job.id));
        Ok(if status == "failed" {
            Outcome::Failed
        } else {
            Outcome::Skipped
        })
    }

    fn attempt(&mut self, job: &Job) -> Result<Outcome> {
        let Some(src_size) = file_size(&job.src) else {
            return self.reject(job, "skipped", "源文件不存在");
        };
        let (out, existing) = self
            .rules
            .output(&job.src, job.out.as_deref(), job.custom_output)?;
        if let Some(path) = existing {
            return self.reject(job, "skipped", &existing_note(&path));
        }
        let args = self.cfg.command(&job.src, &out);
        let tracker = Arc::new(Mutex::new(Tracker::new(self.db)?));
        let (pipe, writer) = io::pipe()?;
        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..])
            .current_dir(&self.cfg.jasna.working_dir)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        let a = Attempt {
            job,
            output: out.display().to_string(),
            command: command_line(&args),
            start: db::now(),
        };
        // Output checks may have blocked on another drive. Do not append a
        // phantom attempt if a stop arrived while resolving the destination.
        if INTERRUPTS.load(Ordering::SeqCst) > 0 || !db::get(self.db, "stop_flag")?.is_empty() {
            return Ok(Outcome::Interrupted);
        }
        let (log, mark) = match history::open(job.id, job.attempts + 1, a.start) {
            Ok(f) => f,
            Err(e) => return self.reject(job, "failed", &format!("无法写入日志 {e}")),
        };
        {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !db::get(&tx, "stop_flag")?.is_empty() || INTERRUPTS.load(Ordering::SeqCst) > 0 {
                return Ok(Outcome::Interrupted);
            }
            let changed = tx.execute(
                "UPDATE jobs SET status='running',started_at=?,out_path=?,src_size=?,out_size=NULL,attempts=attempts+1,
                 progress=0,stage=NULL,stage_pct=NULL,stage_timings=NULL,last_line=NULL,
                 error=NULL,exit_code=NULL,finished_at=NULL WHERE id=? AND status='pending'
                AND src_path=? AND NULLIF(out_path,'') IS ?",
                params![a.start, a.output, src_size, job.id, job.src.to_str(),job.out.as_deref().and_then(Path::to_str)],
            )?;
            if changed == 0 {
                return Ok(Outcome::Changed);
            }
            tx.commit()?;
        }
        self.ui
            .begin(self.db, job.id, args, &a.command, Arc::clone(&tracker))?;
        self.ui.notice(&format!("开始 #{}  {}", job.id, a.command));
        let mut group = match Group::spawn(&mut cmd) {
            Ok(g) => g,
            Err(e) => {
                let note = format!("无法启动 jasna {e}");
                self.db.execute(
                    "UPDATE jobs SET status='failed',error=?,finished_at=? WHERE id=?",
                    params![note, db::now(), job.id],
                )?;
                self.ui.notice(&note);
                self.ui
                    .committed(self.db, job.id, Status::Failed, mark.finish())?;
                return Ok(Outcome::Failed);
            }
        };
        drop(cmd); // 关闭父进程持有的写端，确保退出时能读到 EOF。
        let result = (|| -> Result<_> {
            let pid = group.child.id();
            let tx = self.db.transaction()?;
            db::set(&tx, "jasna_pid", &pid.to_string())?;
            db::set(
                &tx,
                "jasna_identity",
                &platform::identity(pid)?.unwrap_or_default(),
            )?;
            db::set(&tx, "jasna_command", &a.command)?;
            tx.commit()?;
            let shared = Arc::clone(&tracker);
            let reader = thread::Builder::new()
                .name("javq-log".into())
                .spawn(move || progress::pump(pipe, log, &shared))?;
            let mut reader = Some(reader);
            let result = self.monitor(&a, &mut group, &tracker, &mut reader);
            drop(group);
            if let Some(r) = reader {
                join_reader(r)?;
            }
            result
        })();
        // Probe the finished file before taking the database write lock.
        let out_size = if matches!(result, Ok((0, false))) {
            file_size(&out)
        } else {
            None
        };
        let mut tracker = tracker.lock().unwrap_or_else(|err| err.into_inner());
        tracker.finish();
        let tx = self.db.transaction()?;
        db::clear_child(&tx)?;
        save(&tx, job.id, &tracker.state)?;
        let outcome = match &result {
            Ok((0, false)) => {
                tx.execute(
                    "UPDATE jobs SET status='done',progress=100,
                     stage_pct=CASE WHEN stage IS NOT NULL THEN 100 END,
                     stage_timings=?,exit_code=0,finished_at=?,out_size=? WHERE id=?",
                    params![tracker.timings(), db::now(), out_size, job.id],
                )?;
                self.ui.notice(&format!("完成 #{}", job.id));
                Outcome::Done
            }
            Ok((code, false)) => {
                let retry = job.attempts + 1 < self.cfg.queue.max_attempts;
                let note = format!("退出码 {code}  {}", tracker.state.last);
                let status = if retry { "pending" } else { "failed" };
                tx.execute(
                    "UPDATE jobs SET status=?,exit_code=?,error=?,finished_at=? WHERE id=?",
                    params![status, code, note, (!retry).then(db::now), job.id],
                )?;
                self.ui
                    .notice(&format!("失败 #{}  {note}  {status}", job.id));
                Outcome::Failed
            }
            _ => {
                let note = match &result {
                    Err(e) => format!("监控异常 {e}"),
                    _ => "用户中断，断点已保留".into(),
                };
                tx.execute(
                    "UPDATE jobs SET status='pending',attempts=MAX(attempts-1,0),
                     error=?,finished_at=NULL WHERE id=?",
                    params![note, job.id],
                )?;
                Outcome::Interrupted
            }
        };
        tx.commit()?;
        drop(tracker);
        if matches!(outcome, Outcome::Done) {
            if let Err(err) = crate::migrate::after_resume(self.db, self.cfg, job, &out) {
                self.ui.notice(&format!("断点任务更名暂缓 {err:#}"));
                ensure!(
                    db::get(self.db, crate::migrate::JOURNAL)?.is_empty(),
                    "请先恢复未完成的更名"
                );
            }
        }
        let status = match outcome {
            Outcome::Done => Status::Done,
            Outcome::Failed if job.attempts + 1 >= self.cfg.queue.max_attempts => Status::Failed,
            _ => Status::Pending,
        };
        self.ui.committed(
            self.db,
            job.id,
            status,
            if status == Status::Failed {
                mark.finish()
            } else {
                None
            },
        )?;
        let (_, interrupted) = result?;
        Ok(if interrupted {
            Outcome::Interrupted
        } else {
            outcome
        })
    }

    fn monitor(
        &mut self,
        a: &Attempt,
        group: &mut Group,
        tracker: &Mutex<Tracker>,
        reader: &mut Option<thread::JoinHandle<io::Result<()>>>,
    ) -> Result<(u32, bool)> {
        let q = &self.cfg.queue;
        let mut last_write = None;
        let mut last_poll = None;
        let mut flag = String::new();
        let mut stopping: Option<Instant> = None;
        let tick = Duration::from_secs_f64(q.poll_stop_sec.min(q.progress_write_sec).min(0.05));
        loop {
            let signals = INTERRUPTS.load(Ordering::SeqCst);
            if let Some(status) = group.child.try_wait()? {
                let interrupted =
                    stopping.is_some() || signals > 0 || db::get(self.db, "stop_flag")? == "now";
                return Ok((status.code().unwrap_or(1) as u32, interrupted));
            }
            if reader.as_ref().is_some_and(|r| r.is_finished()) {
                join_reader(reader.take().unwrap())?;
            }
            if due(last_poll, q.poll_stop_sec) {
                flag = db::get(self.db, "stop_flag")?;
                last_poll = Some(Instant::now());
            }
            if signals > 0 || flag == "now" {
                if stopping.is_none() {
                    stopping = Some(Instant::now());
                    self.ui
                        .notice("正在等待 jasna 保存断点，再按一次 Ctrl+C 强制退出");
                    if !platform::request_break(group.child.id()) {
                        group.kill()?;
                        continue;
                    }
                }
                if signals > 1 || due(stopping, q.grace_period_sec) {
                    group.kill()?;
                    continue;
                }
            }
            let p = tracker
                .lock()
                .map_err(|_| anyhow::anyhow!("进度解析异常"))?
                .state
                .clone();
            if due(last_write, q.progress_write_sec)
                && try_write(self.db, |tx| {
                    save(tx, a.job.id, &p)?;
                    db::set(tx, "worker_heartbeat", &db::now().to_string())
                })?
            {
                last_write = Some(Instant::now());
            }
            let stop = if stopping.is_some() { "now" } else { &flag };
            self.ui.tick(
                self.db,
                self.remaining.map(|n| n - 1),
                stop,
                Some((a.job.id, &p)),
            )?;
            thread::sleep(tick);
        }
    }
}

// Contention can defer a progress update, but must not defer interrupt handling.
fn try_write(
    db: &mut Connection,
    write: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<bool> {
    db.busy_timeout(Duration::from_millis(30))?;
    let result = (|| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        write(&tx)?;
        tx.commit()
    })();
    db.busy_timeout(Duration::from_secs(8))?;
    match result {
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => Ok(false),
        other => other.map(|()| true),
    }
}

fn join_reader(reader: thread::JoinHandle<io::Result<()>>) -> Result<()> {
    reader
        .join()
        .map_err(|_| anyhow::anyhow!("日志读取线程异常"))??;
    Ok(())
}

fn due(last: Option<Instant>, seconds: f64) -> bool {
    last.is_none_or(|t| t.elapsed().as_secs_f64() >= seconds)
}

fn save(db: &Connection, id: i64, p: &Progress) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE jobs SET progress=?,stage=?,stage_pct=?,last_line=? WHERE id=?",
        params![
            p.pct,
            p.stage,
            p.stage.as_ref().map(|_| p.stage_pct),
            p.last,
            id
        ],
    )?;
    Ok(())
}
