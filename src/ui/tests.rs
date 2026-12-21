use super::*;
use crate::config::{command_line, Config};
use chrono::{Local, TimeZone};
use ratatui::{
    backend::TestBackend,
    style::{Color, Modifier},
    Terminal,
};
use KeyCode::{Char, Enter, Esc, Tab};
use Status::*;

fn row(id: i64) -> Row {
    let src = format!(r"D:\Video\DASS-{}\DASS-{}-C.mp4", id + 22, id + 22);
    let path = format!(r"D:\Video\DASS-{}\DASS-{} - restored.mp4", id + 22, id + 22);
    Row {
        id,
        src,
        out: Some(path.clone()),
        preview: Some(path),
        size: Some(6_800_000_000),
        attempts: 1,
        error: Some("退出码 7  输入流读取失败，请检查文件完整性。".into()),
        code: Some(7),
        ..Default::default()
    }
}
fn page(ids: &[i64]) -> Page {
    Page {
        rows: ids.iter().copied().map(row).collect(),
        total: ids.len(),
        ..Default::default()
    }
}
fn fixture() -> View {
    let mut cfg: Config = serde_json::from_str(include_str!("../../defaults.json")).unwrap();
    cfg.jasna.exe = r"D:\Jasna\jasna.exe".into();
    let mut row = row(101);
    let start = Local
        .with_ymd_and_hms(2026, 12, 18, 0, 35, 25)
        .unwrap()
        .timestamp() as f64;
    row.start = Some(start);
    row.progress = Progress {
        pct: 40.,
        stage: Some("LTX 3/4 denoise".into()),
        stage_pct: 32.,
        last: String::new(),
    };
    let args = cfg.command(row.src.as_ref(), row.out.as_ref().unwrap().as_ref());
    let command = command_line(&args);
    let recent = HashMap::from([
        (Pending, page(&[102, 103, 104])),
        (Done, page(&[100, 99])),
        (Failed, page(&[97])),
        (Skipped, page(&[91])),
    ]);
    View {
        width: 120,
        height: 44,
        now: start + 7200.,
        current: Some(Current { row, args, command }),
        summary: Summary {
            pending: 23,
            running: 1,
            done: 92,
            failed: 2,
            skipped: 2,
            max_id: 124,
            ..Default::default()
        },
        recent,
        following: true,
        live: Lines {
            first: 0,
            total: 2,
            rows: vec![
                "LTX 2/4 encode: 100%|#| 1000/1000".into(),
                "LTX 3/4 denoise:  32%|▎| 320/1000".into(),
            ],
            expired: false,
        },
        ..Default::default()
    }
}
fn press(v: &mut View, k: KeyCode) -> Intent {
    v.key(KeyEvent::new(k, KeyModifiers::NONE))
}

fn frame(v: &mut View, w: u16, h: u16, name: &str) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    let frame = terminal.draw(|f| v.draw(f)).unwrap();
    let cells = &frame.buffer.content;
    if v.mono {
        assert!(cells
            .iter()
            .all(|c| c.fg == Color::Reset && c.bg == Color::Reset))
    }
    if !name.is_empty() && std::env::var_os("JAVQ_CAPTURE").is_some() {
        let rgb = |color| match color {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            _ => String::new(),
        };
        let rows = cells
            .chunks(w as usize)
            .map(|r| {
                r.iter()
                    .map(|c| {
                        (
                            c.symbol(),
                            rgb(c.fg),
                            rgb(c.bg),
                            c.modifier.contains(Modifier::BOLD),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        std::fs::write(
            format!("target/{name}.json"),
            serde_json::to_vec(&rows).unwrap(),
        )
        .unwrap();
    }
    cells
        .chunks(w as usize)
        .map(|r| {
            r.iter()
                .map(|c| c.symbol())
                .filter(|s| *s != " ")
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn overview_shows_only_the_latest_denoise_bar() {
    let mut v = fixture();
    let mut tracker = Tracker::default();
    tracker.start_video("DASS-123.mp4", None);
    let tracker = Mutex::new(tracker);
    let mut raw = String::from("LTX 2/4 encode: 100%|#| 16880/16880\r\n");
    for step in [
        1897, 1918, 1928, 1949, 1970, 1980, 2001, 2022, 2032, 2053, 2074, 2084,
    ] {
        raw.push_str(&format!("\rLTX 3/4 denoise:  12%|█▏        | {step}/16880 [02:48<2:08:56, 1.91step/s, run 4:47:57 left]"));
    }
    crate::progress::pump(raw.as_bytes(), io::sink(), &tracker).unwrap();
    v.live = tracker.into_inner().unwrap().lines(None, 12);
    let text = frame(&mut v, 109, 55, "");
    assert_eq!(text.matches("LTX3/4denoise").count(), 1, "{text}");
    assert!(text.contains("LTX2/4encode") && text.contains("2084/16880"));
    let compact = frame(&mut v, 80, 55, "");
    assert!(compact.contains("DASS-123|LTX3/4denoise:12%"), "{compact}");
}

#[test]
fn overview_only_interrupt_and_contextual_shortcuts() {
    let mut v = fixture();
    let ctrl = |v: &mut View, c| v.key(KeyEvent::new(Char(c), KeyModifiers::CONTROL));
    assert_eq!(press(&mut v, Char('q')), Intent::None);
    assert_eq!(press(&mut v, Char('Q')), Intent::None);
    assert_eq!(ctrl(&mut v, 'c'), Intent::Interrupt);
    press(&mut v, Char('z'));
    assert_eq!(v.screen, Screen::Detail(Panel::File));
    assert_eq!(ctrl(&mut v, 'c'), Intent::None);
    press(&mut v, Char('z'));
    assert_eq!(v.screen, Screen::Overview);
    press(&mut v, Char('?'));
    let help = frame(&mut v, 80, 24, "help");
    for key in [
        "快捷键帮助",
        "当前页面",
        "列表操作",
        "Ctrl+D",
        "Ctrl+P",
        "勾选",
        "展开栏目",
        "Ctrl+C",
    ] {
        assert!(help.contains(key), "{key}\n{help}");
    }
    assert!(!help.contains("做完后停"));
    assert_eq!(ctrl(&mut v, 'c'), Intent::None);
    press(&mut v, Char('?'));
    press(&mut v, Char('1'));
    v.page = page(&(1..=40).collect::<Vec<_>>());
    v.width = 80;
    v.height = 24;
    let step = render::page_size(v.width, v.height);
    assert_eq!(ctrl(&mut v, 'd'), Intent::Select(step));
    v.page.selected = step;
    for key in ['p', 'u'] {
        assert_eq!(ctrl(&mut v, key), Intent::Select(0));
    }
    v.page.selected = 0;
    press(&mut v, Char('v'));
    let marked = frame(&mut v, 80, 24, "marked");
    assert!(
        marked.contains("已选1项") && marked.contains(">*"),
        "{marked}"
    );
    press(&mut v, Char('i'));
    assert_eq!(v.screen, Screen::Item);
    press(&mut v, Char('z'));
    assert_eq!(v.screen, Screen::Item);
    press(&mut v, Esc);
    assert_eq!(v.screen, Screen::List);
    assert_eq!(v.marked.len(), 1);
    press(&mut v, Char('?'));
    let help = frame(&mut v, 80, 24, "list-help");
    assert!(
        help.contains("批量调序") && help.contains("批量跳过") && !help.contains("Ctrl+C"),
        "{help}"
    );
    v.mono = true;
    frame(&mut v, 26, 8, "");
    assert!(v.max_scroll > 0);
    press(&mut v, Esc);
    press(&mut v, Esc);
    assert!(v.marked.is_empty());
    assert_eq!(ctrl(&mut v, 'c'), Intent::None);
    press(&mut v, Char('s'));
    assert!(v.confirm.is_some());
    assert_eq!(ctrl(&mut v, 'c'), Intent::None);
    press(&mut v, Esc);
    press(&mut v, Char('e'));
    assert_eq!(ctrl(&mut v, 'c'), Intent::None);
    ctrl(&mut v, 'u');
    assert!(v.editor.as_ref().unwrap().text.is_empty());
    press(&mut v, Esc);
    press(&mut v, Esc);
    assert_eq!(ctrl(&mut v, 'c'), Intent::Interrupt);
}

#[test]
fn arrows_move_the_list_cursor_and_zoom_returns_to_the_same_panel() {
    let mut v = fixture();
    for panel in [Panel::State(Failed), Panel::Recent(Skipped)] {
        v.focus = panel;
        assert_eq!(press(&mut v, Char('z')), Intent::Load(0, None));
        assert_eq!(v.screen, Screen::List);
        press(&mut v, Char('z'));
        assert_eq!((v.screen, v.focus), (Screen::Overview, panel));
        press(&mut v, Char('z'));
        v.page = page(&[4, 5, 6]);
        for key in [KeyCode::Up, KeyCode::Left] {
            assert_eq!(press(&mut v, key), Intent::Select(2));
        }
        for key in [KeyCode::Down, KeyCode::Right] {
            assert_eq!(press(&mut v, key), Intent::Select(1));
        }
        press(&mut v, Char('v'));
        press(&mut v, Char('z'));
        assert_eq!((v.screen, v.focus), (Screen::Overview, panel));
        assert!(v.marked.is_empty());
    }
    press(&mut v, Char('d'));
    press(&mut v, Char('1'));
    press(&mut v, Char('z'));
    assert_eq!(v.focus, Panel::State(Pending));
    assert_eq!(v.screen, Screen::Overview);
    assert!(v.stack.is_empty());
    press(&mut v, Char('z'));
    v.page = page(&[4, 5, 6]);
    press(&mut v, Enter);
    assert_eq!(press(&mut v, KeyCode::Right), Intent::None);
    assert_eq!(press(&mut v, KeyCode::Down), Intent::Move(1));
}

#[test]
fn pending_positions_and_reorder_hints() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.page = page(&[321, 42, 7]);
    v.page.offset = 82;
    v.page.selected = 83;
    v.page.total = 114;
    let text = frame(&mut v, 80, 24, "pending-order");
    assert!(
        text.contains("待处理·114") && !text.contains("84/114") && !text.contains("全库96/120"),
        "{text}"
    );
    assert!(
        text.contains("83│#321") && text.contains(">84│#42") && text.contains("85│#7"),
        "{text}"
    );
    press(&mut v, Char('v'));
    press(&mut v, Enter);
    let text = frame(&mut v, 80, 24, "pending-move");
    let footer = text.lines().last().unwrap();
    assert!(
        footer.contains("Enter确认调序") && footer.contains("Esc退出调序"),
        "{footer}"
    );
    press(&mut v, Enter);
    assert!(!v.reordering && v.marked.is_empty());
    assert!(!frame(&mut v, 80, 24, "").contains("已选"));
}

#[test]
fn failed_log_ignores_horizontal_keys_and_live_offset() {
    let mut v = fixture();
    v.status = Failed;
    v.page = page(&[97]);
    v.screen = Screen::Disk;
    v.horizontal = 10;
    v.disk.rows = vec!["失败位置在行首".into(), "后续内容".into()];
    v.disk.total = 2;
    for key in [Char('h'), Char('l'), KeyCode::Left, KeyCode::Right] {
        press(&mut v, key);
        assert_eq!(v.horizontal, 10);
    }
    let text = frame(&mut v, 26, 9, "");
    assert!(
        text.contains("失败位置在行首") && text.contains("后续内容"),
        "{text}"
    );
    assert!(!v.hints().iter().any(|h| h.key == "h/l"));
    press(&mut v, Char('?'));
    assert!(!frame(&mut v, 80, 24, "").contains("横向滚动"));
}

#[test]
fn wrap_focus_across_rows_and_state_columns() {
    let mut v = fixture();
    for end in [End::Running, End::Finished] {
        v.end = end;
        v.focus = Panel::Queue;
        press(&mut v, KeyCode::Up);
        assert_eq!(v.focus, Panel::Recent(Skipped));
        press(&mut v, Char('j'));
        assert_eq!(v.focus, Panel::Queue);
        press(&mut v, Char('j'));
        assert_eq!(v.focus, Panel::State(Pending));
        press(&mut v, Char('h'));
        assert_eq!(v.focus, Panel::State(Skipped));
        press(&mut v, KeyCode::Right);
        assert_eq!(v.focus, Panel::State(Pending));
    }
}

#[test]
fn editing_keeps_utf8_boundaries_and_captures_shortcuts() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.page = page(&[9]);
    v.page.rows[0].preview = None;
    v.page.rows[0].out = None;
    press(&mut v, Char('e'));
    let path = "中文目录".repeat(60) + "末尾.mp4";
    v.editor.as_mut().unwrap().prefill(Some(&path));
    assert!(frame(&mut v, 80, 24, "").contains("末尾.mp4▏"));
    press(&mut v, KeyCode::Right);
    assert_eq!(v.editor.as_ref().unwrap().cursor, 0);
    press(&mut v, KeyCode::Left);
    assert_eq!(v.editor.as_ref().unwrap().cursor, path.len());
    press(&mut v, KeyCode::Home);
    press(&mut v, KeyCode::Delete);
    press(&mut v, KeyCode::Right);
    press(&mut v, KeyCode::Backspace);
    for c in "q/s?GG".chars() {
        assert_eq!(press(&mut v, Char(c)), Intent::None);
    }
    assert!(v.editor.as_ref().unwrap().text.starts_with("q/s?GG目录"));
    press(&mut v, Esc);
    assert_eq!(v.screen, Screen::List);
    press(&mut v, KeyCode::F(1));
    assert!(frame(&mut v, 100, 30, "").contains("向上搜索"));
}

#[test]
fn dashboard_buffers() {
    let mut v = fixture();
    for (w, h) in [(120, 44), (80, 24), (79, 24), (26, 8), (1, 1)] {
        let text = frame(&mut v, w, h, "");
        if w >= 79 {
            for needle in [
                "96/120",
                "80.0%",
                "40.0%",
                "DASS-123",
                "6.8GB",
                "02:00:00",
                "03:00:00",
                "05:35:25",
                "处理次数1",
            ] {
                assert!(text.contains(needle), "{needle}\n{text}");
            }
        }
        for p in v.panels() {
            v.focus = p;
            let text = frame(&mut v, w, h, "");
            if w >= 26 {
                assert_eq!(text.matches('▶').count(), 1, "{p:?}\n{text}")
            }
        }
        v.focus = Panel::File;
    }
    for p in [Panel::Progress, Panel::Input, Panel::Output, Panel::Command] {
        press(&mut v, Char('j'));
        assert_eq!(v.focus, p);
    }
    press(&mut v, Enter);
    press(&mut v, Char('l'));
    press(&mut v, Char('l'));
    let c = v.current.as_ref().unwrap();
    assert_eq!(c.args.len(), 38);
    let (src, command) = (c.row.src.clone(), c.command.clone());
    assert_eq!(press(&mut v, Char('y')), Intent::Copy(src, "参数"));
    assert_eq!(press(&mut v, Char('y')), Intent::Copy(command, "完整命令"));
    assert_eq!(press(&mut v, Char('Y')), Intent::None);
    press(&mut v, Esc);
    assert!(frame(&mut v, 120, 44, "wide").contains("3/38"));
    v.mono = true;
    assert!(frame(&mut v, 120, 44, "mono").contains("[D:"));
    v.mono = false;
    v.screen = Screen::Item;
    v.status = Failed;
    v.page = page(&[97]);
    assert!(frame(&mut v, 80, 24, "narrow").contains("失败原因"));
    v.end = End::Finished;
    v.screen = Screen::Overview;
    v.focus = Panel::Recent(Done);
    v.summary.running = 0;
    v.summary.done = 116;
    v.summary.pending = 0;
    v.recent.insert(Pending, Page::default());
    v.recent.insert(Done, page(&[124, 123, 122]));
    assert!(frame(&mut v, 100, 26, "finished").contains("处理结束"));
}
#[test]
fn dialogs_and_keys() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.page = page(&[97]);
    v.status = Failed;
    for (s, key) in [(Pending, 's'), (Skipped, 'u'), (Failed, 'u')] {
        v.status = s;
        for k in [Esc, Char('q'), Char('Q'), Enter] {
            press(&mut v, Char(key));
            assert!(!v.confirm.as_ref().unwrap().yes);
            assert!(v.hints().iter().all(|h| !h.right));
            if k != Enter {
                press(&mut v, Char('l'));
            }
            assert_eq!(press(&mut v, k), Intent::None);
            assert!(v.confirm.is_none());
        }
        press(&mut v, Char(key));
        press(&mut v, Char('l'));
        assert_eq!(press(&mut v, Enter), Intent::Submit(Action::Change(97, s)));
        v.readonly = true;
        press(&mut v, Char(key));
        assert!(v.confirm.is_none());
        v.readonly = false;
    }
    v.end = End::Limit;
    assert!(!v.can_continue());
    v.end = End::Finished;
    assert!(v.can_continue());
    press(&mut v, Char('c'));
    press(&mut v, Char('l'));
    assert_eq!(press(&mut v, Char('q')), Intent::None);
    assert_eq!(press(&mut v, Char('q')), Intent::Quit);
}
#[test]
fn flat_command_view_and_overview_actions() {
    let mut v = fixture();
    for panel in [Panel::File, Panel::Progress, Panel::Input, Panel::Output] {
        v.focus = panel;
        assert!(!v.hints().iter().any(|h| h.key == "Enter"));
        press(&mut v, Enter);
        assert_eq!(v.screen, Screen::Overview);
    }
    v.focus = Panel::Command;
    press(&mut v, Enter);
    let args = vec![
        "jasna.exe".to_owned(),
        "--input".into(),
        "中文 路径.mp4".into(),
        "--tail".into(),
    ];
    let c = v.current.as_mut().unwrap();
    c.command = command_line(&args);
    c.args = args;
    let text = frame(&mut v, 80, 24, "");
    assert_eq!(text.matches("jasna.exe").count(), 1, "{text}");
    assert!(
        text.contains("jasna.exe--input\"中文路径.mp4\"--tail"),
        "{text}"
    );
    assert!(v.hints().iter().any(|h| h.key == "yy"));
    assert!(!v.hints().iter().any(|h| matches!(h.key, "Enter" | "Y")));
    press(&mut v, Enter);
    assert_eq!(v.screen, Screen::Detail(Panel::Command));
    press(&mut v, Char('h'));
    assert_eq!(v.arg, 3);
    press(&mut v, KeyCode::Right);
    assert_eq!(v.arg, 0);
    let expected = Intent::Copy("jasna.exe".into(), "参数");
    assert_eq!(press(&mut v, Char('y')), expected);
    v.yank_until = Some(Instant::now());
    assert_eq!(press(&mut v, Char('y')), expected);
    press(&mut v, Char('l'));
    assert_eq!(
        press(&mut v, Char('y')),
        Intent::Copy("--input".into(), "参数")
    );
    press(&mut v, Esc);
    assert_eq!(v.screen, Screen::Overview);
}

#[test]
fn fields_and_scrolling() {
    let mut v = fixture();
    press(&mut v, Char('d'));
    assert_eq!(v.path().unwrap().1, "输入路径");
    press(&mut v, Tab);
    assert_eq!(v.path().unwrap().1, "输出路径");
    press(&mut v, Tab);
    let args = vec![
        "a".into(),
        "".into(),
        "\"中文 空格\\".into(),
        "长".repeat(800) + "--end",
    ];
    v.current.as_mut().unwrap().args = args.clone();
    for arg in args {
        assert_eq!(press(&mut v, Char('y')), Intent::Copy(arg, "参数"));
        press(&mut v, Char('l'));
    }
    assert_eq!(v.arg, 0);
    v.width = 26;
    v.height = 8;
    press(&mut v, Enter);
    assert_eq!(v.screen, Screen::Detail(Panel::File));
    frame(&mut v, 26, 8, "");
    press(&mut v, Char('G'));
    assert!(frame(&mut v, 26, 8, "").contains("--end"));
    let last = v.scroll;
    press(&mut v, Char('k'));
    assert_eq!(v.scroll + 1, last);
    press(&mut v, Char('j'));
    assert_eq!(v.scroll, last);
    press(&mut v, Char('j'));
    assert_eq!(v.scroll, 0);
    press(&mut v, Char('k'));
    assert_eq!(v.scroll, last);
    press(&mut v, Char('g'));
    press(&mut v, Char('g'));
    assert_eq!(v.arg, 0);
    v.screen = Screen::Detail(Panel::Live);
    v.live.first = 12;
    v.live.total = 14;
    press(&mut v, Char('k'));
    assert_eq!(v.live_anchor, Some(11));
    press(&mut v, Char('G'));
    assert!(v.following && v.live_anchor.is_none());
    v.live_oldest = 8;
    press(&mut v, Char('j'));
    assert_eq!(v.live_anchor, Some(8));
    press(&mut v, Char('k'));
    assert!(v.following && v.live_anchor.is_none());
}

#[test]
fn extension_and_contextual_help() {
    let mut v = fixture();
    let panel = Panel::ReadOnly("附加信息", "只读示例");
    v.extra = Some(panel);
    press(&mut v, Char('j'));
    press(&mut v, Char('j'));
    assert_eq!(v.focus, panel);
    assert!(frame(&mut v, 80, 24, "").contains("查看详情"));
    press(&mut v, Char('?'));
    assert!(frame(&mut v, 80, 24, "").contains("查看详情"));
    press(&mut v, Esc);
    press(&mut v, Enter);
    assert!(frame(&mut v, 80, 24, "").contains("只读示例"));
    press(&mut v, Esc);
    assert_eq!(v.focus, panel);
    press(&mut v, Char('j'));
    assert_eq!(v.focus, Panel::Input);
}
#[test]
fn table_headers_follow_nonempty_panels_and_status() {
    let mut v = fixture();
    for (w, h) in [(120, 44), (80, 52), (49, 62)] {
        let text = frame(&mut v, w, h, "");
        assert_eq!(text.matches("排序│序号│番号").count(), 4, "{text}");
        assert_eq!(text.matches("体积变更").count(), 1);
        assert_eq!(text.matches("│文件路径").count(), 4);
    }
    for status in [Done, Skipped, Failed, Pending] {
        v.recent.insert(status, Page::default());
        let text = frame(&mut v, 120, 44, "");
        assert_eq!(
            text.matches("排序│序号│番号").count(),
            v.recent
                .values()
                .filter(|page| !page.rows.is_empty())
                .count()
        );
        assert!(!text.contains("体积变更"));
    }
    v.screen = Screen::List;
    for status in Status::ALL {
        v.status = status;
        v.page = page(&[11, 9]);
        let text = frame(&mut v, 80, 24, "");
        let header = text.lines().nth(2).unwrap();
        assert!(header.contains("排序│序号│番号│文件大小"), "{header}");
        assert!(header.contains("│文件路径"));
        assert_eq!(header.contains("体积变更"), status == Done);
        assert!(text.contains(">1│#11") && text.contains("2│#9"));
        v.page = Page::default();
        assert!(!frame(&mut v, 80, 24, "").contains("排序"));
    }
}

#[test]
fn search_highlights_live_and_submitted_terms_in_color_and_mono() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.page = page(&[11, 12]);
    v.page.rows[0].src = format!(
        "{}İ中文AbC{}\\ABC-001.mp4",
        "路径".repeat(30),
        "长".repeat(30)
    );
    v.page.rows[0].out = Some("隐含输出.mp4".into());
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut hits = |v: &mut View, lines: std::ops::Range<usize>| {
        let frame = terminal.draw(|f| v.draw(f)).unwrap();
        frame.buffer.content[80 * lines.start..80 * lines.end]
            .iter()
            .filter(|c| c.modifier.contains(Modifier::UNDERLINED))
            .map(|c| {
                assert!(c.modifier.contains(Modifier::BOLD));
                if v.mono {
                    assert_eq!(c.fg, Color::Reset);
                } else {
                    assert_eq!(c.fg, render::YELLOW);
                }
                c.symbol()
            })
            .collect::<String>()
    };
    for c in "/中文abc".chars() {
        press(&mut v, Char(c));
    }
    assert_eq!(hits(&mut v, 3..4), "中文AbC");
    assert_eq!(press(&mut v, Enter), Intent::Search(false));
    v.mono = true;
    assert_eq!(hits(&mut v, 3..4), "中文AbC");
    for c in "\\abc".chars() {
        press(&mut v, Char(c));
    }
    assert_eq!(hits(&mut v, 3..4), "ABCAbC");
    press(&mut v, Esc);
    assert_eq!(hits(&mut v, 3..4), "中文AbC");
    for c in "/#1".chars() {
        press(&mut v, Char(c));
    }
    assert_eq!(hits(&mut v, 3..5), "#1#1");
    press(&mut v, Esc);
    for c in "/隐含".chars() {
        press(&mut v, Char(c));
    }
    assert_eq!(hits(&mut v, 15..22), "隐含");
    press(&mut v, Esc);
    press(&mut v, Char('3'));
    assert!(v.last_search.is_none());
}

#[test]
fn navigation_hints_are_only_shown_in_help() {
    let mut v = fixture();
    v.focus = Panel::State(Pending);
    v.page = page(&[1, 2]);
    for mono in [false, true] {
        v.mono = mono;
        for screen in [
            Screen::Overview,
            Screen::List,
            Screen::Item,
            Screen::Detail(Panel::Command),
            Screen::Detail(Panel::Live),
            Screen::Disk,
        ] {
            v.screen = screen;
            for width in [26, 80, 180] {
                let text = frame(&mut v, width, 30, "");
                let footer = text.lines().last().unwrap();
                assert!(footer.contains('?'), "{footer}");
                for key in [
                    "↑", "↓", "←", "→", "1-5", "直达", "j/k", "h/l", "gg", "G", "z",
                ] {
                    assert!(!footer.contains(key), "{screen:?} {footer}");
                }
                if screen == Screen::Overview {
                    for i in 1..=5 {
                        assert!(!text.contains(&format!("[{i}]")));
                    }
                }
            }
        }
    }
    v.screen = Screen::Overview;
    press(&mut v, Char('?'));
    let help = frame(&mut v, 120, 44, "");
    for key in [
        "方向键",
        "直达全库",
        "j/k",
        "h/l",
        "gg/Home",
        "G/End",
        "z展开栏目",
        "在确认框中选择",
    ] {
        assert!(help.contains(key), "{key}\n{help}");
    }
    press(&mut v, Esc);
    press(&mut v, Char('z'));
    assert_eq!(v.screen, Screen::List);
    press(&mut v, Char('?'));
    let help = frame(&mut v, 120, 44, "");
    assert!(help.contains("z返回总览") && help.contains("↑/←上一项"));
    press(&mut v, Esc);
    press(&mut v, Enter);
    let text = frame(&mut v, 120, 44, "");
    let footer = text.lines().last().unwrap();
    assert_eq!(footer, "[Enter]确认调序[Esc]退出调序");
}

#[test]
fn formatting_alignment_and_footer() {
    let mut v = fixture();
    v.summary.max_id = 10000;
    for (s, id) in [(Pending, 9), (Done, 10000), (Failed, 100), (Skipped, 99)] {
        let mut p = page(&[id]);
        if id == 99 {
            p.rows[0].src = "特别长的中文标题和附加说明.mp4".into()
        }
        v.recent.insert(s, p);
    }
    let mut terminal = Terminal::new(TestBackend::new(120, 44)).unwrap();
    let view = terminal.draw(|f| v.draw(f)).unwrap();
    let coords = view
        .buffer
        .content
        .chunks(120)
        .filter(|line| {
            line.iter().any(|c| c.symbol() == "序")
                && line.iter().filter(|c| c.symbol() == "│").count() >= 4
        })
        .map(|line| {
            line.iter()
                .enumerate()
                .filter_map(|(i, c)| (c.symbol() == "│").then_some(i))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(coords.len(), 4);
    assert!(coords.windows(2).all(|w| w[0] == w[1]));
    for w in [120, 80, 79, 26] {
        for mono in [false, true] {
            v.mono = mono;
            v.end = End::Running;
            for state in ["", "graceful", "now"] {
                v.stopping = state.into();
                let text = frame(&mut v, w, 24, "");
                let footer = text.lines().last().unwrap();
                assert!(footer.contains("Ctrl+C"));
                if mono {
                    assert!(footer.contains("[Ctrl+C]"))
                }
            }
            v.stopping.clear();
            v.end = End::Finished;
            v.readonly = true;
            let text = frame(&mut v, w, 24, "");
            assert!(text.lines().last().unwrap().contains("退出"));
            v.readonly = false;
        }
    }
}

#[test]
fn copy_and_locate_are_bound_to_the_visible_field() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.page = page(&[102]);
    v.status = Pending;
    v.page.rows[0].src = r"D:\中文 目录\a & b.mp4".into();
    let input = v.page.rows[0].src.clone();
    let preview = v.page.rows[0].preview.take().unwrap();
    assert_eq!(
        press(&mut v, Char('y')),
        Intent::Copy(input.clone(), "输入路径")
    );
    assert_eq!(press(&mut v, Char('o')), Intent::Locate(input));
    v.session = true;
    assert_eq!(press(&mut v, Char('y')), Intent::None);
    assert_eq!(press(&mut v, Char('o')), Intent::None);
    v.page.rows[0].preview = Some(preview.clone());
    assert_eq!(
        press(&mut v, Char('y')),
        Intent::Copy(preview.clone(), "预计输出路径")
    );
    assert_eq!(press(&mut v, Char('o')), Intent::Locate(preview));
}

#[test]
fn page_keys_return_targets_and_viewport() {
    let mut v = fixture();
    v.width = 80;
    v.height = 24;
    assert_eq!(v.visible_lines(Panel::Recent(Pending)), 0);
    press(&mut v, KeyCode::Home);
    for _ in 0..6 {
        press(&mut v, KeyCode::PageDown);
    }
    assert_eq!(v.focus, Panel::Recent(Skipped));
    assert!(v.visible_lines(Panel::Recent(Pending)) > 0);
    for _ in 0..6 {
        press(&mut v, KeyCode::PageUp);
    }
    assert_eq!(v.focus, Panel::Queue);
    press(&mut v, Enter);
    press(&mut v, Char('2'));
    v.page = page(&[101]);
    press(&mut v, Tab);
    assert_eq!(v.field, Field::Output);
    press(&mut v, Char('d'));
    assert_eq!(v.field, Field::Input);
    press(&mut v, Esc);
    assert_eq!(v.field, Field::Output);
    assert_eq!(v.path().unwrap().1, "输出路径");
    press(&mut v, Esc);
    press(&mut v, Esc);
    assert_eq!(v.screen, Screen::Detail(Panel::Queue));
}

#[test]
fn compact_confirmation_and_hidden_submit() {
    let mut v = fixture();
    v.screen = Screen::List;
    v.status = Failed;
    v.page = page(&[97]);
    v.page.rows[0].src = "路径".repeat(120) + "\\X-001.mp4";
    v.width = 26;
    v.height = 8;
    press(&mut v, Char('u'));
    press(&mut v, Char('l'));
    let text = frame(&mut v, 26, 8, "");
    assert!(!text.contains("h/l"));
    for needle in ["#97", "失败", "Enter", "Esc"] {
        assert!(text.contains(needle), "{text}")
    }
    v.width = 10;
    v.height = 4;
    assert_eq!(press(&mut v, Enter), Intent::None);
    assert!(v.confirm.is_some());
    press(&mut v, Esc);
    assert!(v.confirm.is_none());
}
