use super::list::{size_change, size_label};
use super::*;
use crate::data::{number, Page, Row, Status};
use crate::db::Summary;
use crate::text::{clean, wrap};
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

mod format;
use self::format::*;

const BG: Color = Color::Rgb(0x28, 0x28, 0x28);
const RAIL: Color = Color::Rgb(0x3c, 0x38, 0x36);
const EDGE: Color = Color::Rgb(0x50, 0x49, 0x45);
const LABEL: Color = Color::Rgb(0xbd, 0xae, 0x93);
const FG: Color = Color::Rgb(0xeb, 0xdb, 0xb2);
const GREEN: Color = Color::Rgb(0xb8, 0xbb, 0x26);
const CYAN: Color = Color::Rgb(0x8e, 0xc0, 0x7c);
pub(super) const YELLOW: Color = Color::Rgb(0xfa, 0xbd, 0x2f);
const ORANGE: Color = Color::Rgb(0xfe, 0x80, 0x19);
const RED: Color = Color::Rgb(0xfb, 0x49, 0x34);

fn color(s: Status) -> Color {
    match s {
        Status::Pending => FG,
        Status::Running => CYAN,
        Status::Done => GREEN,
        Status::Failed => RED,
        Status::Skipped => ORANGE,
    }
}

fn split(area: Rect, y: u16) -> (Rect, Rect) {
    let h = y.min(area.height);
    (
        Rect { height: h, ..area },
        Rect {
            y: area.y + h,
            height: area.height - h,
            ..area
        },
    )
}

fn padded(area: Rect) -> Rect {
    area.inner(Margin::new(1, 0))
}

fn boxes(area: Rect) -> [Rect; 2] {
    let w = area.width.saturating_sub(1) / 2;
    [
        Rect { width: w, ..area },
        Rect {
            x: area.right() - w,
            width: w,
            ..area
        },
    ]
}

fn panel(f: &mut Frame, area: Rect, title: &str, focus: bool, tint: Color) -> Rect {
    let mut line = Line::from(" ");
    if focus {
        line.push_span("▶ ".fg(YELLOW));
    }
    line.push_span(format!("{title} ").fg(if focus && tint == LABEL { YELLOW } else { tint }));
    let block = Block::bordered()
        .title(line.bold())
        .border_style(if focus { YELLOW } else { EDGE })
        .border_type(if focus {
            BorderType::Thick
        } else {
            BorderType::Plain
        });
    let inner = block.inner(area);
    f.render_widget(block, area);
    padded(inner)
}

fn bar(f: &mut Frame, area: Rect, pct: Option<f64>, tint: Color) {
    let w = area.width.saturating_sub(8) as usize;
    let value = pct.unwrap_or_default().clamp(0., 100.);
    let used = (value * w as f64 / 100.).round() as usize;
    let percent = pct.map(|_| format!("  {value:5.1}%")).unwrap_or_default();
    f.render_widget(
        Line::from(vec![
            "█".repeat(used).fg(tint),
            "░".repeat(w - used).fg(RAIL),
            percent.fg(tint).bold(),
        ]),
        area,
    );
}

fn clocks(f: &mut Frame, area: Rect, row: &Row, summary: &Summary, now: f64) {
    let values = [elapsed(row, now), remaining(row, summary, now)];
    for ((r, title), value) in boxes(area)
        .into_iter()
        .zip(["已用耗时", "预计剩余时间"])
        .zip(values)
    {
        let inner = if r.height == 1 {
            padded(r)
        } else {
            let border = Block::bordered().border_style(EDGE);
            let inner = padded(border.inner(r));
            f.render_widget(border, r);
            inner
        };
        let value = duration(value);
        let (label_area, value_area) = split(inner, 1);
        if inner.width >= 14 + value.width() as u16 {
            let gap = " ".repeat(14 - title.width());
            f.render_widget(
                Line::from(vec![format!("{title}{gap}").fg(LABEL), value.bold()]),
                label_area,
            );
        } else {
            f.render_widget(title.fg(LABEL), label_area);
            f.render_widget(value.bold(), value_area);
        }
    }
}

fn current_file(f: &mut Frame, area: Rect, row: &Row, summary: &Summary, now: f64) {
    let id = format!("#{}", row.id);
    let size = size_label(row.size);
    let tries = row.attempts.to_string();
    let name = clean(&number(&row.src));
    let start = time(row.start);
    let end = eta(now, remaining(row, summary, now));
    if area.width < 70 {
        let items = [
            Line::from(vec![
                format!("序号 {id}   番号 ").into(),
                name.fg(CYAN).bold(),
            ]),
            Line::from(format!("文件大小 {size}   处理次数 {tries}")),
            Line::from(format!("开始时间     {start}")),
            Line::from(format!("预计完成时间 {end}")),
        ];
        for (r, line) in area.rows().zip(items) {
            f.render_widget(line, r);
        }
        return;
    }
    let group = boxes(area);
    for (n, mut col) in group.into_iter().map(padded).enumerate() {
        if n == 0 {
            let mid = Rect::new(area.x + area.width / 2, area.y, 1, area.height);
            for r in mid.rows() {
                f.render_widget("│".fg(EDGE), r);
            }
        }
        let (a, val, b, caption, date) = if n == 0 {
            ("序号", id.as_str(), "番号", "开始时间", start.as_str())
        } else {
            (
                "文件大小",
                size.as_str(),
                "处理次数",
                "预计完成时间",
                end.as_str(),
            )
        };
        let w = col.width as usize;
        let tail = if n == 0 {
            name.width().clamp(4, 14)
        } else {
            tries.width()
        };
        let second = (w / 2).max(16).min(w.saturating_sub(b.width() + 1 + tail));
        let pos = 14
            .min(second.saturating_sub(val.width() + 1))
            .max(a.width() + 1);
        let second = second.max(pos + val.width() + 1);
        let rest = w.saturating_sub(second + b.width() + 1);
        let value = if n == 0 {
            ellipsis(&name, rest).fg(CYAN).bold()
        } else {
            tries.clone().into()
        };
        let first = Line::from(vec![
            a.fg(LABEL),
            " ".repeat(pos - a.width()).into(),
            val.into(),
            " ".repeat(second - pos - val.width()).into(),
            b.fg(LABEL),
            " ".into(),
            value,
        ]);
        let (top, bottom) = split(col, 1);
        f.render_widget(first, top);
        col = bottom;
        f.render_widget(
            Line::from(vec![
                caption.fg(LABEL),
                " ".repeat(14 - caption.width()).into(),
                date.into(),
            ]),
            col,
        );
    }
}

fn argument(s: &str) -> String {
    if s.is_empty() {
        "空参数".into()
    } else {
        clean(s)
    }
}

fn command(f: &mut Frame, area: Rect, args: &[String], index: usize, mono: bool) {
    let Some(selected) = args.get(index) else {
        f.render_widget("未记录".fg(LABEL), area);
        return;
    };
    let width = area.width as usize;
    let item = ellipsis(&argument(selected), width.saturating_sub(2));
    let mut left = width.saturating_sub(item.width() + 2);
    let mut before = Vec::new();
    for s in args[..index].iter().rev() {
        if left < 5 {
            break;
        }
        let part = ellipsis(&argument(s), left - 2);
        left -= part.width() + 2;
        before.push(Span::raw(format!("{part}  ")));
    }
    before.reverse();
    let mut line = Line::from(before);
    line.push_span(if mono {
        format!("[{item}]").bold()
    } else {
        format!(" {item} ").fg(BG).bg(YELLOW).bold()
    });
    for s in &args[index + 1..] {
        if left < 5 {
            break;
        }
        let part = ellipsis(&argument(s), left - 2);
        left -= part.width() + 2;
        line.push_span(format!("  {part}").fg(LABEL));
    }
    f.render_widget(line, area);
}

mod detail;
mod footer;
mod help;
mod overview;
mod records;

impl Panel {
    fn heights(self, width: u16, recent: &HashMap<Status, Page>) -> (u16, u16) {
        match self {
            Self::File if width < 74 => (6, 6),
            Self::File => (4, 4),
            Self::Progress if width < 60 => (7, 7),
            Self::Progress => (6, 6),
            Self::Recent(s) if recent.get(&s).is_some_and(|p| !p.rows.is_empty()) => {
                let lines = row_height(width.saturating_sub(4) as usize) as u16;
                (2 + 2 * lines, 2 + 4 * lines)
            }
            Self::Live => (3, 6),
            _ => (3, 3),
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Queue => "已完成队列",
            Self::State(s) | Self::Recent(s) => s.label(),
            Self::File => "当前文件",
            Self::Progress => "文件处理进度",
            Self::Input => "输入文件路径",
            Self::Output => "输出文件路径",
            Self::Command => "操作命令",
            Self::Live => "Jasna 进度",
            #[cfg(test)]
            Self::ReadOnly(title, _) => title,
        }
    }
}

impl View {
    pub(super) fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        if area.is_empty() {
            return;
        }
        f.buffer_mut().set_style(area, Style::new().fg(FG).bg(BG));
        let (header, rest) = split(area, 1);
        let (body, footer) = split(rest, rest.height.saturating_sub(1));
        self.header(f, header);
        if body.width >= 6 && body.height >= 3 {
            match self.screen {
                Screen::Overview => self.overview(f, body),
                Screen::Help => self.help(f, body),
                Screen::List => self.records(f, body),
                Screen::Detail(Panel::Live) | Screen::Disk
                    if self.disk_error.is_none() || self.screen != Screen::Disk =>
                {
                    self.logs(f, body)
                }
                _ => self.detail(f, body),
            }
            if let Some(confirmation) = &self.confirm {
                footer::dialog(f, body, confirmation);
            }
        }
        if !footer.is_empty() {
            self.footer(f, footer);
        }
        if self.mono {
            for cell in &mut f.buffer_mut().content {
                cell.set_fg(Color::Reset).set_bg(Color::Reset);
            }
        }
    }

    fn totals(&self) -> (u64, u64) {
        let s = &self.summary;
        let processed = s.done + s.failed + s.skipped;
        (processed, processed + s.pending + s.running)
    }

    fn header(&self, f: &mut Frame, r: Rect) {
        let w = r.width as usize;
        if let Some(message) = self.feedback.as_ref().filter(|_| self.editor.is_some()) {
            f.render_widget(ellipsis(message, w).fg(ORANGE), r);
            return;
        }
        let (done, total) = self.totals();
        let mut line = Line::from(vec![" javq  ".fg(GREEN).bold()]);
        let mut end = String::new();
        if self.end == End::Running {
            if let Some(c) = &self.current {
                let row = &c.row;
                let pct = row.progress.pct;
                if w < 38 {
                    line = Line::from(format!("#{}  {pct:.1}%", row.id))
                        .fg(CYAN)
                        .bold();
                } else {
                    let prefix = format!("正在处理 #{}  ", row.id);
                    let status = if pct >= 100. {
                        "收尾中"
                    } else {
                        "运行中"
                    };
                    let suffix = format!("  {pct:.1}%  {status}");
                    if self.screen != Screen::List || self.status != Status::Pending {
                        end = format!("全库 {done} / {total}  ");
                    }
                    let available = w.saturating_sub(
                        line.width() + prefix.width() + suffix.width() + end.width() + 1,
                    );
                    line.push_span(prefix.bold());
                    line.push_span(ellipsis(&number(&row.src), available).fg(CYAN).bold());
                    line.push_span(suffix.fg(CYAN));
                }
            } else {
                line.push_span("等待任务".fg(CYAN));
            }
        } else {
            let reason = match self.end {
                End::Empty => "暂无任务",
                End::Limit => "已达处理上限",
                End::FailFast => "失败即停",
                _ => "处理结束",
            };
            if w < 38 {
                line = Line::default();
            }
            line.push_span(format!("{reason}  待处理 {}", self.summary.pending).bold());
            if matches!(self.end, End::Limit | End::FailFast) {
                line.push_span("  另行启动 javq run".fg(ORANGE));
            }
            end = if self.readonly {
                "其他 worker 处理中  "
            } else {
                "worker 已释放  "
            }
            .into();
        }
        if line.width() + end.width() < w {
            line.push_span(" ".repeat(w - line.width() - end.width()));
            line.push_span(end.fg(LABEL));
        }
        f.render_widget(line, r);
    }
}

fn list_height(body: usize) -> usize {
    // Keep room for one two-line record and one detail line, including borders.
    if body < 7 {
        body
    } else {
        (body * 3 + 2) / 5
    }
}

fn row_height(inner_width: usize) -> usize {
    if inner_width < 46 {
        2
    } else {
        1
    }
}

// A narrow table uses two lines for both its heading and each record.
// In a very short panel the first record takes priority over the heading.
fn heading_height(lines: usize, stride: usize) -> usize {
    lines.saturating_sub(stride).min(stride)
}

pub(super) fn page_size(width: usize, height: usize) -> usize {
    let rows = list_height(height.saturating_sub(2)).saturating_sub(2);
    let stride = row_height(width.saturating_sub(4));
    ((rows - heading_height(rows, stride)) / stride).max(1)
}

pub(super) fn log_size(_width: usize, height: usize) -> usize {
    height.saturating_sub(5).max(1)
}
