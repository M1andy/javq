//! Run in a private headless Windows console, never the caller's terminal.
use super::*;
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::process::Child;
use windows_sys::Win32::System::{Console::*, Threading::CREATE_NO_WINDOW};

fn isolated(name: &str) -> bool {
    if std::env::var("JAVQ_TEST_PRIVATE_CONSOLE").as_deref() == Ok(name) {
        let mut ids = [0; 2];
        assert_eq!(unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 2) }, 1);
        assert_eq!(ids[0], std::process::id());
        return true;
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .creation_flags(CREATE_NO_WINDOW)
        .env("JAVQ_TEST_PRIVATE_CONSOLE", name)
        .args([
            "--exact",
            &format!("console::{name}"),
            "--include-ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    false
}
fn console(name: &str) -> fs::File {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name)
        .unwrap()
}

struct App(Child);
impl Drop for App {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
fn app(f: &Fixture, args: &[&str]) -> App {
    App(f
        .command(args)
        .stdin(console("CONIN$"))
        .stdout(console("CONOUT$"))
        .spawn()
        .unwrap())
}
fn screen() -> String {
    let out = console("CONOUT$");
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    assert_ne!(
        unsafe { GetConsoleScreenBufferInfo(out.as_raw_handle(), &mut info) },
        0
    );
    let mut text =
        vec![0; info.dwSize.X as usize * (info.srWindow.Bottom - info.srWindow.Top + 1) as usize];
    let mut n = 0;
    assert_ne!(
        unsafe {
            ReadConsoleOutputCharacterW(
                out.as_raw_handle(),
                text.as_mut_ptr(),
                text.len() as u32,
                COORD {
                    X: 0,
                    Y: info.srWindow.Top,
                },
                &mut n,
            )
        },
        0
    );
    String::from_utf16_lossy(&text[..n as usize]).replace([' ', '\0'], "")
}
fn keys(seq: &str) {
    send_keys(seq, &[1, 0]);
}
fn send_keys(seq: &str, events: &[i32]) {
    let h = console("CONIN$");
    for ch in seq.chars() {
        let mut count = 0;
        let ctrl = matches!(ch, '\u{3}' | '\u{4}' | '\u{10}' | '\u{15}');
        let arrow = "←↑→↓".chars().position(|c| c == ch);
        for &down in events {
            let input = INPUT_RECORD {
                EventType: KEY_EVENT as u16,
                Event: INPUT_RECORD_0 {
                    KeyEvent: KEY_EVENT_RECORD {
                        bKeyDown: down,
                        wRepeatCount: 1,
                        wVirtualKeyCode: if let Some(index) = arrow {
                            0x25 + index as u16 // VK_LEFT through VK_DOWN
                        } else if ctrl {
                            ch as u16 + 64
                        } else if matches!(ch, '/' | '?') {
                            0xbf // VK_OEM_2
                        } else if ch == '\\' {
                            0xdc // VK_OEM_5
                        } else {
                            ch.to_ascii_uppercase() as u16
                        },
                        uChar: KEY_EVENT_RECORD_0 {
                            UnicodeChar: if arrow.is_some() { 0 } else { ch as u16 },
                        },
                        dwControlKeyState: if ctrl {
                            LEFT_CTRL_PRESSED
                        } else if ch == '?' || ch.is_ascii_uppercase() {
                            SHIFT_PRESSED
                        } else {
                            0
                        },
                        ..Default::default()
                    },
                },
            };
            assert_ne!(
                unsafe { WriteConsoleInputW(h.as_raw_handle(), &input, 1, &mut count) },
                0
            );
        }
    }
}
fn until(mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "console condition timed out"
        );
        thread::sleep(Duration::from_millis(40));
    }
}
fn meta(f: &Fixture, key: &str) -> String {
    f.db()
        .query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get(0))
        .unwrap_or_default()
}
fn flags() -> u32 {
    let mut mode = 0;
    assert_ne!(
        unsafe { GetConsoleMode(console("CONIN$").as_raw_handle(), &mut mode) },
        0
    );
    mode
}
fn exit(a: &mut App, seq: &str, code: i32) {
    keys(seq);
    until(|| a.0.try_wait().unwrap().is_some());
    assert_eq!(a.0.wait().unwrap().code(), Some(code));
}
#[test]
fn pending_search_edit_and_reorder() {
    if !isolated("pending_search_edit_and_reorder") {
        return;
    }
    let original = flags();
    let f = Fixture::new("ok");
    let mut a = app(&f, &["run", "--no-scan"]);
    until(|| flags() != original && screen().contains("暂无任务"));
    f.run(&["scan"]);
    until(|| screen().contains("继续处理"));
    keys("1/02\r");
    until(|| screen().contains(">2│#2") && screen().contains("restored"));
    for (key, expected) in [
        ("↑", ">1│#1"),
        ("→", ">2│#2"),
        ("←", ">1│#1"),
        ("↓", ">2│#2"),
    ] {
        keys(key);
        until(|| screen().contains(expected));
    }
    keys("\\01\r");
    until(|| screen().contains(">1│#1"));
    keys("v\r");
    until(|| {
        let text = screen().replace(['[', ']'], "");
        text.contains("Enter确认调序") && text.contains("Esc退出调序")
    });
    for (key, position) in [
        ("\u{4}", 2), // Ctrl+D
        ("gg", 1),
        ("G", 2),
        ("\u{15}", 1), // Ctrl+U
    ] {
        keys(key);
        until(|| screen().contains(&format!(">*{position}│#1")));
    }
    keys("j\r");
    until(|| {
        f.run(&["list", "--status", "pending", "--limit", "1"])
            .contains("片名 02")
    });
    until(|| {
        screen().contains(">2│#1") && screen().contains("待处理·2") && !screen().contains("已选")
    });
    keys("e\u{8}\u{8}\u{8}mkv\r");
    until(|| f.job(1).2.ends_with(".mkv"));
    exit(&mut a, "q", 0);
    assert_eq!(flags(), original);
}

#[test]
fn finished_output_size_and_change() {
    if !isolated("finished_output_size_and_change") {
        return;
    }
    let f = Fixture::new("shrink");
    let mut a = app(&f, &["run", "--max", "1"]);
    until(|| screen().contains("已达处理上限"));
    keys("3");
    until(|| screen().contains("2.0B-50.00%"));
    keys("z");
    until(|| screen().contains("已完成队列") && !screen().contains("选中任务"));
    keys("z");
    until(|| screen().contains("选中任务") && screen().contains("体积变更"));
    keys("\r");
    until(|| screen().contains("体积变化-50.00%"));
    keys("\u{1b}1");
    until(|| screen().contains("4.0B") && !screen().contains("-50.00%"));
    exit(&mut a, "q", 0);
}

#[test]
fn batch_and_help() {
    if !isolated("batch_and_help") {
        return;
    }
    let f = Fixture::new("ok");
    let mut a = app(&f, &["run", "--no-scan"]);
    until(|| screen().contains("暂无任务"));
    f.run(&["scan"]);
    until(|| screen().contains("继续处理"));
    keys("1vjv?");
    until(|| screen().contains("快捷键帮助") && screen().contains("批量跳过"));
    keys("?i");
    until(|| screen().contains("输入文件路径") && !screen().contains("选中任务"));
    keys("\u{1b}s");
    until(|| screen().contains("跳过2项"));
    keys("l\r");
    until(|| f.job(1).0 == "skipped" && f.job(2).0 == "skipped");
    keys("5vjvu");
    until(|| screen().contains("重新入队2项"));
    keys("l\r");
    until(|| f.job(1).0 == "pending" && f.job(2).0 == "pending");
    exit(&mut a, "q", 0);
}

#[test]
fn interactive() {
    if !isolated("interactive") {
        return;
    }
    let original = flags();
    let f = Fixture::new("ok");
    f.run(&["scan"]);
    f.run(&["skip", "--id", "1"]);
    f.run(&["skip", "--id", "2"]);
    let mut a = app(&f, &["run", "--no-scan"]);
    until(|| flags() != original && meta(&f, "worker_pid").is_empty());
    until(|| screen().contains("暂无任务"));
    keys("5ul");
    until(|| screen().contains("确认选择"));
    keys("q");
    thread::sleep(Duration::from_millis(400));
    assert_eq!(f.job(1).0, "skipped");
    assert!(a.0.try_wait().unwrap().is_none());
    keys("ul\r");
    until(|| f.job(1).0 == "pending");
    assert!(meta(&f, "worker_pid").is_empty());
    keys("1sl\r");
    until(|| f.job(1).0 == "skipped");
    keys("5gul\r");
    until(|| f.job(2).0 == "pending");
    keys("cl\r");
    until(|| f.job(2).0 == "done" && meta(&f, "worker_pid").is_empty());
    exit(&mut a, "q", 0);
    assert_eq!(flags(), original);
}

#[test]
#[ignore = "two real 25-second mock children"]
fn takeover() {
    if !isolated("takeover") {
        return;
    }
    for key in ["q", "\u{3}"] {
        let f = Fixture::new("wait");
        f.run(&["list"]);
        let original = flags();
        let mut a = app(&f, &["run", "--no-scan"]);
        until(|| flags() != original && meta(&f, "worker_pid").is_empty());
        f.run(&["scan"]);
        until(|| screen().contains("继续处理"));
        keys("cl");
        until(|| screen().contains("确认选择"));
        let mut b = App(f
            .command(&["run", "--no-scan", "--max", "1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap());
        until(|| {
            meta(&f, "worker_pid") == b.0.id().to_string()
                && !meta(&f, "jasna_identity").is_empty()
                && f.job(1).0 == "running"
        });
        let owner = || {
            [
                "worker_pid",
                "worker_identity",
                "jasna_pid",
                "jasna_identity",
                "stop_flag",
            ]
            .map(|k| meta(&f, k))
        };
        let marker = owner();
        assert!(marker[..4].iter().all(|v| !v.is_empty()) && marker[4].is_empty());
        until(|| screen().contains("只读模式") && !screen().contains("确认选择"));
        keys("1sl\r");
        until(|| screen().contains("输入文件路径"));
        keys("\u{3}\u{1b}");
        until(|| screen().contains("选中任务"));
        keys("\u{3}\u{1b}");
        until(|| screen().contains("已完成队列"));
        exit(&mut a, key, 0);
        assert_eq!(flags(), original);
        assert_eq!(owner(), marker);
        assert_eq!(f.job(1).0, "running");
        assert_eq!(f.job(2).0, "pending");
        assert!(b.0.wait().unwrap().success());
        assert!(meta(&f, "worker_pid").is_empty());
        assert_eq!(f.job(2).0, "pending");
    }
}

#[test]
fn live_controls() {
    if !isolated("live_controls") {
        return;
    }
    let original = flags();
    for key in ["\u{3}", "\u{3}\u{3}", "stop", "now"] {
        let graceful = key == "stop";
        let f = Fixture::new(if graceful { "brief" } else { "wait" });
        f.run(&["scan"]);
        let mut a = app(&f, &["run", "--no-scan"]);
        until(|| !meta(&f, "jasna_identity").is_empty() && flags() != original);
        let heartbeat = meta(&f, "worker_heartbeat");
        keys("qQ1\u{3}sl\u{3}");
        until(|| screen().contains("确认选择") && meta(&f, "worker_heartbeat") != heartbeat);
        assert_eq!(meta(&f, "stop_flag"), "");
        match key {
            "stop" => {
                f.run(&["stop"]);
            }
            "now" => {
                f.run(&["stop", "--now"]);
            }
            _ => {
                keys("\u{1b}");
                until(|| !screen().contains("确认选择"));
                keys("\u{1b}");
                until(|| screen().contains("Ctrl+C"));
                keys(key);
            }
        }
        exit(&mut a, "", 130);
        assert_eq!(flags(), original);
        assert_eq!(f.job(2).0, "pending");
        let (state, n, _) = f.job(1);
        assert_eq!(
            (state.as_str(), n),
            if graceful {
                ("done", 1)
            } else {
                ("pending", 0)
            }
        );
        assert!(meta(&f, "worker_pid").is_empty());
    }
}

#[test]
fn finish_conditions() {
    if !isolated("finish_conditions") {
        return;
    }
    let original = flags();
    for (mode, option) in [
        ("fail", "--fail-fast"),
        ("ok", "--max=1"),
        ("ok", "--no-scan"),
    ] {
        let f = Fixture::new(mode);
        f.run(&["scan"]);
        if option == "--no-scan" {
            fs::remove_dir_all(f.0.path().join("videos")).unwrap();
        }
        let mut a = app(&f, &["run", option]);
        until(|| {
            flags() != original
                && meta(&f, "worker_pid").is_empty()
                && (f.job(1).1 == 1 || f.job(1).0 == "skipped")
        });
        keys("cl\r");
        thread::sleep(Duration::from_millis(400));
        assert_eq!(
            f.job(2).0,
            if option == "--no-scan" {
                "skipped"
            } else {
                "pending"
            }
        );
        if mode == "fail" {
            assert_eq!(f.job(1).1, 1)
        }
        exit(&mut a, "q", 0);
        assert_eq!(flags(), original)
    }
}

#[test]
fn stale_confirmation_and_history() {
    if !isolated("stale_confirmation_and_history") {
        return;
    }
    let original = flags();
    let f = Fixture::new("fail");
    let mut a = app(&f, &["run"]);
    until(|| flags() != original && screen().contains("处理结束"));
    assert_eq!(f.job(1).0, "failed");
    keys("4");
    until(|| screen().contains("失败原因"));
    keys("L");
    until(|| screen().contains("attempt2") && screen().contains("denoise"));
    assert!(!screen().contains("attempt1"));
    keys("\u{1b}ul");
    until(|| screen().contains("确认选择"));
    f.run(&["skip", "--id", "1"]);
    until(|| !screen().contains("确认选择") && screen().contains("已刷新"));
    keys("\r");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(f.job(1).0, "skipped");
    assert_eq!(f.job(2).0, "failed");
    exit(&mut a, "q", 0);
    assert_eq!(flags(), original);
}

#[test]
fn no_log_uses_no_old_attempt() {
    if !isolated("no_log_uses_no_old_attempt") {
        return;
    }
    let f = Fixture::new("ok");
    f.run(&["scan"]);
    fs::write(f.0.path().join("logs"), "no directory").unwrap();
    f.db()
        .execute(
            "UPDATE jobs SET attempts=2,started_at=123,exit_code=777 WHERE id=1",
            [],
        )
        .unwrap();
    let initial = flags();
    let mut a = app(&f, &["run", "--no-scan", "--max", "1"]);
    until(|| flags() != initial && screen().contains("已达处理上限"));
    keys("4L");
    until(|| screen().contains("本次未创建日志"));
    let text = screen();
    assert!(!text.contains("777") && text.contains("无法写入日志"));
    exit(&mut a, "q", 0);
    assert_eq!(flags(), initial);
}

#[test]
fn end_cancels_pending_action() {
    if !isolated("end_cancels_pending_action") {
        return;
    }
    let f = Fixture::new("brief");
    f.run(&["scan"]);
    f.run(&["skip", "--id", "2"]);
    let initial = flags();
    let mut a = app(&f, &["run", "--no-scan"]);
    until(|| !meta(&f, "jasna_identity").is_empty());
    keys("5ul");
    until(|| screen().contains("确认选择"));
    until(|| screen().contains("处理结束") && !screen().contains("确认选择"));
    assert!(meta(&f, "worker_pid").is_empty());
    keys("\r");
    until(|| screen().contains("跳过原因"));
    assert_eq!(f.job(2).0, "skipped");
    exit(&mut a, "q", 0);
    assert_eq!(flags(), initial);
}

#[test]
fn held_quit_cannot_escape_dialog() {
    if !isolated("held_quit_cannot_escape_dialog") {
        return;
    }
    let original = flags();
    let f = Fixture::new("ok");
    f.run(&["scan"]);
    f.run(&["skip", "--id", "1"]);
    f.run(&["skip", "--id", "2"]);
    let mut a = app(&f, &["run", "--no-scan"]);
    until(|| flags() != original && screen().contains("暂无任务"));
    keys("5ul");
    until(|| screen().contains("确认选择"));
    send_keys("q", &[1]);
    until(|| !screen().contains("确认选择"));
    send_keys("q", &[1]);
    thread::sleep(Duration::from_millis(350));
    assert!(a.0.try_wait().unwrap().is_none());
    assert_eq!(f.job(1).0, "skipped");
    send_keys("q", &[0]);
    exit(&mut a, "q", 0);
    assert_eq!(flags(), original)
}

#[test]
fn newer_failure_invalidates_same_id() {
    if !isolated("newer_failure_invalidates_same_id") {
        return;
    }
    let f = Fixture::new("fail");
    let initial = flags();
    let mut a = app(&f, &["run"]);
    until(|| flags() != initial && screen().contains("处理结束"));
    keys("4ul");
    until(|| screen().contains("确认选择"));
    f.db().execute("UPDATE jobs SET started_at=started_at+1,finished_at=finished_at+1,error='新尝试' WHERE id=1",[]).unwrap();
    until(|| screen().contains("已刷新") && !screen().contains("确认选择"));
    keys("\r");
    until(|| screen().contains("新尝试"));
    assert_eq!(f.job(1).0, "failed");
    exit(&mut a, "q", 0);
    assert_eq!(flags(), initial);
}
