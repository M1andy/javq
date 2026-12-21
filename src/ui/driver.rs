use super::*;
use crate::config::Config;
use std::sync::{mpsc, Arc};

struct Failure {
    start: Option<f64>,
    finish: Option<f64>,
    segment: Option<history::Segment>,
    truncated: bool,
}

pub struct Dashboard {
    terminal: Option<DefaultTerminal>,
    view: View,
    data: Option<Data>,
    tracker: Option<Arc<Mutex<Tracker>>>,
    last: Option<Instant>,
    version: Option<i64>,
    stale: f64,
    feedback_at: Option<Instant>,
    reader: Option<history::Reader>,
    failures: HashMap<i64, Failure>,
    pending: Option<mpsc::Receiver<Result<String>>>,
    copy: Option<(String, &'static str)>,
    probe: Option<(String, mpsc::Receiver<bool>, Instant)>,
    discard: bool,
    held: std::collections::HashSet<KeyCode>,
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        if self.terminal.is_some() {
            let _ = ratatui::try_restore();
        }
    }
}

impl Dashboard {
    pub fn start(cfg: &Config) -> Self {
        let terminal = if io::stdin().is_terminal() && io::stdout().is_terminal() {
            ratatui::try_init()
                .map_err(|_| {
                    let _ = ratatui::try_restore();
                })
                .ok()
        } else {
            None
        };
        Self::new(cfg, terminal)
    }
    fn new(cfg: &Config, terminal: Option<DefaultTerminal>) -> Self {
        Self {
            data: terminal.as_ref().map(|_| Data::new(cfg)),
            terminal,
            view: View {
                mono: std::env::var_os("NO_COLOR").is_some(),
                following: true,
                ..View::default()
            },
            tracker: None,
            last: None,
            version: None,
            stale: cfg.queue.heartbeat_stale_sec,
            feedback_at: None,
            reader: None,
            failures: HashMap::new(),
            pending: None,
            copy: None,
            probe: None,
            discard: false,
            held: Default::default(),
        }
    }
    pub fn interactive(&self) -> bool {
        self.terminal.is_some()
    }
    pub fn notice(&self, message: &str) {
        if self.terminal.is_none() {
            println!("{}", clean(message))
        }
    }
    pub fn begin(
        &mut self,
        db: &Connection,
        id: i64,
        args: Vec<String>,
        command: &str,
        tracker: Arc<Mutex<Tracker>>,
    ) -> Result<()> {
        self.last = None;
        if self.terminal.is_some() {
            let row = Row::load(db, id)?;
            {
                let mut previous = self
                    .tracker
                    .as_ref()
                    .map(|t| t.lock().unwrap_or_else(|e| e.into_inner()));
                tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .start_video(&row.src, previous.as_deref_mut());
            }
            self.view.current = Some(Current {
                row,
                args,
                command: command.into(),
            });
            self.view.following = true;
            self.view.live_anchor = None;
            self.view.live_oldest = 0;
            self.view.added = 0;
            self.view.live = Lines::default();
            self.view.arg = 0;
            self.view.yank_until = None;
            self.view.offsets.retain(|panel, _| *panel == Panel::Queue);
            self.view.horizontal = 0;
            let per_attempt = |screen: Screen| {
                matches!(
                    screen,
                    Screen::Detail(Panel::File | Panel::Command | Panel::Live)
                )
            };
            if per_attempt(self.view.screen) {
                self.view.scroll = 0
            }
            for entry in &mut self.view.stack {
                if per_attempt(entry.screen) {
                    entry.scroll = 0
                }
            }
            self.tracker = Some(tracker);
            self.version = None;
        }
        Ok(())
    }
    pub fn committed(
        &mut self,
        db: &Connection,
        id: i64,
        status: Status,
        segment: Option<history::Segment>,
    ) -> Result<()> {
        if let Some(data) = &mut self.data {
            data.record(db, id, status)?;
            if let Some(c) = self
                .view
                .current
                .as_mut()
                .filter(|c| c.row.id == id && c.row.finish.is_none())
            {
                c.row.finish = Some(db::now());
                if status == Status::Done {
                    c.row.progress.pct = 100.;
                    c.row.progress.stage_pct = 100.;
                }
            }
            self.failures.remove(&id);
            if status == Status::Failed {
                let row = Row::load(db, id)?;
                let truncated = segment.is_some()
                    && self
                        .tracker
                        .as_ref()
                        .is_some_and(|t| t.lock().is_ok_and(|t| t.truncated));
                self.failures.insert(
                    id,
                    Failure {
                        start: row.start,
                        finish: row.finish,
                        segment,
                        truncated,
                    },
                );
            }
            self.version = None;
        }
        Ok(())
    }
    fn message(&mut self, message: String) {
        self.view.feedback = Some(clean(&message));
        self.feedback_at = Some(Instant::now())
    }
    fn selected(&mut self) {
        let v = &mut self.view;
        let key = (v.status, v.session);
        v.truncated = false;
        if let Some(r) = v.page.row() {
            v.selection.insert(key, (v.page.selected, r.id));
            v.truncated = self
                .failures
                .get(&r.id)
                .is_some_and(|f| f.start == r.start && f.finish == r.finish && f.truncated);
        } else {
            v.selection.remove(&key);
        }
    }

    fn load(
        &mut self,
        db: &Connection,
        index: usize,
        anchor: Option<i64>,
        reloading: bool,
    ) -> Result<()> {
        let v = &mut self.view;
        let limit = render::page_size(v.width, v.height);
        let top = if !reloading && index.abs_diff(v.page.selected) >= limit {
            // Preserve the cursor's screen position on a full-page jump.
            index.saturating_sub(v.page.selected.saturating_sub(v.page.offset))
        } else {
            v.page.offset
        };
        let top = if anchor.is_none() {
            Page::viewport_top(top, limit, v.page.total, v.page.selected, index)
        } else {
            top
        };
        let page = self.data.as_ref().unwrap().page(
            db,
            v.status,
            v.session,
            index,
            anchor,
            top..top + limit,
        )?;
        let replaced = reloading
            && match (v.row(), page.row()) {
                (Some(old), Some(new)) => !old.same_attempt(new),
                (None, None) => false,
                _ => true,
            };
        let lost = page.lost;
        let stale_marks =
            reloading && !v.marked.is_empty() && !Row::unchanged(db, &v.marked, v.status)?;
        v.page = page;
        if v.status == Status::Running && v.readonly {
            v.other_command = db::get(db, "jasna_command")?;
        }
        if replaced {
            self.reader = None;
            v.confirm = None;

            if v.contains(Screen::Item) || v.contains(Screen::Disk) {
                while v.screen != Screen::List && !v.stack.is_empty() {
                    v.back()
                }
            }
            v.field = Field::Input;
        }
        if lost || replaced || stale_marks {
            // Buffered keys targeted the previously displayed row.
            v.confirm = None;
            v.marked.clear();
            v.editor = None;
            v.reordering = false;
            self.discard = true;
            self.message("任务状态已变化，已刷新".into())
        }
        self.selected();
        Ok(())
    }
    fn refresh(&mut self, db: &Connection, manual: bool, resized: bool) -> Result<()> {
        let version: i64 = db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let changed = manual || self.version != Some(version);
        let v = &mut self.view;
        let running = v.end == End::Running;
        v.readonly = !running && db::owner(db, self.stale)?.is_some();
        let data = self.data.as_mut().unwrap();
        let budget = if running && v.stopping.is_empty() {
            v.remaining
        } else {
            Some(0)
        };
        data.refresh(db, budget, changed)?;
        if changed {
            v.summary = data.summary.clone();
            for s in [
                Status::Pending,
                Status::Done,
                Status::Failed,
                Status::Skipped,
            ] {
                v.recent.insert(s, data.page(db, s, true, 0, None, 0..3)?);
            }
        }
        if changed || resized {
            if v.contains(Screen::List) {
                let sel = v.page.selected;
                let id = v.row().map(|r| r.id);
                self.load(db, sel, id, true)?;
            }
            self.version = Some(version);
        }
        let v = &mut self.view;
        if v.editing_queue() && (v.readonly || !v.stopping.is_empty()) {
            v.editor = None;
            v.reordering = false;
            self.discard = true;
            self.message("执行权已变化或正在停止，已退出编辑".into());
        }
        let v = &mut self.view;
        if v.confirm.as_ref().is_some_and(|c| {
            v.readonly
                || !v.stopping.is_empty()
                || match c.action {
                    Action::Continue => !v.can_continue(),
                    Action::Change(id, _) => v.row().is_none_or(|r| r.id != id),
                }
        }) {
            v.confirm = None;
            self.discard = true;
            self.message("状态或执行权已变化，确认已取消".into())
        }
        self.previews(manual);
        Ok(())
    }
    fn previews(&mut self, manual: bool) {
        let v = &mut self.view;
        let data = self.data.as_mut().unwrap();
        match v.screen {
            Screen::Overview => {
                let limits: HashMap<_, _> = v
                    .recent
                    .keys()
                    .map(|&s| (s, v.visible_lines(Panel::Recent(s))))
                    .collect();
                data.verify(
                    v.recent.iter_mut().flat_map(|(&s, page)| {
                        page.rows
                            .iter_mut()
                            .take(limits[&s])
                            .map(move |row| (s, row))
                    }),
                    manual,
                );
            }
            Screen::List | Screen::Item => {
                let index = v.page.selected.saturating_sub(v.page.offset);
                let rows = if v.screen == Screen::List {
                    &mut v.page.rows[..]
                } else {
                    v.page.rows.get_mut(index..=index).unwrap_or_default()
                };
                data.verify(rows.iter_mut().map(|row| (v.status, row)), manual);
            }
            _ => data.verify([], manual),
        }
        if let Some(editor) = &mut v.editor {
            editor.prefill(v.page.row().and_then(|row| row.preview.as_deref()));
        }
    }
    fn background(&mut self) {
        if self
            .feedback_at
            .is_some_and(|t| t.elapsed() > Duration::from_secs(3))
        {
            self.view.feedback = None
        }
        if let Some(rx) = &self.pending {
            if let Ok(res) = rx.try_recv() {
                self.pending = None;
                self.message(match res {
                    Ok(msg) => format!("✓ {msg}"),
                    Err(e) => format!("✗ {e}"),
                })
            }
        }
        // Wait for the second y before starting a clipboard write. A newer
        // copy replaces any queued value, including while Explorer is busy.
        if self.pending.is_none() && self.view.yank_until.is_none_or(|t| Instant::now() >= t) {
            if let Some((s, label)) = self.copy.take() {
                if let Err(e) = self.desktop(move || desktop::copy(&s, label)) {
                    self.message(format!("✗ {e}"))
                }
            }
        }
        let v = &mut self.view;
        if let Some((path, _)) = v.path() {
            let same = self.probe.as_ref().is_some_and(|(p, _, _)| p == path);
            // At most one filesystem probe is in flight, including on disconnected drives.
            let mut waiting = false;
            if let Some((_, rx, _)) = &self.probe {
                match rx.try_recv() {
                    Ok(exists) if same => v.exists = exists,
                    Err(mpsc::TryRecvError::Empty) => waiting = true,
                    _ => {}
                }
            }
            if !same {
                v.exists = false
            }
            let due = self
                .probe
                .as_ref()
                .is_none_or(|(_, _, t)| t.elapsed().as_secs() >= 2);
            if !waiting && (!same || due) {
                let path = v.path().unwrap().0.to_owned();
                let file = std::path::PathBuf::from(&path);
                let (tx, rx) = mpsc::channel();
                let _ = std::thread::Builder::new().spawn(move || {
                    let _ = tx.send(file.is_file());
                });
                self.probe = Some((path, rx, Instant::now()));
            }
        }
        let limit = render::log_size(v.width, v.height);
        let live_limit = match v.screen {
            Screen::Overview => v.visible_lines(Panel::Live),
            Screen::Detail(Panel::Live) => limit,
            _ => 0,
        };
        if let Some(t) = &self.tracker {
            let t = t.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = &mut v.current {
                if c.row.finish.is_none() || c.row.progress.pct < 100. {
                    c.row.progress = t.state.clone();
                }
                if v.status == Status::Running {
                    if let Some(r) = v
                        .page
                        .rows
                        .iter_mut()
                        .find(|r| r.id == c.row.id && r.start == c.row.start)
                    {
                        r.progress = t.state.clone()
                    }
                }
            }
            if live_limit > 0 {
                v.live_oldest = t.oldest();
                let lines = t.lines(v.live_anchor, live_limit);
                if lines.expired {
                    v.live_anchor = Some(lines.first);
                }
                if !v.following {
                    v.added += lines.total.saturating_sub(v.live.total)
                }
                v.live = lines;
            }
        }
        if v.screen == Screen::Disk {
            if let Some(r) = &mut self.reader {
                let width = v.width.saturating_sub(4).max(1) as u16;
                match r.page(v.disk_anchor, limit, width) {
                    Ok(Some(lines)) => {
                        if v.disk_anchor.is_some() {
                            v.disk_anchor = Some(lines.first);
                        }
                        v.disk = lines;
                    }
                    Err(e) => v.disk_error = Some(e),
                    _ => {}
                }
            }
        } else if !v.contains(Screen::Disk) {
            self.reader = None
        }
    }
    fn desktop(&mut self, task: impl FnOnce() -> Result<String> + Send + 'static) -> Result<()> {
        anyhow::ensure!(self.pending.is_none(), "上个操作仍在执行");
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(task());
        })?;
        self.pending = Some(rx);
        Ok(())
    }
    fn apply(&mut self, db: &mut Connection, intent: Intent) -> Result<bool> {
        match intent {
            Intent::None => {}
            Intent::Load(i, id) => self.load(db, i, id, false)?,
            Intent::CheckOutput => {
                if let Some(editor) = &mut self.view.editor {
                    editor.start_check()?;
                }
            }
            Intent::Search(backwards) => {
                let v = &self.view;
                if let Some((query, _)) = &v.last_search {
                    let found = self
                        .data
                        .as_ref()
                        .unwrap()
                        .search(db, v.status, v.session, &v.page, query, backwards)?;
                    if let Some(i) = found {
                        self.view.feedback = None;
                        self.load(db, i, None, false)?;
                    } else {
                        self.message(format!("未找到 {query}"));
                    }
                }
            }
            Intent::Move(_) | Intent::Shift(_) | Intent::SetOutput(_) => {
                let v = &mut self.view;
                let row = v
                    .row()
                    .filter(|_| v.status == Status::Pending && !v.readonly && v.stopping.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("无法修改当前任务"))?;
                let id = row.id;
                let running = v.end == End::Running;
                self.version = None;
                db.busy_timeout(Duration::from_millis(40))?;
                let result = match &intent {
                    Intent::Move(target) => db::move_pending(db, row, *target, running, self.stale),
                    Intent::Shift(delta) => db::shift_pending(
                        db,
                        &mut v.marked,
                        *delta,
                        v.page.total,
                        running,
                        self.stale,
                    ),
                    Intent::SetOutput(path) => db::set_output(db, row, path, running, self.stale),
                    _ => unreachable!(),
                };
                db.busy_timeout(Duration::from_secs(8))?;
                result?;
                if matches!(intent, Intent::SetOutput(_)) {
                    self.view.editor = None;
                    // Refresh the attempt identity before checking for external changes.
                    self.load(db, self.view.page.selected, Some(id), false)?;
                    self.message(format!("✓ #{id} 已保存预计输出路径"));
                }
                self.refresh(db, false, false)?;
            }
            Intent::Select(i) => {
                let page = &mut self.view.page;
                let visible = (page.offset..page.offset + page.rows.len()).contains(&i);
                if visible
                    && Page::viewport_top(
                        page.offset,
                        page.rows.len(),
                        page.total,
                        page.selected,
                        i,
                    ) == page.offset
                {
                    page.selected = i;
                    self.selected();
                } else {
                    self.load(db, i, None, false)?
                }
            }
            Intent::Quit => return Ok(true),
            Intent::Interrupt => {
                if self.view.end != End::Running {
                    return Ok(true);
                }
                INTERRUPTS.fetch_add(1, Ordering::SeqCst);
                self.view.stopping = "now".into();
                self.version = None;
            }
            Intent::Refresh => self.refresh(db, true, false)?,
            Intent::Copy(s, label) => self.copy = Some((s, label)),
            Intent::Locate(s) => self.desktop(move || desktop::locate(&s))?,
            Intent::Read => {
                if let Some(r) = self.view.row() {
                    if r.error
                        .as_deref()
                        .is_some_and(|e| e.starts_with("无法写入日志"))
                    {
                        self.reader = None;
                        self.view.disk_error = Some("本次未创建日志".into())
                    } else {
                        let segment = self
                            .failures
                            .get(&r.id)
                            .filter(|f| f.start == r.start && f.finish == r.finish)
                            .and_then(|f| f.segment.clone());
                        self.reader =
                            Some(history::Reader::new(r.id, r.attempts, r.start, segment));
                    }
                }
            }
            Intent::Submit(action) => {
                self.version = None;
                db.busy_timeout(Duration::from_millis(40))?;
                let result = match action {
                    Action::Continue => db::resume(db, self.stale),
                    Action::Change(id, status) => {
                        if let Some(row) = self
                            .view
                            .row()
                            .filter(|r| r.id == id && self.view.status == status)
                        {
                            let selected = if self.view.marked.is_empty() {
                                std::slice::from_ref(row)
                            } else {
                                &self.view.marked
                            };
                            db::change(
                                db,
                                selected,
                                status,
                                self.view.end == End::Running,
                                self.stale,
                            )
                        } else {
                            Err(anyhow::anyhow!("任务状态已变化，已刷新"))
                        }
                    }
                };
                db.busy_timeout(Duration::from_secs(8))?;
                result?;
                match action {
                    Action::Continue => {
                        self.view.end = End::Running;
                        self.view.current = None;
                        self.tracker = None;
                        self.view.focus = Panel::File;
                        self.view.screen = Screen::Overview;
                        self.view.stack.clear();
                        self.view.marked.clear();
                        self.last = None;
                        return Ok(true);
                    }
                    Action::Change(id, status) => {
                        let skip = status == Status::Pending;
                        let target = if skip {
                            Status::Skipped
                        } else {
                            Status::Pending
                        };
                        let marked = std::mem::take(&mut self.view.marked);
                        let label = if marked.is_empty() {
                            self.committed(db, id, target, None)?;
                            format!("#{id}")
                        } else {
                            for row in &marked {
                                self.committed(db, row.id, target, None)?;
                            }
                            format!("{} 项", marked.len())
                        };
                        self.refresh(db, true, false)?;
                        self.discard = false;
                        self.message(format!(
                            "✓ {label} {}",
                            if skip {
                                "已跳过"
                            } else {
                                "已重新入队，已加入待处理"
                            }
                        ));
                    }
                }
            }
        }
        self.previews(false);
        Ok(false)
    }

    pub fn tick(
        &mut self,
        db: &mut Connection,
        remaining: Option<u32>,
        stop: &str,
        progress: Option<(i64, &Progress)>,
    ) -> Result<()> {
        if self.terminal.is_none() {
            if let Some((id, p)) = progress {
                if self.last.is_none_or(|t| t.elapsed().as_secs() >= 5) {
                    println!(
                        "#{id} {:.1}%  {}  {}",
                        p.pct,
                        p.stage.as_deref().unwrap_or("启动中"),
                        clean(&p.last)
                    );
                    self.last = Some(Instant::now());
                }
            }
            return Ok(());
        }
        self.view.remaining = remaining;
        if self.view.stopping != stop && (self.view.stopping.is_empty() || stop == "now") {
            self.version = None;
            self.last = None;
            self.view.stopping = stop.into();
        }
        self.events(db).map(|_| ())
    }

    // On Windows a held key may produce multiple Press events before its Release.
    fn accept_key(&mut self, key: KeyEvent) -> bool {
        let code = match key.code {
            KeyCode::Char('c' | 'C') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                KeyCode::Char('\u{3}')
            }
            KeyCode::Char(c @ ('q' | 'Q' | 's' | 'u' | 'c' | 'C' | 'v' | 'z' | '?')) => {
                KeyCode::Char(c.to_ascii_lowercase())
            }
            KeyCode::Enter | KeyCode::Esc => key.code,
            _ => return key.kind != KeyEventKind::Release,
        };
        match key.kind {
            KeyEventKind::Press => self.held.insert(code),
            KeyEventKind::Release => {
                self.held.remove(&code);
                if matches!(code, KeyCode::Char('c' | '\u{3}')) {
                    self.held.remove(&KeyCode::Char('c'));
                    self.held.remove(&KeyCode::Char('\u{3}'));
                }
                false
            }
            KeyEventKind::Repeat => false,
        }
    }
    // The receiver belongs to this edit only. Esc, a stale selection or
    // a worker takeover drops it, so a late result cannot modify another job.
    fn finish_output(&mut self, db: &mut Connection) -> Result<()> {
        if let Some(result) = self.view.editor.as_mut().and_then(edit::Editor::checked) {
            self.apply(db, Intent::SetOutput(result?))?;
        }
        Ok(())
    }

    fn events(&mut self, db: &mut Connection) -> Result<bool> {
        let running = self.view.end == End::Running;
        let mut keys = Vec::new();
        let mut resized = false;
        for _ in 0..32 {
            if !event::poll(Duration::ZERO)? {
                break;
            }
            match event::read()? {
                Event::Resize(..) => resized = true,
                Event::Key(k) if self.accept_key(k) => keys.push(k),
                _ => {}
            }
        }
        if INTERRUPTS.load(Ordering::SeqCst) > 0 {
            if !running {
                return Ok(true);
            }
            self.view.confirm = None;
            if self.view.stopping != "now" {
                self.version = None;
                self.last = None;
            }
            self.view.stopping = "now".into();
        }
        if !resized
            && !self.discard
            && keys.is_empty()
            && self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return Ok(false);
        }
        let (w, h) = crossterm::terminal::size()?;
        resized |= (self.view.width, self.view.height) != (w as usize, h as usize);
        self.view.width = w as usize;
        self.view.height = h as usize;
        if running
            && self.view.stopping.is_empty()
            && (!keys.is_empty() || self.view.confirm.is_some())
        {
            self.view.stopping = db::get(db, "stop_flag")?;
            if !self.view.stopping.is_empty() {
                self.version = None;
            }
        }
        self.view.now = db::now();
        let modal_before_refresh = self.discard
            || self.view.confirm.is_some()
            || self.view.editor.is_some()
            || self.view.reordering;
        self.refresh(db, false, resized)?;
        if self.discard {
            if modal_before_refresh
                || !matches!(keys.first().map(|k| k.code), Some(KeyCode::Char('q' | 'Q')))
            {
                keys.clear();
            }
            self.discard = event::poll(Duration::ZERO)?;
        }
        let mut quit = false;
        for k in keys {
            if INTERRUPTS.load(Ordering::SeqCst) > 0
                && !(k.modifiers == KeyModifiers::CONTROL
                    && matches!(k.code, KeyCode::Char('c' | 'C')))
            {
                continue;
            }
            let modal = self.view.confirm.is_some();
            let intent = self.view.key(k);
            let continuing = intent == Intent::Submit(Action::Continue);
            match self.apply(db, intent) {
                Ok(true) if continuing => {
                    self.discard = event::poll(Duration::ZERO).unwrap_or(true);
                    return Ok(true);
                }
                Ok(true) => {
                    quit = true;
                    break;
                }
                Ok(false) => {}
                Err(err) => {
                    self.message(format!("✗ {err}"));
                    self.refresh(db, false, resized)?;
                }
            }
            if self.discard || modal && self.view.confirm.is_none() {
                self.discard = event::poll(Duration::ZERO)?;
                break;
            }
        }
        if let Err(err) = self.finish_output(db) {
            self.message(format!("✗ {err}"));
            self.refresh(db, false, resized)?;
        }
        self.background();
        self.terminal
            .as_mut()
            .unwrap()
            .draw(|f| self.view.draw(f))?;
        self.last = Some(Instant::now());
        Ok(quit)
    }
    // true means the new round already owns the lock.
    pub fn finish(
        &mut self,
        db: &mut Connection,
        end: End,
        remaining: Option<u32>,
        done: u32,
    ) -> Result<bool> {
        if self.terminal.is_none() {
            return Ok(false);
        }
        self.last = None;
        self.version = None;
        self.view.end = end;
        self.view.remaining = remaining;
        self.view.stopping.clear();
        if self.view.confirm.take().is_some() {
            self.discard = true;
            self.message("处理已结束，确认已取消".into())
        }
        if !matches!(self.view.focus, Panel::Recent(_) | Panel::State(_)) {
            self.view.focus = if done > 0 {
                Panel::Recent(Status::Done)
            } else {
                Panel::Queue
            };
        }
        loop {
            if self.events(db)? {
                return Ok(self.view.end == End::Running);
            }
            event::poll(Duration::from_millis(200))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    fn fixture() -> Result<(Dashboard, Connection)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute_batch("INSERT INTO jobs(id,src_key,src_path,status) VALUES(1,'a','a','failed'),(2,'b','b','failed'),(3,'c','c','pending');")?;
        let cfg = serde_json::from_str(include_str!("../../defaults.json"))?;
        let mut app = Dashboard::new(&cfg, None);
        app.data = Some(Data::new(&cfg));
        app.view.width = 80;
        app.view.height = 24;
        app.refresh(&db, true, false)?;
        Ok((app, db))
    }

    fn send(app: &mut Dashboard, db: &mut Connection, code: KeyCode) -> Result<()> {
        let intent = app.view.key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(!app.apply(db, intent)?);
        Ok(())
    }

    fn type_text(app: &mut Dashboard, db: &mut Connection, text: &str) -> Result<()> {
        for c in text.chars() {
            send(app, db, KeyCode::Char(c))?;
        }
        Ok(())
    }

    #[test]
    fn all_lists_scroll_one_row_at_a_time_and_keep_the_cursor_on_page_jumps() -> Result<()> {
        use KeyCode::*;
        for status in Status::ALL {
            for session in [false, true] {
                if session && status == Running {
                    continue;
                }
                let (mut app, mut db) = fixture()?;
                db.execute_batch(
                    "WITH RECURSIVE ids(n) AS (VALUES(4) UNION ALL SELECT n+1 FROM ids WHERE n<37)
                     INSERT INTO jobs(id,src_key,src_path) SELECT n,n,n FROM ids;",
                )?;
                db.execute("UPDATE jobs SET status=?, finished_at=id", [status.key()])?;
                if session && status != Pending {
                    for id in 1..=37 {
                        app.committed(&db, id, status, None)?;
                    }
                }
                app.refresh(&db, true, false)?;
                app.view.focus = if session {
                    Panel::Recent(status)
                } else {
                    Panel::State(status)
                };
                send(&mut app, &mut db, Enter)?;
                let size = app.view.page.rows.len();
                assert!(size >= 3 && size * 3 < app.view.page.total);
                for i in 1..=size + 2 {
                    send(&mut app, &mut db, Down)?;
                    assert_eq!(
                        app.view.page.offset,
                        (i + 2).saturating_sub(size),
                        "{status:?} session={session}"
                    );
                }
                for _ in 0..size {
                    send(&mut app, &mut db, Up)?;
                }
                assert_eq!((app.view.page.offset, app.view.page.selected), (1, 2));
                send(&mut app, &mut db, PageDown)?;
                assert_eq!(
                    (app.view.page.offset, app.view.page.selected),
                    (1 + size, 2 + size)
                );
                let id = app.view.row().unwrap().id;
                send(&mut app, &mut db, PageUp)?;
                assert_eq!(app.view.page.offset, 1);
                type_text(&mut app, &mut db, &format!("/#{id}"))?;
                send(&mut app, &mut db, Enter)?;
                assert_eq!(app.view.row().unwrap().id, id);
                assert_eq!(app.view.page.offset, 1 + size);
                send(&mut app, &mut db, Home)?;
                send(&mut app, &mut db, Up)?;
                assert_eq!(app.view.page.offset, 37 - size);
                app.view.height = 10;
                app.refresh(&db, false, true)?;
                assert_eq!((app.view.page.offset, app.view.page.selected), (35, 36));
                send(&mut app, &mut db, Down)?;
                assert_eq!((app.view.page.offset, app.view.page.selected), (0, 0));
                send(&mut app, &mut db, Down)?;
                assert_eq!((app.view.page.offset, app.view.page.selected), (1, 1));
            }
        }
        Ok(())
    }

    #[test]
    fn pending_keeps_order_and_viewport_on_confirm() -> Result<()> {
        use KeyCode::*;
        let (mut app, mut db) = fixture()?;
        app.view.end = super::End::Finished;
        db.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(4) UNION ALL SELECT n+1 FROM ids WHERE n<50)
            INSERT INTO jobs(id,src_key,src_path) SELECT n,n,n FROM ids;",
        )?;
        app.refresh(&db, true, false)?;
        type_text(&mut app, &mut db, "1")?;
        let size = app.view.page.rows.len();
        for _ in 1..size {
            send(&mut app, &mut db, Down)?;
        }
        let id = app.view.row().unwrap().id;
        type_text(&mut app, &mut db, "v")?;
        send(&mut app, &mut db, Enter)?;
        send(&mut app, &mut db, Down)?;
        assert_eq!(app.view.page.offset, 2);
        send(&mut app, &mut db, Enter)?;
        assert!(!app.view.reordering && app.view.marked.is_empty());
        app.refresh(&db, true, false)?;
        assert_eq!(app.view.row().unwrap().id, id);
        assert_eq!(app.view.page.selected, size);
        send(&mut app, &mut db, KeyCode::End)?;
        assert_eq!(app.view.page.offset, app.view.page.total - size);
        app.view.height += 5;
        app.refresh(&db, false, true)?;
        assert_eq!(
            app.view.page.offset + app.view.page.rows.len(),
            app.view.page.total
        );
        assert_eq!(app.view.row().unwrap().id, 50);
        Ok(())
    }

    #[test]
    fn reorder_shortcuts_work_for_one_task_and_a_marked_block() -> Result<()> {
        use KeyCode::*;
        for batch in [false, true] {
            let (mut app, mut db) = fixture()?;
            app.view.end = super::End::Finished;
            db.execute_batch(
                "UPDATE jobs SET status='pending';
                 WITH RECURSIVE ids(n) AS (VALUES(4) UNION ALL SELECT n+1 FROM ids WHERE n<40)
                 INSERT INTO jobs(id,src_key,src_path) SELECT n,n,n FROM ids;",
            )?;
            app.refresh(&db, true, false)?;
            type_text(&mut app, &mut db, if batch { "1jvjjv" } else { "1jjj" })?;
            send(&mut app, &mut db, Enter)?;
            let size = app.view.page.rows.len();
            let first = usize::from(batch);
            for (key, modifiers, expected) in [
                (Char('d'), KeyModifiers::CONTROL, 3 + size),
                (Char('u'), KeyModifiers::CONTROL, 3),
                (PageDown, KeyModifiers::NONE, 3 + size),
                (Char('p'), KeyModifiers::CONTROL, 3),
                (Char('G'), KeyModifiers::SHIFT, 39),
                (PageUp, KeyModifiers::NONE, 39 - size),
                (Char('g'), KeyModifiers::NONE, 39 - size),
                (Char('g'), KeyModifiers::NONE, first),
                (KeyCode::End, KeyModifiers::NONE, 39),
                (Home, KeyModifiers::NONE, first),
            ] {
                let intent = app.view.key(KeyEvent::new(key, modifiers));
                app.apply(&mut db, intent)?;
                assert!(app.view.reordering && !app.discard);
                assert_eq!(app.view.page.selected, expected, "{key:?}");
                assert_eq!(app.view.row().unwrap().id, 4);
                if batch {
                    let prev = expected - app.view.page.offset - 1;
                    assert_eq!(app.view.page.rows[prev].id, 2);
                }
            }
            send(&mut app, &mut db, Enter)?;
            assert_eq!(db::next(&db)?.unwrap().id, if batch { 2 } else { 4 });
        }
        Ok(())
    }

    #[test]
    fn disjoint_marks_pack_in_queue_order_towards_the_move() -> Result<()> {
        use KeyCode::*;
        for (key, expected) in [('j', [1, 3, 5, 2, 4, 6]), ('k', [2, 4, 1, 3, 5, 6])] {
            let (mut app, mut db) = fixture()?;
            app.view.end = super::End::Finished;
            db.execute_batch(
                "UPDATE jobs SET status='pending';
                 INSERT INTO jobs(src_key,src_path) VALUES('d','d'),('e','e'),('f','f')",
            )?;
            app.refresh(&db, true, false)?;
            type_text(&mut app, &mut db, "1jjjvkkv")?;
            send(&mut app, &mut db, Enter)?;
            send(&mut app, &mut db, Char(key))?;
            assert_eq!(
                app.view.page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(app.view.row().unwrap().id, 2);
        }
        Ok(())
    }

    #[test]
    fn marked_pending_moves_across_pages_then_skips_as_one_batch() -> Result<()> {
        use KeyCode::*;
        let (mut app, mut db) = fixture()?;
        app.view.end = super::End::Finished;
        app.view.height = 10; // two rows per page plus heading
        db.execute_batch(
            "UPDATE jobs SET status='pending';
            INSERT INTO jobs(src_key,src_path) VALUES('d','d'),('e','e'),('f','f')",
        )?;
        app.refresh(&db, true, false)?;
        let order = |db: &Connection| -> Result<Vec<i64>> {
            Ok(db
                .prepare(&format!(
                    "SELECT id FROM jobs WHERE status='pending' ORDER BY {}",
                    db::PENDING_ORDER
                ))?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        type_text(&mut app, &mut db, "1jvjvjjv")?;
        assert_eq!(
            app.view.marked.iter().map(|r| r.id).collect::<Vec<_>>(),
            [2, 3, 5]
        );
        assert_eq!(app.view.page.offset, 4);
        send(&mut app, &mut db, Enter)?;
        type_text(&mut app, &mut db, "j")?;
        assert_eq!(order(&db)?, [1, 4, 6, 2, 3, 5]);
        assert_eq!(app.view.page.selected, 5);
        type_text(&mut app, &mut db, "k")?;
        assert_eq!(order(&db)?, [1, 4, 2, 3, 5, 6]);
        send(&mut app, &mut db, Esc)?;
        assert!(!app.view.reordering);
        assert_eq!(app.view.marked.len(), 3);
        type_text(&mut app, &mut db, "s")?;
        assert!(app.view.confirm.as_ref().unwrap().title.contains("3 项"));
        send(&mut app, &mut db, Enter)?;
        assert_eq!(order(&db)?.len(), 6);
        type_text(&mut app, &mut db, "sl")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(order(&db)?, [1, 4, 6]);
        assert_eq!(app.view.recent[&Skipped].total, 3);
        assert!(app.view.marked.is_empty());
        Ok(())
    }

    #[test]
    fn marked_results_requeue_in_session_and_global_lists() -> Result<()> {
        use KeyCode::*;
        for status in [Done, Failed, Skipped] {
            for session in [false, true] {
                let (mut app, mut db) = fixture()?;
                app.view.end = super::End::Finished;
                db.execute("UPDATE jobs SET status=?,attempts=3,finished_at=12,out_path='saved' WHERE id<3", [status.key()])?;
                for id in [1, 2] {
                    app.committed(&db, id, status, None)?;
                }
                app.refresh(&db, true, false)?;
                app.view.focus = if session {
                    Panel::Recent(status)
                } else {
                    Panel::State(status)
                };
                send(&mut app, &mut db, Enter)?;
                type_text(&mut app, &mut db, "vjvul")?;
                send(&mut app, &mut db, Enter)?;
                assert_eq!(app.view.summary.pending, 3);
                assert_eq!(app.view.recent[&status].total, 0);
                assert_eq!(app.view.page.total, 0);
                for id in [1, 2] {
                    let row = Row::load(&db, id)?;
                    assert_eq!(row.attempts, 0);
                    assert_eq!(row.out.as_deref(), Some("saved"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn stale_offscreen_mark_cancels_entire_confirmation() -> Result<()> {
        let (mut app, mut db) = fixture()?;
        app.view.end = End::Finished;
        app.view.height = 9;
        app.view.width = 35;
        type_text(&mut app, &mut db, "4vjvul")?;
        assert_eq!(app.view.page.offset, 1);
        db.execute("UPDATE jobs SET attempts=attempts+1 WHERE id=1", [])?;
        assert!(db::change(&mut db, &app.view.marked, Failed, false, 60.).is_err());
        app.refresh(&db, true, false)?;
        assert!(app.view.confirm.is_none() && app.view.marked.is_empty());
        assert_eq!(app.view.summary.failed, 2);
        Ok(())
    }

    #[test]
    fn search_in_recent_results_uses_session_order_and_membership() -> Result<()> {
        use KeyCode::*;
        for status in [Failed, Skipped] {
            let (mut app, mut db) = fixture()?;
            db.execute("UPDATE jobs SET status=?,finished_at=id", [status.key()])?;
            for id in [2, 3] {
                app.committed(&db, id, status, None)?;
            }
            app.refresh(&db, true, false)?;
            app.view.focus = Panel::Recent(status);
            type_text(&mut app, &mut db, "z/#1")?;
            send(&mut app, &mut db, Enter)?;
            assert!(app.view.feedback.as_ref().unwrap().contains("未找到"));
            assert_eq!(app.view.row().unwrap().id, 3);
            type_text(&mut app, &mut db, "/#2")?;
            send(&mut app, &mut db, Enter)?;
            assert_eq!(app.view.row().unwrap().id, 2);
        }
        Ok(())
    }

    #[test]
    fn search_follows_visible_order_and_scope() -> Result<()> {
        use KeyCode::*;
        let (mut app, mut db) = fixture()?;
        db.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(4) UNION ALL SELECT n+1 FROM ids WHERE n<50)
             INSERT INTO jobs(id,src_key,src_path) SELECT n,n,'影片-'||n FROM ids;
             UPDATE jobs SET out_path='Query_文件.mp4' WHERE id IN (5,39);
             UPDATE jobs SET status='done',finished_at=id WHERE id IN (4,7,8,49);",
        )?;
        for id in [7, 4, 8] {
            app.committed(&db, id, Done, None)?;
        }
        app.view.remaining = Some(5);
        app.refresh(&db, true, false)?;
        type_text(&mut app, &mut db, "1\\query_文件")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.row().unwrap().id, 39);
        assert!(app.view.page.offset > 0);
        for (key, id) in [
            ("n", 5),
            ("N", 39),
            ("gg", 3),
            ("G", 50),
            ("j", 3),
            ("k", 50),
        ] {
            type_text(&mut app, &mut db, key)?;
            assert_eq!(app.view.row().unwrap().id, id);
        }
        type_text(&mut app, &mut db, "/影片-39")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.row().unwrap().id, 39);
        send(&mut app, &mut db, Esc)?;
        app.view.focus = Panel::Recent(Pending);
        send(&mut app, &mut db, Enter)?;
        type_text(&mut app, &mut db, "/#39")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.page.total, 5);
        assert_eq!(app.view.page.selected, 0);
        assert!(app.view.feedback.as_ref().unwrap().contains("未找到"));
        send(&mut app, &mut db, Esc)?;
        app.view.focus = Panel::Recent(Done);
        send(&mut app, &mut db, Enter)?;
        type_text(&mut app, &mut db, "/影片")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.row().unwrap().id, 4);
        type_text(&mut app, &mut db, "n")?;
        assert_eq!(app.view.row().unwrap().id, 7);
        type_text(&mut app, &mut db, "3\\影片")?;
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.row().unwrap().id, 4);
        type_text(&mut app, &mut db, "e")?;
        assert!(app.view.editor.is_none());
        send(&mut app, &mut db, Enter)?;
        assert_eq!(app.view.screen, Screen::Item);
        assert!(!app.view.reordering);
        Ok(())
    }

    #[test]
    fn pending_edits_follow_id_and_cancel_on_replacement() -> Result<()> {
        use KeyCode::*;
        let save = |app: &mut Dashboard, db: &mut Connection| -> Result<()> {
            send(app, db, Enter)?;
            let start = Instant::now();
            while app.view.editor.as_ref().is_some_and(|e| e.check.is_some()) {
                app.finish_output(db)?;
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        };
        let (mut app, mut db) = fixture()?;
        app.view.end = super::End::Finished;
        db.execute("UPDATE jobs SET status='pending'", [])?;
        app.refresh(&db, true, false)?;
        type_text(&mut app, &mut db, "1")?;
        send(&mut app, &mut db, Enter)?;
        type_text(&mut app, &mut db, "k")?;
        assert_eq!(app.view.page.selected, 2);
        assert_eq!(app.view.row().unwrap().id, 1);
        assert_eq!(db::next(&db)?.unwrap().id, 2);
        type_text(&mut app, &mut db, "j")?;
        send(&mut app, &mut db, Esc)?;
        assert_eq!(db::next(&db)?.unwrap().id, 1);
        assert!(!app.view.reordering && !app.discard);
        type_text(&mut app, &mut db, "e")?;
        app.view
            .key(KeyEvent::new(Char('u'), KeyModifiers::CONTROL));
        type_text(&mut app, &mut db, "q?s")?;
        assert!(save(&mut app, &mut db).is_err());
        assert_eq!(app.view.editor.as_ref().unwrap().text, "q?s");
        app.view
            .key(KeyEvent::new(Char('u'), KeyModifiers::CONTROL));
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("输出 q 01.mp4");
        type_text(&mut app, &mut db, dest.to_str().unwrap())?;
        save(&mut app, &mut db)?;
        assert!(!app.discard && app.view.editor.is_none());
        type_text(&mut app, &mut db, "ex")?;
        send(&mut app, &mut db, Enter)?;
        send(&mut app, &mut db, Esc)?;
        app.finish_output(&mut db)?;
        assert_eq!(db::next(&db)?.unwrap().out, Some(dest));
        type_text(&mut app, &mut db, "e")?;
        send(&mut app, &mut db, Enter)?;
        db.execute("UPDATE jobs SET status='running' WHERE id=1", [])?;
        app.refresh(&db, true, false)?;
        app.finish_output(&mut db)?;
        assert!(app.discard && app.view.editor.is_none());
        assert_eq!(app.view.row().unwrap().id, 2);
        assert!(app.view.row().unwrap().out.is_none());
        app.view.readonly = true;
        type_text(&mut app, &mut db, "e")?;
        send(&mut app, &mut db, Enter)?;
        assert!(!app.view.editing_queue());
        Ok(())
    }

    #[test]
    fn double_y_replaces_the_queued_argument_before_clipboard_io() -> Result<()> {
        let (mut app, mut db) = fixture()?;
        app.view.screen = Screen::Detail(Panel::Command);
        app.view.current = Some(Current {
            args: vec!["jasna".into(), "--test".into()],
            command: "jasna --test".into(),
            ..Default::default()
        });
        let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        let first = app.view.key(y);
        app.apply(&mut db, first)?;
        app.background();
        assert!(app.pending.is_none());
        assert_eq!(app.copy, Some(("jasna".into(), "参数")));
        let second = app.view.key(y);
        app.apply(&mut db, second)?;
        assert!(app.view.yank_until.is_none());
        assert_eq!(app.copy, Some(("jasna --test".into(), "完整命令")));
        Ok(())
    }

    #[test]
    fn selection_and_stale_event_batch() -> Result<()> {
        let (mut app, mut db) = fixture()?;
        app.view.status = Failed;
        app.view.screen = Screen::List;
        app.load(&db, 0, None, false)?;
        let previous = app.view.row().unwrap().clone();
        db.execute("UPDATE jobs SET attempts=attempts+1 WHERE id=1", [])?;
        assert!(db::change(&mut db, &[previous], Failed, false, 60.).is_err());
        db.execute("UPDATE jobs SET status='pending' WHERE id=1", [])?;
        app.refresh(&db, true, false)?;
        assert_eq!(app.view.row().unwrap().id, 2);
        assert!(app.discard, "old row's keys must not reach its neighbour");
        Ok(())
    }
    #[test]
    fn moving_inside_cached_page_needs_no_sql() -> Result<()> {
        let (mut app, mut db) = fixture()?;
        app.view.status = Failed;
        app.view.screen = Screen::List;
        app.load(&db, 0, None, false)?;
        // The cached rows are the only possible source until the next refresh.
        db.execute("DROP TABLE jobs", [])?;
        app.apply(&mut db, Intent::Select(1))?;
        assert_eq!(app.view.row().unwrap().id, 2);
        assert_eq!(app.view.selection[&(Failed, false)], (1, 2));
        Ok(())
    }
    #[test]
    fn stop_hides_session_preview_only() -> Result<()> {
        for stop in ["graceful", "now"] {
            let (mut app, db) = fixture()?;
            app.view.status = Pending;
            app.view.session = true;
            app.view.screen = Screen::List;
            app.load(&db, 0, None, false)?;
            assert_eq!(app.view.page.total, 1);
            app.view.stopping = stop.into();
            app.version = None;
            app.refresh(&db, false, false)?;
            assert_eq!(app.view.page.total, 0);
            assert!(app.view.recent[&Pending].rows.is_empty());
            assert_eq!(app.view.summary.pending, 1);
        }
        Ok(())
    }
}
