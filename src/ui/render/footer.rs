use super::*;
use ratatui::widgets::Clear;

fn editor_line(editor: &edit::Editor, width: usize) -> Line<'static> {
    let label = match editor.mode {
        edit::Mode::Output if editor.check.is_some() => "核验中 Esc 取消 ",
        edit::Mode::Output => "输出 ",
        edit::Mode::Search { backwards: false } => "/",
        edit::Mode::Search { backwards: true } => "\\",
    };
    let hint = if width >= 72 {
        " Enter 确定  Esc 取消  Ctrl+U 清空 "
    } else {
        ""
    };
    let mut space = width.saturating_sub(label.width() + hint.width() + 1);
    let (before, after) = editor.text.split_at(editor.cursor);
    let mut start = before.len();
    let reserve = after.width().min(space / 2);
    for (i, c) in before.char_indices().rev() {
        let w = c.width().unwrap_or(0);
        if w > space - reserve {
            break;
        }
        start = i;
        space -= w;
    }
    let tail: String = after
        .chars()
        .take_while(|c| {
            let w = c.width().unwrap_or(0);
            if w > space {
                return false;
            }
            space -= w;
            true
        })
        .collect();
    Line::from(vec![
        label.fg(YELLOW).bold(),
        clean(&before[start..]).fg(FG),
        "▏".fg(YELLOW).bold(),
        clean(&tail).fg(FG),
        " ".repeat(space).into(),
        hint.fg(LABEL),
    ])
}

fn cap(h: &Hint, mono: bool, compact: u8) -> Line<'static> {
    let label = match (compact, h.key, h.label) {
        (2, "?", _) => "",
        (2, "Enter", "确认调序") => "确认",
        (2, "Esc", "退出调序") => "退出",
        (2, "Ctrl+C", "强制退出") => "强退",
        (2, "", "当前任务完成后退出") => "做完后停",
        (2, "", "等待保存断点") => "保存中",
        (1 | 2, "u", "重新入队") => "入队",
        (1 | 2, "L", _) => "日志",
        (1 | 2, "c", _) => "继续",
        (1 | 2, "y", _) => "复制",
        (1 | 2, "o", _) => "定位",
        (1 | 2, "Enter", "失败原因") => "详情",
        _ => h.label,
    };
    let mut line = Line::default();
    if !h.key.is_empty() {
        let key = if mono {
            format!("[{}]", h.key)
        } else {
            format!(" {} ", h.key)
        };
        line.push_span(key.fg(YELLOW).bg(EDGE).bold());
        if compact == 0 {
            line.push_span(" ")
        }
    }
    let tint = match h.key {
        "s" | "Ctrl+C" => RED,
        "u" | "c" => GREEN,
        _ => FG,
    };
    line.push_span(label.fg(tint));
    line
}
fn join(lines: &[Line<'static>], gap: &'static str) -> Line<'static> {
    let mut line = Line::default();
    for l in lines {
        if line.width() > 0 {
            line.push_span(gap)
        }
        for s in &l.spans {
            line.push_span(s.clone())
        }
    }
    line
}
impl View {
    pub(super) fn footer(&self, f: &mut Frame, area: Rect) {
        f.buffer_mut().set_style(area, Style::new().bg(RAIL).fg(FG));
        let w = area.width as usize;
        if let Some(editor) = &self.editor {
            f.render_widget(editor_line(editor, w), area);
            return;
        }
        if self.confirm.is_some() && w < 44 && self.dialog_fits() {
            let mut line = Line::default();
            for key in ["h/l", "Enter", "Esc"] {
                let text = if self.mono {
                    format!("[{key}]")
                } else {
                    format!(" {key} ")
                };
                line.push_span(text.fg(YELLOW).bg(EDGE).bold());
                if key != "Esc" {
                    line.push_span(" ")
                }
            }
            line.push_span("取消");
            f.render_widget(line.centered(), area);
            return;
        }
        let hints = self.hints();
        for mode in 0..3 {
            let gap = if mode == 0 { "  " } else { " " };
            let mut controls = vec![];
            for h in hints.iter().filter(|h| h.right).rev() {
                let line = cap(h, self.mono, if w >= 48 { mode.min(1) } else { mode });
                if mode < 2
                    || line.width()
                        + join(&controls, gap).width()
                        + usize::from(!controls.is_empty())
                        <= w
                {
                    controls.insert(0, line)
                }
            }
            let right = join(&controls, gap);
            let available = w.saturating_sub(right.width() + usize::from(!controls.is_empty()));
            let mut left = Vec::new();
            let mut overflow = false;
            let dialog = self.confirm.is_some();
            if let Some(msg) = self.feedback.as_ref().filter(|_| !dialog) {
                if mode < 2 && msg.width() > available {
                    continue;
                }
                left.push(
                    Line::from(ellipsis(msg, available)).fg(if msg.starts_with('✓') {
                        GREEN
                    } else {
                        RED
                    }),
                )
            } else {
                if !dialog && !self.reordering {
                    let mut scope = self.scope().to_string();
                    if self.screen == Screen::List && self.page.total == 0 {
                        scope += " · 暂无任务"
                    }
                    if self.screen == Screen::Detail(Panel::Live) && !self.following {
                        scope = format!("新增 {} 行", self.added)
                    }
                    if !scope.is_empty() {
                        left.push(Line::from(scope).fg(LABEL))
                    }
                }
                let mut local = hints.iter().filter(|h| !h.right).collect::<Vec<_>>();
                if mode == 2 {
                    local.sort_by_key(|h| match h.key {
                        "Enter" | "Esc" if self.reordering => 0,
                        "v" | "s" | "u" | "Esc" | "Enter"
                            if self.screen == Screen::List && !self.marked.is_empty() =>
                        {
                            0
                        }
                        _ if self.screen == Screen::List && !self.marked.is_empty() => 1,
                        "e" | "/\\" | "Enter"
                            if matches!(self.status, Status::Pending | Status::Done) =>
                        {
                            0
                        }
                        "v" | "z" | "u" | "s" | "L" | "Esc" | "j/k" => 1,
                        _ => 2,
                    });
                }
                for h in local {
                    let item = cap(h, self.mono, mode);
                    if join(&left, gap).width()
                        + item.width()
                        + if left.is_empty() { 0 } else { gap.len() }
                        <= available
                    {
                        left.push(item)
                    } else {
                        overflow = true
                    }
                }
            }
            let left = join(&left, gap);
            if mode < 2 && (overflow || left.width() > available || right.width() > w) {
                continue;
            }
            if left.width() <= available {
                f.render_widget(left, area)
            }
            f.render_widget(right.right_aligned(), area);
            break;
        }
    }
}
pub(super) fn dialog(f: &mut Frame, body: Rect, c: &Confirm) {
    let width = body.width.min(88);
    if body.height < 6 || width < 26 {
        f.render_widget(Clear, body);
        f.render_widget("请放大窗口后确认".fg(ORANGE), body);
        return;
    }
    let mut lines = c
        .body
        .split('\n')
        .flat_map(|s| wrap(s, width - 4))
        .collect::<Vec<_>>();
    if lines.len() > body.height.saturating_sub(3) as usize {
        lines = c
            .body
            .lines()
            .map(|l| ellipsis(l, (width - 4) as usize))
            .collect()
    }
    let height = body
        .height
        .min((lines.len() + 5).min(u16::MAX as usize) as u16);
    let r = Rect::new(
        body.x + (body.width - width) / 2,
        body.y + (body.height - height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, r);
    f.buffer_mut().set_style(r, Style::new().fg(FG).bg(BG));
    let area = panel(f, r, &c.title, true, YELLOW);
    let (text, buttons) = split(area, area.height.saturating_sub(1));
    for (s, r) in lines.iter().zip(text.rows()) {
        f.render_widget(s.as_str(), r)
    }
    let yes = match c.action {
        Action::Change(_, Status::Pending) => "跳过",
        Action::Change(..) => "重新入队",
        _ => "继续",
    };
    let label = if c.yes {
        format!("[ 取消 ]  [▶ {yes}]")
    } else {
        format!("[▶ 取消]  [ {yes} ]")
    };
    f.render_widget(Line::from(label).centered().fg(YELLOW).bold(), buttons);
}
