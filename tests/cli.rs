use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;
use tempfile::{tempdir, TempDir};

const EXE: &str = env!("CARGO_BIN_EXE_javq");

static MOCK: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let dir = tempdir().unwrap();
    let status = Command::new("rustc")
        .args(["--edition=2021", "tests/fixtures/child.rs", "-o"])
        .arg(dir.path().join("child.exe"))
        .status()
        .unwrap();
    assert!(status.success());
    fs::read(dir.path().join("child.exe")).unwrap()
});

struct Fixture(TempDir);
impl Fixture {
    fn new(mode: &str) -> Self {
        let f = Self(tempdir().unwrap());
        fs::write(f.0.path().join("child.exe"), MOCK.as_slice()).unwrap();
        f.configure(mode);
        f.file("片名 01/片名 01.mp4");
        f.file("片名 02/片名 02-UC.mp4");
        f
    }
    fn configure(&self, mode: &str) {
        let config = json!({
            "jasna":{"exe":"child.exe","extra_args":[mode]},
            "scan":{"input_root":"videos"},
            "queue":{"progress_write_sec":0.03,"poll_stop_sec":0.03,"grace_period_sec":0.1,"max_attempts":2}
        });
        fs::write(
            self.0.path().join("config.json"),
            format!("\u{feff}{config}"),
        )
        .unwrap();
    }
    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.path().join("videos").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"test").unwrap();
        path
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(EXE);
        cmd.current_dir(self.0.path())
            .args(args)
            .stdin(Stdio::null());
        cmd
    }
    fn run(&self, args: &[&str]) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = self.command(args).output().unwrap();
        assert!(
            status.success(),
            "{args:?} {:?}",
            String::from_utf8_lossy(&stderr)
        );
        String::from_utf8(stdout).unwrap()
    }
    fn db(&self) -> Connection {
        Connection::open(self.0.path().join("queue.db")).unwrap()
    }
    fn job(&self, id: i64) -> (String, u32, String) {
        self.db()
            .query_row(
                "SELECT status,attempts,COALESCE(out_path,'') FROM jobs WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }
}

#[test]
fn completed_size_survives_removal_and_legacy_rows_read_the_output() {
    let f = Fixture::new("shrink");
    f.run(&["scan"]);
    let src: String = f
        .db()
        .query_row("SELECT src_path FROM jobs WHERE id=1", [], |r| r.get(0))
        .unwrap();
    fs::write(src, b"12345678").unwrap();
    f.run(&["run", "--no-scan", "--max", "1"]);
    let out = f.job(1).2;
    fs::remove_file(&out).unwrap();
    let list = || f.run(&["list", "--status", "done"]);
    let text = list();
    assert!(text.contains("2.0 B") && text.contains("-75.00%"), "{text}");
    assert!(!text.contains('\x1b'));
    f.db()
        .execute("UPDATE jobs SET out_size=NULL WHERE id=1", [])
        .unwrap();
    assert!(list().contains("未知"));
    fs::write(out, b"123456789").unwrap();
    let text = list();
    assert!(text.contains("9.0 B") && text.contains("+12.50%"), "{text}");
}

#[test]
fn test_scan_legacy_jellyfin_resume_and_cli() {
    let f = Fixture::new("ok");
    f.file("mix/x.mp4");
    f.file("mix/x_restored_4.MP4");
    f.file("mix/.x_restored_4.jasna-resume/partial.mp4");
    f.file("mix/y.mp4");
    f.file("mix/y - restored.mp4");
    f.file("mix/z.mp4");
    f.file("mix/z_restored-extra.mp4");
    f.file("片名 02/.片名 02-UC_restored-extra.jasna-resume/checkpoint");
    for _ in 0..2 {
        f.run(&["scan"]);
    }
    assert_eq!(
        f.db()
            .query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(f
        .run(&["run", "--dry-run", "--no-scan"])
        .contains("片名 01 - Restored.mp4"));
    assert_eq!(f.job(1).1, 0);
    f.run(&["skip", "--id", "1"]);
    assert!(f
        .run(&["run", "--dry-run"])
        .contains("片名 02-UC_restored-extra.mp4"));
    f.run(&["retry", "--all"]);
    f.run(&["run", "--max", "1"]);
    assert_eq!(f.job(1).0, "done");
    assert_eq!(f.job(2).0, "pending");
    assert!(f.run(&["list", "--status", "done"]).contains("done"));
    assert_eq!(
        f.run(&["log", "--id", "1", "--tail", "1"]).trim(),
        "LTX 4/4 compose: 100%|#| 100/100"
    );
    let timing: String = f
        .db()
        .query_row("SELECT stage_timings FROM jobs WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(timing.contains("denoise"));
    for args in [
        &["status"][..],
        &["run", "--max", "0"],
        &["retry"],
        &["retry", "--all", "--id", "1"],
    ] {
        assert_eq!(f.command(args).output().unwrap().status.code(), Some(2));
    }
}

#[test]
fn versions_pair_only_matching_markers_parts_and_copies() {
    let f = Fixture::new("shrink");
    for file in [
        "Original-C",
        "Restored-C",
        "Original-UC",
        "Original Copy B",
        "Original - Part 1",
        "Original - Part 2",
        "Restored - Part 2",
    ] {
        f.file(&format!("ABC-123/ABC-123 - {file}.mp4"));
    }
    f.file("OLD-123/OLD-123-C.mp4");
    f.file("OLD-123/OLD-123 - Restored-C.mp4");
    f.file("DEF-123/DEF-123 - Original-UC.mp4");
    f.file("DEF-123/DEF-123-UC_restored-extra.mp4");
    f.run(&["run"]);
    for name in ["Restored-UC", "Restored Copy B", "Restored - Part 1"] {
        assert!(f
            .0
            .path()
            .join(format!("videos/ABC-123/ABC-123 - {name}.mp4"))
            .is_file());
    }
    assert_eq!(
        f.db()
            .query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
    assert!(f.run(&["scan"]).contains("发现 0 个"));
}

#[test]
fn migration_preserves_queue_pair_and_pending_checkpoint() {
    let f = Fixture::new("shrink");
    f.run(&["run", "--max", "1"]);
    let checkpoint = f.file("片名 02/.片名 02-UC_restored.jasna-resume/data");
    let old = f.file("ABC-001/ABC-001-C.mp4");
    let side = f.file("ABC-001/ABC-001-C.nfo");
    let mov = f.file("XYZ-003/XYZ-003.mov");
    f.run(&["scan"]);
    f.run(&["skip", "--id", "3"]);
    let saved = checkpoint
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("片名 02-UC_restored.mp4");
    f.db()
        .execute(
            "UPDATE jobs SET out_path=?1,progress=7.5 WHERE id=2",
            [saved.to_str().unwrap()],
        )
        .unwrap();
    f.run(&["migrate"]);
    assert!(old.is_file());
    f.run(&["migrate", "--apply"]);
    assert!(side.is_file() && checkpoint.is_file() && !old.exists());
    assert!(old.with_file_name("ABC-001 - Original-C.mp4").is_file());
    assert!(mov.with_file_name("XYZ-003 - Original.mov").is_file());
    assert_eq!(f.job(1).0, "done");
    assert_eq!(f.job(3).0, "skipped");
    assert!(f
        .run(&["run", "--dry-run", "--no-scan"])
        .contains("片名 02-UC_restored.mp4"));
    assert!(f.run(&["scan"]).contains("新入队 0"));
    assert!(f.run(&["migrate"]).contains("0 个视频"));
    // Simulate jasna removing the checkpoint before a successful final write.
    fs::remove_file(&checkpoint).unwrap();
    fs::remove_dir(checkpoint.parent().unwrap()).unwrap();
    f.run(&["run", "--no-scan"]);
    assert_eq!(f.job(2).0, "done");
    assert!(f.job(2).2.ends_with("片名 02 - Restored-UC.mp4"));
    assert!(f
        .0
        .path()
        .join("videos/片名 02/片名 02 - Original-UC.mp4")
        .is_file());
    assert!(f.run(&["scan"]).contains("新入队 0"));
}

#[test]
fn migration_refuses_live_queue_conflicts_and_rolls_back_locked_files() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new("ok");
    let first = f.file("A-123/A-123-C.mp4");
    let second = f.file("A-123/A-123-C_restored.mp4");
    f.run(&["scan"]);
    let apply = || f.command(&["migrate", "--apply"]).output().unwrap();
    f.db()
        .execute("INSERT INTO meta(key,value) VALUES('worker_pid','123')", [])
        .unwrap();
    assert!(!apply().status.success());
    f.db()
        .execute("DELETE FROM meta WHERE key='worker_pid'", [])
        .unwrap();
    let conflict = f.file("A-123/A-123 - Original-C.mp4");
    assert!(!apply().status.success());
    assert!(first.is_file() && conflict.is_file());
    fs::remove_file(conflict).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&second)
        .unwrap();
    assert!(!apply().status.success());
    assert!(first.is_file() && second.is_file());
    drop(lock);
    f.run(&["migrate", "--apply"]);
    assert!(first.with_file_name("A-123 - Original-C.mp4").exists());
    assert!(second.with_file_name("A-123 - Restored-C.mp4").exists());
}

#[test]
fn migration_normalizes_case_and_allows_only_reviewed_relinks() {
    let f = Fixture::new("ok");
    f.run(&["scan"]);
    let old = f.file("片名 01/片名 01 - restored.mp4");
    let stale = old.with_file_name("片名 01_restored_1.mp4");
    f.db()
        .execute(
            "UPDATE jobs SET status='done',out_path=? WHERE id=1",
            [stale.to_str().unwrap()],
        )
        .unwrap();
    assert!(!f
        .command(&["migrate", "--apply"])
        .output()
        .unwrap()
        .status
        .success());
    f.run(&["migrate", "--apply", "--relink", "1"]);
    assert!(f.job(1).2.ends_with("片名 01 - Restored.mp4"));
    assert!(fs::read_dir(old.parent().unwrap())
        .unwrap()
        .any(|e| e.unwrap().file_name() == "片名 01 - Restored.mp4"));
}

#[test]
fn worker_and_dry_run_follow_edited_queue() {
    let f = Fixture::new("ok");
    f.run(&["scan"]);
    let output = f.0.path().join("videos").join("自定义 02.mp4");
    let path = output.to_str().unwrap();
    f.db()
        .execute(
            "UPDATE jobs SET queue_order=3-id,
         out_path=CASE WHEN id=2 THEN ?1 END,
         custom_output_key=CASE WHEN id=2 THEN ?2 END",
            [path, &path.to_lowercase()],
        )
        .unwrap();
    f.file("片名 02/片名 02-UC_restored.mp4");
    let list = f.run(&["list", "--status", "pending", "--limit", "1"]);
    assert!(list.contains("片名 02-UC.mp4"));
    let preview = f.run(&["run", "--dry-run"]);
    assert!(preview.contains("首个任务 #2") && preview.contains(path));
    let run = f.run(&["run", "--max", "1"]);
    assert!(run.contains("开始 #2") && run.contains(path));
    assert_eq!(f.job(1).0, "pending");
    assert_eq!(f.job(2), ("done".into(), 1, path.to_owned()));
    fs::write(&output, "existing").unwrap();
    f.run(&["scan"]);
    let count: i64 = f
        .db()
        .query_row("SELECT count(*) FROM jobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn test_worker_retry_limit_output_and_pack() {
    let f = Fixture::new("fail");
    f.run(&["run", "--fail-fast"]);
    let (state, attempts, path) = f.job(1);
    assert_eq!((state.as_str(), attempts), ("pending", 1));
    f.run(&["run", "--no-scan", "--max", "1"]);
    assert_eq!(f.job(1).0, "failed");
    assert_eq!(f.job(1).1, 2);
    f.run(&["retry", "--id", "1"]);
    assert_eq!(f.job(1).1, 0);
    assert_eq!(f.job(1).2, path);
    fs::write(Path::new(&path), b"keep").unwrap();
    f.run(&["run", "--max", "1"]);
    assert_eq!(f.job(1).0, "skipped");
    assert_eq!(fs::read(path).unwrap(), b"keep");
    f.run(&["pack", "--out", "release.zip"]);
    let zip =
        zip::ZipArchive::new(fs::File::open(f.0.path().join("release.zip")).unwrap()).unwrap();
    let folder = format!("javq-{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(zip.len(), 3);
    for name in ["javq.exe", "README.md", "LICENSE"] {
        assert!(zip
            .file_names()
            .any(|entry| entry == format!("{folder}/{name}")));
    }
}

#[test]
fn test_worker_crash_recovery() {
    let f = Fixture::new("wait");
    f.run(&["scan"]);
    let mut worker = f
        .command(&["run", "--no-scan"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while f
        .db()
        .query_row("SELECT progress FROM jobs WHERE id=1", [], |r| {
            r.get::<_, f64>(0)
        })
        .unwrap()
        == 0.
    {
        assert!(start.elapsed().as_secs() < 8 && worker.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(25));
    }
    let saved = f.job(1).2;
    worker.kill().unwrap();
    worker.wait().unwrap();
    f.configure("ok");
    f.run(&["run", "--no-scan", "--max", "1"]);
    assert_eq!(f.job(1), ("done".into(), 2, saved));
    assert_eq!(f.job(2).0, "pending");
}

#[test]
fn test_worker_exclusive_stop_and_resume() {
    for now in [true, false] {
        let f = Fixture::new(if now { "wait" } else { "brief" });
        f.run(&["scan"]);
        let mut child = f
            .command(&["run", "--no-scan"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if f.db()
                .query_row("SELECT progress FROM jobs WHERE id=1", [], |r| {
                    r.get::<_, f64>(0)
                })
                .unwrap()
                > 0.
            {
                break;
            }
            assert!(start.elapsed().as_secs() < 8 && child.try_wait().unwrap().is_none());
            thread::sleep(Duration::from_millis(25));
        }
        assert!(!f
            .command(&["migrate", "--apply"])
            .output()
            .unwrap()
            .status
            .success());
        let second = f.command(&["run", "--no-scan"]).output().unwrap();
        assert_eq!(second.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&second.stderr).contains("已有队列"));
        if now {
            f.run(&["stop", "--now"]);
        } else {
            f.run(&["stop"]);
        }
        assert_eq!(child.wait().unwrap().code(), Some(130));
        let (state, attempts, out) = f.job(1);
        assert_eq!(
            (state.as_str(), attempts),
            if now { ("pending", 0) } else { ("done", 1) }
        );
        assert_eq!(f.job(2).0, "pending");
        assert_eq!(
            f.db()
                .query_row("SELECT count(*) FROM meta WHERE value!=''", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        if now {
            f.configure("ok");
            f.run(&["run", "--no-scan"]);
            assert_eq!(f.job(1), ("done".into(), 1, out));
        }
    }
}

#[path = "fixtures/console.rs"]
mod console;
