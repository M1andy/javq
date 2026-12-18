use super::*;
use Panel::{Command, File, Input, Live, Output, Progress, Queue, Recent, State};
use Screen::*;
use Status::*;

#[derive(Debug, PartialEq)]
pub(super) enum Intent {
    None,
    Refresh,
    Quit,
    Submit(Action),
    Copy(String, &'static str),
    Locate(String),
    Load(usize, Option<i64>),
    Select(usize),
    Read,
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
            Detail(Command) | Argument => true,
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
        let available = self.current.is_some();
        let path = self.path();
        let writable = !self.readonly && self.stopping.is_empty() && self.dialog_fits();
        let command = self.command_mode();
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
                    File if available => {
                        add("Enter", "文件详情");
                        add("d", "路径与命令")
                    }
                    Progress if available => add("Enter", "阶段详情"),
                    Input | Output if available => {
                        add("Enter", "展开路径");
                        paths = true
                    }
                    Command if available => {
                        add("Enter", "浏览参数");
                        add("Y", "复制命令")
                    }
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
                        add("j/k", "选择");
                        add(
                            "Enter",
                            if self.status == Failed {
                                "失败原因"
                            } else {
                                "详情"
                            },
                        );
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
            Argument | Help => add("j/k", "滚动"),
            Disk => {
                add("j/k", "滚动");
                add("gg", "顶部");
                add("G", "底部")
            }
        }
        if self.screen == Detail(Live) || (self.screen == Disk && self.disk_error.is_none()) {
            add("h/l", "横向滚动")
        }
        if command && available {
            if self.screen != Argument {
                add("h/l", "选择参数")
            }
            add("y", "复制参数");
            add("Y", "复制命令");
            if self.screen != Argument {
                add("Enter", "展开")
            }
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
        if writable && matches!(self.screen, List | Item) && self.row().is_some() {
            match self.status {
                Pending => add("s", "跳过"),
                Failed | Skipped => add("u", "重新入队"),
                _ => {}
            }
        }
        if self.screen != Overview {
            add("Esc", "返回")
        }
        let mut right = |key, label| {
            hints.push(Hint {
                key,
                label,
                right: true,
            })
        };
        if !self.stopping.is_empty() {
            if self.stopping == "now" {
                right("", "等待保存断点");
                right("Ctrl+C", "强制退出")
            } else {
                right("", "当前任务完成后退出");
                right("Ctrl+C", "立即中断")
            }
        } else {
            if self.readonly {
                right("", "只读模式")
            }
            if self.screen != Help {
                right("?", "帮助")
            }
            if self.end == End::Running {
                right("q", "做完后停");
                right("Ctrl+C", "中断")
            } else {
                if self.can_continue() && self.screen != Help && self.dialog_fits() {
                    right("c", "继续处理")
                }
                right("q", "退出")
            }
        }
        hints
    }

    pub(super) fn help(&mut self) -> String {
        let parent = self.stack.last().map(|e| e.screen).unwrap_or_default();
        let old = std::mem::replace(&mut self.screen, parent);
        let mut s = String::new();
        for h in self.hints() {
            if !h.key.is_empty() {
                s += &format!("{}    {}\n", h.key, h.label);
            }
        }
        s+="方向键同 h/j/k/l，PageUp / PageDown 翻页\ngg / Home 首部，G / End 末尾\n1–5 全库列表，r/R 刷新";
        if self.screen == Overview {
            s += "\nTab / Shift+Tab 遍历栏目"
        }
        if self.end == End::Running && self.current.is_some() {
            s += "\nd/D 路径与命令"
        }
        if self.stopping.is_empty() {
            s += "\nq/Q 做完后停或退出完成页"
        }
        self.screen = old;
        s
    }
    pub(super) fn push(&mut self, screen: Screen) {
        self.stack.push(ReturnPoint {
            screen: self.screen,
            scroll: self.scroll,
            field: self.field,
        });
        self.screen = screen;
        if matches!(screen, Disk | Detail(Live)) {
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
        if self.contains(List) {
            while self.screen != List {
                self.back()
            }
        } else {
            self.push(List)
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
        let next = if tab {
            (pos as isize + delta).rem_euclid(len as isize) as usize
        } else {
            pos.saturating_add_signed(delta).min(len - 1)
        };
        self.focus = panels[next];
        if let State(_) = self.focus {
            if tab {
                self.state_col = next - 1
            }
            self.focus = State(Status::ALL[self.state_col]);
        }
    }

    fn navigate(&mut self, delta: isize) -> Intent {
        let offset = |start: usize| start.saturating_add_signed(delta);
        let tail = delta == isize::MAX;
        match self.screen {
            Overview => self.move_focus(delta, false),
            List => {
                if self.page.total > 0 {
                    return Intent::Select(offset(self.page.selected).min(self.page.total - 1));
                }
            }
            Detail(Live) => {
                if tail {
                    self.live_anchor = None;
                    self.following = true;
                    self.added = 0
                } else if delta < 0 || !self.following {
                    self.live_anchor = Some(
                        offset(self.live_anchor.unwrap_or(self.live.first))
                            .min(self.live.total.saturating_sub(self.live.rows.len())),
                    );
                    self.following = false
                }
            }
            Disk if self.disk_error.is_none() => {
                self.disk_anchor = (!tail).then(|| {
                    offset(self.disk_anchor.unwrap_or(self.disk.first))
                        .min(self.disk.total.saturating_sub(self.disk.rows.len()))
                })
            }
            _ if self.command_mode() && self.screen != Argument => {
                if let Some(c) = &self.current {
                    self.arg = offset(self.arg).min(c.args.len().saturating_sub(1))
                }
            }
            _ => self.scroll = offset(self.scroll).min(self.max_scroll),
        }
        Intent::None
    }
    fn prompt(&mut self, action: Action) {
        let (title, body) = match action {
            Action::Change(id, status) => {
                let Some(row) = self.row() else { return };
                let reason = row.error.as_deref().unwrap_or("未记录");
                let (name, note) = match status {
                    Pending => ("跳过", "此任务将移到跳过列表。"),
                    Skipped => (
                        "重新入队",
                        "重置处理次数，保留输出路径和断点。源文件缺失会再次跳过。",
                    ),
                    _ => (
                        "重新入队",
                        "重置处理次数并清除错误，保留输出路径、断点与日志。",
                    ),
                };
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
        let code = key.code;
        let gg = std::mem::take(&mut self.prefix);
        if key.kind == KeyEventKind::Release
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Intent::None;
        }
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
                Left | Char('h') => dialog.yes = false,
                Right | Char('l') => dialog.yes = true,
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
            Char('j') | Down if has("j/k") => return self.navigate(1),
            Char('k') | Up if has("j/k") => return self.navigate(-1),
            PageDown => return self.navigate(page),
            PageUp => return self.navigate(-page),
            Char('g') if !gg => self.prefix = true,
            Home | Char('g') => return self.navigate(isize::MIN + 1),
            KeyCode::End | Char('G') => return self.navigate(isize::MAX),
            Left | Right | Char('h' | 'l') if has("h/l") => {
                let delta = if matches!(code, Left | Char('h')) {
                    -1
                } else {
                    1
                };
                if matches!(self.screen, Detail(Live) | Disk) {
                    let lines = if self.screen == Disk {
                        &self.disk
                    } else {
                        &self.live
                    };
                    let stride = self.width.saturating_sub(8).max(1);
                    let max = lines
                        .rows
                        .iter()
                        .map(|l| l.width())
                        .max()
                        .unwrap_or_default()
                        .saturating_sub(self.width.saturating_sub(4));
                    self.horizontal = self
                        .horizontal
                        .saturating_add_signed(delta * stride as isize)
                        .min(max)
                } else if self.screen == Overview {
                    self.state_col = self
                        .state_col
                        .saturating_add_signed(delta)
                        .min(Status::ALL.len() - 1);
                    self.focus = State(Status::ALL[self.state_col])
                } else {
                    return self.navigate(delta);
                }
            }
            _ if key.kind != KeyEventKind::Press => {}
            Char('q' | 'Q') if has("q") => return Intent::Quit,
            Char('c') if has("c") => self.prompt(Action::Continue),
            Char('r' | 'R') => return Intent::Refresh,
            Esc => self.back(),
            _ if self.screen == Help => {}
            Char('?') if has("?") => self.push(Help),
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
            Enter if has("Enter") => match self.screen {
                Overview => match self.focus {
                    State(s) => return self.open_list(s, false),
                    Recent(s) => return self.open_list(s, true),
                    p => {
                        self.field = Field::Input;
                        self.push(Detail(p))
                    }
                },
                List => self.push(Item),
                _ if self.command_mode() => self.push(Argument),
                _ => {}
            },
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
                if let Some(arg) = self.current.as_ref().and_then(|c| c.args.get(self.arg)) {
                    return Intent::Copy(arg.clone(), "参数");
                }
            }
            Char('Y') if has("Y") => {
                return Intent::Copy(self.current.as_ref().unwrap().command.clone(), "完整命令")
            }
            Char('o') if has("o") => return Intent::Locate(self.path().unwrap().0.into()),
            _ => {}
        }
        Intent::None
    }
}
