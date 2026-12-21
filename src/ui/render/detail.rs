use super::*;
use Panel::{File, Queue};

struct CommandRow {
    first: usize,
    last: usize,
    line: Line<'static>,
}

impl View {
    // Keep each argument together where possible, and preserve Windows
    // quoting on screen. Copying an argument still uses its original value.
    fn command_rows(&self, width: u16) -> Vec<CommandRow> {
        let mut rows = Vec::<CommandRow>::new();
        let Some(c) = &self.current else { return rows };
        for (i, arg) in c.args.iter().enumerate() {
            let quoted = crate::config::command_line(std::slice::from_ref(arg));
            let parts = wrap(&quoted, width);
            for (part, text) in parts.into_iter().enumerate() {
                if part > 0
                    || rows
                        .last()
                        .is_none_or(|r| r.line.width() + 1 + text.width() > width as usize)
                {
                    rows.push(CommandRow {
                        first: i,
                        last: i,
                        line: Line::default(),
                    });
                }
                let row = rows.last_mut().unwrap();
                if row.first != i {
                    row.line.push_span(" ");
                }
                row.last = i;
                row.line.push_span(if i != self.arg {
                    text.into()
                } else if self.mono {
                    text.reversed().bold()
                } else {
                    text.fg(BG).bg(YELLOW).bold()
                });
            }
        }
        rows
    }

    // In this view scroll tracks the cursor's visual line, so even one
    // argument longer than the terminal can be browsed without a subview.
    fn command_cursor(&self, rows: &[CommandRow]) -> usize {
        if rows
            .get(self.scroll)
            .is_some_and(|r| (r.first..=r.last).contains(&self.arg))
        {
            self.scroll
        } else {
            rows.iter().position(|r| r.last >= self.arg).unwrap_or(0)
        }
    }

    pub(in crate::ui) fn move_command(&mut self, delta: isize) {
        let rows = self.command_rows(self.width.saturating_sub(4) as u16);
        if rows.is_empty() {
            return;
        }
        self.scroll = input::step(self.command_cursor(&rows), delta, rows.len());
        let row = &rows[self.scroll];
        self.arg = if delta == isize::MAX {
            row.last
        } else {
            row.first
        };
    }
}

fn job(row: &Row, status: Status) -> String {
    let size = size_label(row.display_size(status));
    let kind = if status == Status::Done {
        format!("输出，输入 {}", size_label(row.size))
    } else {
        "输入文件".into()
    };
    let start = time(row.start);
    format!(
        "序号 #{}  番号 {}\n文件大小 {size}（{kind}）  处理次数 {}（含本次，自动重试会增加）\n开始时间 {start}",
        row.id, number(&row.src), row.attempts
    )
}
fn stage(row: &Row) -> String {
    let p = &row.progress;
    format!(
        "文件 {:.1}%  阶段 {} {:.1}%",
        p.pct,
        p.stage.as_deref().unwrap_or("未记录"),
        p.stage_pct
    )
}
fn paths(row: &Row) -> String {
    format!(
        "输入文件路径  {}\n输出文件路径  {}",
        row.src,
        row.out.as_deref().unwrap_or("未记录")
    )
}
impl View {
    pub(super) fn item(&self) -> String {
        let Some(row) = self.row() else {
            return "暂无任务".into();
        };
        let mut text = job(row, self.status);
        let reason = row.error.as_deref().unwrap_or("未记录");
        let out = row.out.as_deref().unwrap_or("未记录");
        let src = &row.src;
        match self.status {
            Status::Pending => {
                let preview = row.preview.as_deref().unwrap_or("");
                text += &format!(
                    "\n输入文件路径  {src}\n预计输出路径  {preview}  {}",
                    row.note
                );
            }
            Status::Done => {
                text += &format!("\n完成时间 {}\n实际输出路径  {out}", time(row.finish));
            }
            Status::Skipped => {
                text+=&format!("\n输入文件路径  {src}\n跳过原因  {reason}\n重新入队后将再次检查源文件，缺失时会再次跳过。");
            }
            Status::Failed => {
                text += &format!("\n输入文件路径  {src}\n失败原因  {reason}");
                if let Some(code) = row.code {
                    text += &format!("\n退出码 {code}");
                    if reason.starts_with("退出码") {
                        text += if self.truncated {
                            " · 仅末行，已截断"
                        } else {
                            " · 仅末行，最多保留末尾 200 字符，可能截断"
                        };
                    }
                }
                text += &format!("\nL 查看日志 · javq log --id {}（可能含其他尝试）", row.id);
            }
            Status::Running => {
                text += &format!("\n{}\n{}", stage(row), paths(row));
                let cmd = self
                    .current
                    .as_ref()
                    .filter(|c| {
                        c.row.id == row.id && c.row.start == row.start && self.end == End::Running
                    })
                    .map(|c| c.command.as_str())
                    .or_else(|| {
                        (self.readonly && !self.other_command.is_empty())
                            .then_some(self.other_command.as_str())
                    })
                    .unwrap_or("未记录");
                text += &format!("\n操作命令  {cmd}");
            }
        }
        text
    }
    pub(super) fn logs(&self, f: &mut Frame, body: Rect) {
        let disk = self.screen == Screen::Disk;
        let (row, lines) = if disk {
            (self.row(), &self.disk)
        } else {
            (self.current.as_ref().map(|c| &c.row), &self.live)
        };
        let Some(row) = row else { return };
        let title = if disk { "失败日志" } else { "Jasna 进度" };
        let area = panel(f, body, title, true, LABEL);
        let (meta, content) = split(area, 1);
        let state = if disk || self.end != End::Running {
            "已结束".into()
        } else {
            clean(&stage(row))
        };
        let mut caption = format!(
            "#{}  第 {} 次  {state}  {}/{}",
            row.id,
            row.attempts,
            lines.first + lines.rows.len(),
            lines.total
        );
        if lines.expired || (!disk && self.live_oldest > 0) {
            caption = format!("早期记录已淘汰 · javq log --id {}   {caption}", row.id)
        }
        f.render_widget(caption.fg(CYAN), meta);
        if lines.rows.is_empty() {
            let msg = if disk {
                "正在加载…".into()
            } else {
                format!("暂无输出 · javq log --id {}", row.id)
            };
            f.render_widget(msg.fg(LABEL), content);
        }
        for (r, line) in content.rows().zip(&lines.rows) {
            if disk {
                f.render_widget(line.as_ref(), r);
                continue;
            }
            let offset = self
                .horizontal
                .min(line.width().saturating_sub(r.width as usize));
            f.render_widget(
                ratatui::widgets::Paragraph::new(line.as_ref())
                    .scroll((0, offset.min(u16::MAX as usize) as u16)),
                r,
            )
        }
    }
    pub(super) fn detail(&mut self, f: &mut Frame, body: Rect) {
        let mut title = match self.screen {
            Screen::Detail(p) => p.title().into(),
            _ => format!("{} · {}", self.status.label(), self.scope()),
        };
        if self.screen == Screen::Detail(File)
            || (self.screen == Screen::Item && self.status == Status::Running)
        {
            title += match self.field {
                Field::Input => " · 输入路径",
                Field::Output => " · 输出路径",
                Field::Command => " · 操作命令",
            }
        }
        if self.end != End::Running && matches!(self.screen, Screen::Detail(File | Panel::Command))
        {
            title += " · 已结束"
        }
        let args = self.command_mode();
        if args {
            if let Some(c) = &self.current {
                title += &format!(" · {} / {}", self.arg + 1, c.args.len())
            }
        }
        let area = panel(f, body, &title, true, LABEL);
        if args {
            let rows = self.command_rows(area.width);
            self.scroll = self.command_cursor(&rows);
            let height = area.height as usize;
            let offset = self
                .scroll
                .saturating_sub(height / 2)
                .min(rows.len().saturating_sub(height));
            for (row, r) in rows.into_iter().skip(offset).zip(area.rows()) {
                f.render_widget(row.line, r);
            }
            return;
        }
        let s = &self.summary;
        let text = match self.screen {
            #[cfg(test)]
            Screen::Detail(Panel::ReadOnly(_, value)) => value.into(),
            Screen::Item => self.item(),
            Screen::Disk => format!(
                "{}\n{}",
                self.disk_error.as_deref().unwrap_or("无法定位日志"),
                self.item()
            ),
            Screen::Detail(Queue) => {
                let (n, total) = self.totals();
                let left = queue_left(
                    s,
                    self.current
                        .as_ref()
                        .filter(|_| self.end == End::Running)
                        .map(|c| &c.row),
                    self.now,
                );
                format!("全库 {n} / {total}\n完成 {} + 失败 {} + 跳过 {}\n待处理 {}  运行 {}\n全库预计剩余时间 {}\n全库预计完成时间 {}",s.done,s.failed,s.skipped,s.pending,s.running,duration(left),eta(self.now,left))
            }
            Screen::Detail(File) => {
                let Some(c) = &self.current else { return };
                let row = &c.row;
                format!(
                    "{}\n{}\n{}\n操作命令  {}",
                    job(row, Status::Running),
                    stage(row),
                    paths(row),
                    c.command
                )
            }
            _ => return,
        };
        let needle = self.search_term();
        let mut lines = text
            .split('\n')
            .flat_map(|s| wrap(s, area.width))
            .map(|line| highlighted(&line, &needle, area.width as usize))
            .collect::<Vec<_>>();
        if self.screen == Screen::Item && self.status == Status::Done {
            if let Some(change) = self.row().and_then(change_span) {
                lines.insert(0, Line::from(vec!["体积变化 ".into(), change]));
            }
        }
        self.max_scroll = lines.len().saturating_sub(area.height as usize);
        self.scroll = self.scroll.min(self.max_scroll);
        for (line, r) in lines.into_iter().skip(self.scroll).zip(area.rows()) {
            f.render_widget(line, r)
        }
    }
}
