use super::*;
use edit::{Editor, Mode};
use Panel::{Command, File, Input, Live, Output, Progress, Queue, Recent, State};
use Screen::*;
use Status::*;

#[derive(Debug, PartialEq)]
pub(super) enum Intent {
    None,
    Refresh,
    Quit,
    Interrupt,
    Submit(Action),
    Copy(String, &'static str),
    Locate(String),
    Load(usize, Option<i64>),
    Select(usize),
    Move(usize),
    Shift(isize),
    CheckOutput,
    SetOutput(db::OutputPath),
    Search(bool),
    Read,
}

// Single steps wrap. Page jumps and absolute targets stop at the edges.
pub(super) fn step(pos: usize, delta: isize, len: usize) -> usize {
    let last = len.saturating_sub(1);
    match delta {
        -1 if pos == 0 => last,
        1 if pos >= last => 0,
        _ => pos.saturating_add_signed(delta).min(last),
    }
}

impl View {
    pub(super) fn contains(&self, screen: Screen) -> bool {
        self.screen == screen || self.stack.iter().any(|e| e.screen == screen)
    }
    pub(super) fn dialog_fits(&self) -> bool {
        self.width >= 26 && self.height >= 8
    }
    pub(super) fn panels(&self) -> Vec<Panel> {
        let mut panels = vec![Queue];
        panels.extend(Status::ALL.map(State));
        if self.end == End::Running {
            panels.extend([File, Progress]);
            #[cfg(test)]
            panels.extend(self.extra);
            panels.extend([Input, Output, Command, Live]);
        }
        panels.extend([Pending, Done, Failed, Skipped].map(Recent));
        panels
    }
    pub(super) fn scope(&self) -> &'static str {
        match self.screen {
            Overview => match self.focus {
                State(_) => "全库",
                Recent(_) => "本次",
                _ => "",
            },
            List | Item | Disk => {
                if self.session {
                    "本次"
                } else {
                    "全库"
                }
            }
            _ => "",
        }
    }
    pub(super) fn can_continue(&self) -> bool {
        !self.readonly
            && matches!(self.end, End::Finished | End::Empty)
            && self.summary.pending > 0
            && self.remaining != Some(0)
    }
    pub(super) fn row(&self) -> Option<&Row> {
        self.page.row()
    }
    fn is_current(&self) -> bool {
        self.current.as_ref().is_some_and(|cur| {
            self.end == End::Running
                && self
                    .row()
                    .is_some_and(|r| r.id == cur.row.id && r.start == cur.row.start)
        })
    }
    pub(super) fn command_mode(&self) -> bool {
        match self.screen {
            Detail(Command) => true,
            Detail(File) => self.field == Field::Command,
            Item => self.status == Running && self.field == Field::Command && self.is_current(),
            _ => false,
        }
    }
    pub(super) fn path(&self) -> Option<(&str, &'static str)> {
        let (r, output) = match self.screen {
            List | Item => {
                let r = self.row()?;
                match self.status {
                    Pending if self.session => {
                        return Some((r.preview.as_deref()?, "预计输出路径"))
                    }
                    Running if self.field == Field::Command => return None,
                    Running => (r, self.field == Field::Output),
                    _ => (r, self.status == Done),
                }
            }
            Overview | Detail(_) => {
                let p = if let Detail(p) = self.screen {
                    p
                } else {
                    self.focus
                };
                let r = &self.current.as_ref()?.row;
                match p {
                    Input => (r, false),
                    Output => (r, true),
                    File if self.screen != Overview && self.field != Field::Command => {
                        (r, self.field == Field::Output)
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        if output {
            Some((r.out.as_deref()?, "输出路径"))
        } else {
            Some((&r.src, "输入路径"))
        }
    }

    // Help, footer and keyboard dispatch use the same set of enabled keys.
    pub(super) fn hints(&self) -> Vec<Hint> {
        let mut hints = Vec::new();
        let mut add = |key, label| {
            hints.push(Hint {
                key,
                label,
                right: false,
            })
        };
        if self.confirm.is_some() {
            if !self.dialog_fits() {
                add("Esc", "取消");
                return hints;
            }
            add("h/l", "选择");
            add("Enter", "确认选择");
            add("Esc", "取消");
            return hints;
        }
        if self.reordering {
            add("j/k", "移动任务");
            add("Enter", "确认调序");
            add("Esc", "退出调序");
            add("Ctrl+D/U", "翻页");
            add("gg/G", "首尾");
            return hints;
        }
        let searchable =
            self.screen == List && matches!(self.status, Pending | Done) && self.row().is_some();
        let available = self.current.is_some();
        let path = self.path();
        let writable = !self.readonly && self.stopping.is_empty() && self.dialog_fits();
        let command = self.command_mode();
        let batch = self.screen == List && !self.marked.is_empty();
        let mut paths = false;
        match self.screen {
            Overview => {
                add("j/k", "移动");
                match self.focus {
                    Queue => {
                        add("Enter", "队列详情");
                        add("r", "刷新")
                    }
                    State(_) => {
                        add("h/l", "切换状态");
                        add("Enter", "查看列表");
                        add("1-5", "直达")
                    }
                    File if available => add("d", "路径与命令"),
                    Input | Output if available => paths = true,
                    Command if available => add("Enter", "浏览参数"),
                    Live if available => add("Enter", "查看日志"),
                    Recent(_) => add("Enter", "展开列表"),
                    #[cfg(test)]
                    Panel::ReadOnly(..) => add("Enter", "查看详情"),
                    _ => {}
                }
            }
            List | Item => {
                if self.row().is_some() {
                    if self.screen == List {
                        add("j/k", "移动光标");
                        if self.status != Running {
                            add("v", "勾选/取消");
                        }
                        if self.status == Pending && writable {
                            add("Enter", if batch { "批量调序" } else { "调序" });
                            if !batch {
                                add("e", "修改输出路径");
                            }
                            add("i", "详情");
                        } else {
                            add(
                                "Enter",
                                if self.status == Failed {
                                    "失败原因"
                                } else {
                                    "详情"
                                },
                            );
                        }
                        if searchable {
                            add("/\\", "正反搜索");
                            if self.last_search.is_some() {
                                add("n/N", "重复搜索");
                            }
                            add("gg", "顶部");
                            add("G", "底部");
                        }
                    } else if !command {
                        add("j/k", "滚动")
                    }
                    if self.status == Running {
                        add("Tab", "切换字段")
                    }
                    if self.status == Failed {
                        add("L", "查看日志")
                    }
                    paths = true;
                }
            }
            Detail(File | Command) if command => {
                if self.screen == Detail(File) {
                    add("Tab", "切换字段")
                }
            }
            Detail(p) => {
                if p == File {
                    add("Tab", "切换字段")
                }
                add("j/k", "滚动");
                if matches!(p, Queue | Live) {
                    add("gg", "顶部");
                    if p == Queue {
                        add("G", "底部")
                    } else if !self.following {
                        add("G", "恢复跟随")
                    }
                }
                paths = true;
            }
            Help => add("j/k", "滚动"),
            Disk => {
                add("j/k", "滚动");
                add("gg", "顶部");
                add("G", "底部")
            }
        }
        if self.screen == Detail(Live) {
            add("h/l", "横向滚动")
        }
        if command && available {
            add("h/l", "选择参数");
            add("y", "复制参数");
            add("yy", "复制命令");
            add("j/k", "换行");
        }
        match self.screen {
            Overview if available || matches!(self.focus, Queue | State(_) | Recent(_)) => {
                add("z", "展开详情")
            }
            List if self.row().is_some() => add("z", "展开详情"),
            Item | Detail(_) | Disk => add("z", "收起详情"),
            _ => {}
        }
        if paths && path.is_some() {
            add("y", "复制路径");
            add(
                "o",
                if self.exists {
                    "定位文件"
                } else {
                    "打开目录"
                },
            );
        }
        if writable
            && (self.screen == List || self.screen == Item && self.marked.is_empty())
            && self.row().is_some()
        {
            match self.status {
                Pending => add("s", if batch { "批量跳过" } else { "跳过" }),
                Done | Failed | Skipped => add(
                    "u",
                    if batch {
                        "批量入队"
                    } else {
                        "重新入队"
                    },
                ),
                _ => {}
            }
        }
        if self.screen != Overview {
            add("Esc", if batch { "清空选择" } else { "返回" })
        }
        let mut right = |key, label| {
            hints.push(Hint {
                key,
                label,
                right: true,
            })
        };
        if self.screen != Help {
            right("?", "帮助")
        }
        if !self.stopping.is_empty() {
            if self.stopping == "now" {
                right("", "等待保存断点");
                if self.screen == Overview {
                    right("Ctrl+C", "强制退出")
                }
            } else {
                right("", "当前任务完成后退出");
                if self.screen == Overview {
                    right("Ctrl+C", "立即中断")
                }
            }
        } else {
            if self.readonly {
                right("", "只读模式")
            }
            if self.end == End::Running {
                if self.screen == Overview {
                    right("Ctrl+C", "中断")
                }
            } else {
                if self.can_continue() && self.screen != Help && self.dialog_fits() {
                    right("c", "继续处理")
                }
                right("q", "退出")
            }
        }
        hints
    }

    pub(super) fn push(&mut self, screen: Screen) {
        self.stack.push(ReturnPoint {
            screen: self.screen,
            scroll: self.scroll,
            field: self.field,
        });
        self.screen = screen;
        if screen == Detail(Live) {
            self.horizontal = 0
        }
        self.scroll = if let Detail(p) = screen {
            self.offsets.get(&p).copied().unwrap_or_default()
        } else {
            0
        };
        self.max_scroll = 0;
    }
    pub(super) fn back(&mut self) {
        if self.screen == List {
            self.marked.clear();
        }
        if let Detail(p) = self.screen {
            self.offsets.insert(p, self.scroll);
        }
        let saved = self.stack.pop().unwrap_or_default();
        self.screen = saved.screen;
        self.scroll = saved.scroll;
        self.field = saved.field;
        self.max_scroll = 0;
    }
    fn open_list(&mut self, status: Status, session: bool) -> Intent {
        self.marked.clear();
        if self.contains(List) {
            while self.screen != List {
                self.back()
            }
        } else {
            self.push(List)
        }
        if self.status != status || self.session != session {
            self.page = Page::default();
        }
        self.status = status;
        self.session = session;
        self.field = Field::Input;
        let (index, id) = self
            .selection
            .get(&(status, session))
            .map_or((0, None), |&(i, id)| (i, Some(id)));
        Intent::Load(index, id)
    }
    fn move_focus(&mut self, delta: isize, tab: bool) {
        let mut panels = self.panels();
        if !tab {
            panels.retain(|p| !matches!(p,State(s) if *s!=Status::ALL[self.state_col]))
        }
        let len = panels.len();
        let pos = panels
            .iter()
            .position(|p| *p == self.focus)
            .unwrap_or_default();
        let next = step(pos, delta, len);
        self.focus = panels[next];
        if let State(_) = self.focus {
            if tab {
                self.state_col = next - 1
            }
            self.focus = State(Status::ALL[self.state_col]);
        }
    }

    fn navigate(&mut self, delta: isize, wrap: bool) -> Intent {
        let tail = delta == isize::MAX;
        match self.screen {
            Overview => self.move_focus(delta, false),
            List => {
                let total = self.page.total;
                if total == 0 {
                    return Intent::None;
                }
                let target = if wrap {
                    step(self.page.selected, delta, total)
                } else {
                    self.page
                        .selected
                        .saturating_add_signed(delta)
                        .min(total - 1)
                };
                return if !self.reordering {
                    Intent::Select(target)
                } else if total < 2 || self.readonly || !self.stopping.is_empty() {
                    Intent::None
                } else if self.marked.is_empty() {
                    Intent::Move(target)
                } else {
                    Intent::Shift(delta)
                };
            }
            Detail(Live) => {
                let max = self.live.total.saturating_sub(self.live.rows.len());
                let pos = self.live_anchor.unwrap_or(self.live.first);
                if tail || (delta == -1 && pos <= self.live_oldest && max > self.live_oldest) {
                    self.live_anchor = None;
                    self.following = true;
                    self.added = 0
                } else if delta < 0 || !self.following || (delta == 1 && max > self.live_oldest) {
                    self.live_anchor = Some(step(pos, delta, max + 1).max(self.live_oldest));
                    self.following = false
                }
            }
            Disk if self.disk_error.is_none() => {
                self.disk_anchor = (!tail).then(|| {
                    step(
                        self.disk_anchor.unwrap_or(self.disk.first),
                        delta,
                        self.disk.total.saturating_sub(self.disk.rows.len()) + 1,
                    )
                })
            }
            _ if self.command_mode() => self.move_command(delta),
            _ => self.scroll = step(self.scroll, delta, self.max_scroll + 1),
        }
        Intent::None
    }
    fn prompt(&mut self, action: Action) {
        let (title, body) = match action {
            Action::Change(id, status) => {
                let Some(row) = self.row() else { return };
                let reason = row.error.as_deref().unwrap_or("未记录");
                let (name, note) = match status {
                    Pending => ("跳过", "所选任务将移到跳过列表。"),
                    Done => (
                        "重新入队",
                        "重置处理次数。已有输出不会覆盖，处理时将自动跳过。",
                    ),
                    Skipped => (
                        "重新入队",
                        "重置处理次数，保留输出路径和断点。源文件缺失会再次跳过。",
                    ),
                    _ => (
                        "重新入队",
                        "重置处理次数并清除错误，保留输出路径、断点与日志。",
                    ),
                };
                if !self.marked.is_empty() {
                    let ids = self
                        .marked
                        .iter()
                        .take(6)
                        .map(|r| format!("#{}", r.id))
                        .collect::<Vec<_>>()
                        .join("  ");
                    let more = if self.marked.len() > 6 { " …" } else { "" };
                    (
                        format!("{name} {} 项", self.marked.len()),
                        format!("{} · {ids}{more}\n{note}", status.label()),
                    )
                } else {
                    (
                        format!("{name} #{id} · {}", clean(&number(&row.src))),
                        format!(
                            "{}\n{} · {}\n{note}",
                            clean(&row.src),
                            status.label(),
                            clean(reason)
                        ),
                    )
                }
            }
            Action::Continue => {
                let cap = self
                    .remaining
                    .map(|n| format!("，本次最多再处理 {n} 次"))
                    .unwrap_or_default();
                (
                    "继续处理".into(),
                    format!(
                        "待处理 {} 项{cap}。沿用本次参数，不重复扫描。",
                        self.summary.pending
                    ),
                )
            }
        };
        self.confirm = Some(Confirm {
            title,
            body,
            yes: false,
            action,
        })
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Intent {
        use KeyCode::*;
        let mut code = key.code;
        let gg = std::mem::take(&mut self.prefix);
        if self.editor.is_some() {
            return self.edit_key(key);
        }
        if key.modifiers == KeyModifiers::CONTROL
            && key.kind != KeyEventKind::Release
            && self.confirm.is_none()
        {
            match code {
                Char('c' | 'C') if self.screen == Overview && key.kind == KeyEventKind::Press => {
                    return Intent::Interrupt
                }
                Char('d' | 'D') if self.screen == List => code = PageDown,
                Char('u' | 'U' | 'p' | 'P') if self.screen == List => code = PageUp,
                _ => return Intent::None,
            }
        } else if key.kind == KeyEventKind::Release
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Intent::None;
        }
        let yy = self.yank_until.take().is_some_and(|t| Instant::now() < t);
        if self.confirm.is_some() {
            if key.kind != KeyEventKind::Press {
                return Intent::None;
            }
            if !self.dialog_fits() && !matches!(code, Esc | Char('q' | 'Q')) {
                return Intent::None;
            }
            let dialog = self.confirm.as_mut().unwrap();
            match code {
                Esc | Char('q' | 'Q') => self.confirm = None,
                Left | Right | Char('h' | 'l') => dialog.yes = !dialog.yes,
                Enter => {
                    let c = self.confirm.take().unwrap();
                    if c.yes {
                        return Intent::Submit(c.action);
                    }
                }
                _ => {}
            }
            return Intent::None;
        }
        let hints = self.hints();
        let has = |k: &str| hints.iter().any(|h| h.key == k);
        let page = match self.screen {
            Overview => 3,
            Disk | Detail(Live) => render::log_size(self.width, self.height),
            List => render::page_size(self.width, self.height),
            _ => self.height.saturating_sub(5).max(1),
        } as isize;
        match code {
            Char('j') | Down if has("j/k") => return self.navigate(1, true),
            Char('k') | Up if has("j/k") => return self.navigate(-1, true),
            PageDown => return self.navigate(page, false),
            PageUp => return self.navigate(-page, false),
            Char('g') if !gg => self.prefix = true,
            Home | Char('g') => return self.navigate(isize::MIN + 1, false),
            KeyCode::End | Char('G') => return self.navigate(isize::MAX, false),
            _ if self.reordering => {
                if matches!(code, Esc | Enter) {
                    self.reordering = false;
                    if code == Enter {
                        self.marked.clear();
                    }
                }
            }
            Left | Right | Char('h' | 'l') if has("h/l") => {
                let delta = if matches!(code, Left | Char('h')) {
                    -1
                } else {
                    1
                };
                if self.screen == Detail(Live) {
                    let stride = self.width.saturating_sub(8).max(1);
                    let max = self
                        .live
                        .rows
                        .iter()
                        .map(|l| l.width())
                        .max()
                        .unwrap_or_default()
                        .saturating_sub(self.width.saturating_sub(4));
                    self.horizontal = match (delta, self.horizontal) {
                        (-1, 0) => max,
                        (1, pos) if pos >= max => 0,
                        _ => self
                            .horizontal
                            .saturating_add_signed(delta * stride as isize)
                            .min(max),
                    }
                } else if self.screen == Overview {
                    self.state_col = step(self.state_col, delta, Status::ALL.len());
                    self.focus = State(Status::ALL[self.state_col])
                } else if self.command_mode() {
                    if let Some(c) = &self.current {
                        self.arg = step(self.arg, delta, c.args.len());
                        self.scroll = 0;
                    }
                } else {
                    return self.navigate(delta, true);
                }
            }
            _ if key.kind != KeyEventKind::Press => {}
            Char('q' | 'Q') if has("q") => return Intent::Quit,
            Char('c') if has("c") => self.prompt(Action::Continue),
            Char('r' | 'R') => return Intent::Refresh,
            Esc if self.screen == List && !self.marked.is_empty() => self.marked.clear(),
            Esc => self.back(),
            F(1) | Char('?') if self.screen == Help => self.back(),
            _ if self.screen == Help => {}
            Char('v') if has("v") => {
                let row = self.row().unwrap();
                if let Some(i) = self.marked.iter().position(|r| r.id == row.id) {
                    self.marked.remove(i);
                } else {
                    self.marked.push(row.clone());
                }
                self.feedback = None;
            }
            Char('/' | '\\') if has("/\\") => {
                self.feedback = None;
                self.editor = Some(Editor::new(
                    Mode::Search {
                        backwards: code == Char('\\'),
                    },
                    String::new(),
                ));
            }
            Char('n' | 'N') if has("n/N") => {
                let (_, backwards) = self.last_search.as_ref().unwrap();
                return Intent::Search(*backwards ^ (code == Char('N')));
            }
            Char('e') if has("e") => {
                let row = self.row().unwrap();
                let path = row
                    .preview
                    .as_ref()
                    .or(row.out.as_ref())
                    .cloned()
                    .unwrap_or_default();
                self.feedback = None;
                self.editor = Some(Editor::new(Mode::Output, path));
            }
            Char('i') if has("i") => self.push(Item),
            Char('z') if has("z") && self.screen != Overview => {
                if self.screen == List {
                    self.push(Item)
                } else {
                    self.back()
                }
            }
            F(1) | Char('?') => self.push(Help),
            Char(d @ '1'..='5') => {
                return self.open_list(Status::ALL[d as usize - '1' as usize], false)
            }
            Char('d' | 'D') if self.current.is_some() && self.end == super::End::Running => {
                if self.screen == Detail(File) {
                    self.back()
                } else {
                    self.push(Detail(File));
                    self.field = Field::Input;
                }
            }
            Tab | BackTab => {
                let reverse = code == BackTab || key.modifiers.contains(KeyModifiers::SHIFT);
                if self.screen == Overview {
                    self.move_focus(if reverse { -1 } else { 1 }, true)
                } else if has("Tab") {
                    if self.screen == List {
                        self.push(Item)
                    }
                    let fields = [Field::Input, Field::Output, Field::Command];
                    let n = if self.screen == Item && !self.is_current() {
                        2
                    } else {
                        3
                    };
                    let current = fields.iter().position(|f| *f == self.field).unwrap();
                    self.field = fields[(current + if reverse { n - 1 } else { 1 }) % n];
                    self.scroll = 0;
                }
            }
            Enter | Char('z') if has(if code == Enter { "Enter" } else { "z" }) => {
                match self.screen {
                    Overview => match self.focus {
                        State(s) => return self.open_list(s, false),
                        Recent(s) => return self.open_list(s, true),
                        p => {
                            self.field = if p == Output {
                                Field::Output
                            } else {
                                Field::Input
                            };
                            self.push(Detail(match p {
                                Progress | Input | Output => File,
                                _ => p,
                            }));
                        }
                    },
                    List if self.status == Pending && has("s") => {
                        self.feedback = None;
                        self.reordering = true;
                        if let Some(first) = self.marked.first() {
                            if !self
                                .marked
                                .iter()
                                .any(|r| Some(r.id) == self.row().map(|r| r.id))
                            {
                                return Intent::Load(self.page.selected, Some(first.id));
                            }
                        }
                    }
                    List => self.push(Item),
                    _ => {}
                }
            }
            Char('s' | 'u')
                if (code == Char('s') && has("s")) || (code == Char('u') && has("u")) =>
            {
                self.prompt(Action::Change(self.row().unwrap().id, self.status))
            }
            Char('L') if has("L") => {
                self.push(Disk);
                self.disk_anchor = Some(0);
                self.disk = Lines::default();
                self.disk_error = None;
                return Intent::Read;
            }
            Char('y') if has("y") => {
                if let Some((path, label)) = self.path() {
                    return Intent::Copy(path.into(), label);
                }
                if let Some(c) = &self.current {
                    if yy {
                        return Intent::Copy(c.command.clone(), "完整命令");
                    }
                    if let Some(arg) = c.args.get(self.arg) {
                        self.yank_until = Some(Instant::now() + Duration::from_millis(350));
                        return Intent::Copy(arg.clone(), "参数");
                    }
                }
            }
            Char('o') if has("o") => return Intent::Locate(self.path().unwrap().0.into()),
            _ => {}
        }
        Intent::None
    }
}
