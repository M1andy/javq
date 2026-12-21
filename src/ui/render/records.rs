use super::*;

// The full task detail starts with metadata. Keep the result visible even
// when the lower panel only has room for one line.
fn compact_item(status: Status, row: &Row) -> String {
    let reason = row.error.as_deref().unwrap_or("未记录");
    let result = match status {
        Status::Pending => format!(
            "预计输出  {}  {}",
            row.preview.as_deref().unwrap_or_default(),
            row.note
        ),
        Status::Running => format!(
            "进度 {:.1}%  {}",
            row.progress.pct,
            row.progress.stage.as_deref().unwrap_or("启动中")
        ),
        Status::Done => format!("实际输出  {}", row.out.as_deref().unwrap_or("未记录")),
        Status::Failed => format!("失败原因  {reason}"),
        Status::Skipped => format!("跳过原因  {reason}"),
    };
    format!(
        "{result}\n输入  {}\n#{}  {}  处理 {} 次\n开始时间  {}",
        row.src,
        row.id,
        size_label(row.display_size(status)),
        row.attempts,
        time(row.start)
    )
}

struct Columns {
    rank: usize,
    id: usize,
    name: usize,
    size: usize,
    change: usize,
    separator: &'static str,
    stacked: bool,
}

impl Columns {
    fn new(view: &View, page: &Page, status: Status, width: usize) -> Self {
        let overview = view.screen == Screen::Overview;
        let total = if overview {
            view.recent
                .values()
                .map(|p| p.total)
                .max()
                .unwrap_or_default()
        } else {
            page.total
        };
        let rank = total.to_string().len().max(4);
        let id = (view.summary.max_id.to_string().len() + 1).max(5);
        let stacked = row_height(width) == 2;
        let separator = if width < 30 || (!stacked && width < 62) {
            "│"
        } else {
            " │ "
        };
        let size = if width < 24 { 8 } else { 9 };
        let change = if status == Status::Done || (overview && !stacked) {
            size + 1
        } else {
            0
        };
        let fixed = 2 + rank + id + 2 * separator.width();
        let reserve = if stacked {
            0
        } else {
            size + change + 2 * separator.width() + 8
        };
        let name = width.saturating_sub(fixed + reserve).clamp(4, 12);
        Self {
            rank,
            id,
            name,
            size,
            change,
            separator,
            stacked,
        }
    }

    fn heading(&self, status: Status, width: usize) -> [Line<'static>; 2] {
        let sep = self.separator;
        let pad = |label: &str, w: usize| {
            format!("{}{label}", " ".repeat(w.saturating_sub(label.width())))
        };
        let mut first = format!(
            "  {}{sep}{}{sep}番号",
            pad("排序", self.rank),
            pad("序号", self.id)
        );
        let mut second = pad("文件大小", self.size);
        if self.change > 0 {
            second += &pad(
                if status == Status::Done {
                    "体积变更"
                } else {
                    ""
                },
                self.change,
            );
        }
        second += sep;
        second += if self.stacked && second.width() + 8 > width {
            "路径"
        } else {
            "文件路径"
        };
        if !self.stacked {
            first += &" ".repeat(self.name - 4);
            first += sep;
            first += &second;
            second.clear();
        }
        [first, second].map(|s| Line::from(s).fg(LABEL).bold())
    }
}

impl View {
    pub(super) fn rows(
        &self,
        f: &mut Frame,
        area: Rect,
        page: &Page,
        status: Status,
        session: bool,
        focused: bool,
    ) {
        if page.rows.is_empty() {
            let empty = if session && self.end != End::Running && status == Status::Pending {
                "本次处理已结束".into()
            } else {
                format!("暂无{}任务", status.label())
            };
            f.render_widget(empty.fg(LABEL), area);
            return;
        }
        let width = area.width as usize;
        let height = row_height(width);
        let columns = Columns::new(self, page, status, width);
        let (heading, mut remaining) =
            split(area, heading_height(area.height as usize, height) as u16);
        for (line, r) in columns
            .heading(status, width)
            .into_iter()
            .zip(heading.rows())
        {
            f.render_widget(line, r);
        }
        let needle = self.search_term();
        for (i, row) in page.rows.iter().enumerate() {
            let (record, rest) = split(remaining, height as u16);
            if record.is_empty() {
                break;
            }
            remaining = rest;
            let (r, next) = split(record, 1);
            let selected = focused && page.offset + i == page.selected;
            let divider = if selected { LABEL } else { EDGE };
            let marked = focused && self.marked.iter().any(|r| r.id == row.id);
            let mark = match (selected, marked) {
                (true, true) => ">*",
                (false, true) => " *",
                (true, false) => "> ",
                _ => "  ",
            };
            let mut line = Line::from(mark.fg(YELLOW));
            let position = page.offset + i + 1;
            let tint = if selected { YELLOW } else { CYAN };
            line.push_span(format!("{position:>w$}", w = columns.rank).fg(tint).bold());
            let sep = columns.separator.fg(divider);
            line.push_span(sep.clone());
            let id = format!("#{}", row.id);
            line.push_span(" ".repeat(columns.id.saturating_sub(id.len())));
            line.spans.extend(highlighted(&id, &needle, id.len()).spans);
            line.push_span(sep.clone());
            let name = highlighted(&number(&row.src), &needle, columns.name);
            let gap = columns.name.saturating_sub(name.width());
            line.spans.extend(name.spans);
            if columns.stacked {
                f.render_widget(line, r);
                line = Line::default();
            } else {
                line.push_span(" ".repeat(gap));
                line.push_span(sep.clone());
            }
            let size = size_label(row.display_size(status));
            line.push_span(" ".repeat(columns.size.saturating_sub(size.width())));
            line.push_span(size.fg(FG));
            if status == Status::Done {
                let change = change_span(row).unwrap_or_default();
                line.push_span(" ".repeat(columns.change.saturating_sub(change.width()).max(1)));
                line.push_span(change);
            } else if columns.change > 0 {
                line.push_span(" ".repeat(columns.change));
            }
            let path = match status {
                Status::Pending if session => row.preview.as_deref().unwrap_or(""),
                Status::Done => row.out.as_deref().unwrap_or("未记录"),
                _ => &row.src,
            };
            line.push_span(sep);
            if status == Status::Pending && session && !row.note.is_empty() {
                line.push_span(format!("{}  ", row.note).fg(ORANGE));
            }
            let available = width.saturating_sub(line.width());
            line.spans
                .extend(highlighted(path, &needle, available).spans);
            f.render_widget(line, if columns.stacked { next } else { r });
            if selected {
                let style = if self.mono {
                    Style::new().reversed()
                } else {
                    Style::new().bg(RAIL)
                };
                f.buffer_mut().set_style(record, style);
            }
        }
    }
    pub(super) fn records(&self, f: &mut Frame, body: Rect) {
        let (a, b) = split(body, list_height(body.height as usize) as u16);
        let mut title = if self.status == Status::Pending {
            format!("待处理 · {}", self.page.total)
        } else {
            format!(
                "{} · {}  {} / {}",
                self.status.label(),
                self.scope(),
                if self.page.total == 0 {
                    0
                } else {
                    self.page.selected + 1
                },
                self.page.total
            )
        };
        if !self.marked.is_empty() {
            title += &format!(" · 已选 {} 项", self.marked.len());
        }
        if self.reordering {
            title = format!("调序 · {title}");
        }
        let area = panel(f, a, &title, true, color(self.status));
        self.rows(f, area, &self.page, self.status, self.session, true);
        if !b.is_empty() {
            let area = panel(f, b, "选中任务", false, LABEL);
            let needle = self.search_term();
            let mut text = match self.row() {
                Some(row) if area.height < 5 => compact_item(self.status, row),
                _ => self.item(),
            };
            // The list only shows one path. A search can also land on the other
            // path, even before the asynchronous output preview is available.
            if !needle.is_empty() {
                if let Some(row) = self.row() {
                    for (label, path) in [("输入", Some(&row.src)), ("输出", row.out.as_ref())]
                    {
                        if let Some(path) = path.filter(|p| p.to_lowercase().contains(&needle)) {
                            if !text
                                .lines()
                                .take(area.height as usize)
                                .any(|l| l.contains(path))
                            {
                                text = format!("{label}  {path}\n{text}");
                                break;
                            }
                        }
                    }
                }
            }
            for (line, r) in text.lines().zip(area.rows()) {
                f.render_widget(highlighted(line, &needle, area.width as usize), r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, style::Modifier, Terminal};

    #[test]
    fn rows_show_input_or_output_and_signed_colored_changes() {
        let mut view = View {
            screen: Screen::List,
            page: Page {
                rows: vec![Row {
                    id: 1,
                    src: "ABC-001.mp4".into(),
                    size: Some(3_000_000),
                    out_size: Some(2_000_000),
                    ..Default::default()
                }],
                total: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        for width in [26, 49, 50, 80, 120] {
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            for (status, bytes, label, change, color) in [
                (Status::Pending, Some(2_000_000), "3.0 MB", "", FG),
                (Status::Running, Some(2_000_000), "3.0 MB", "", FG),
                (Status::Skipped, Some(2_000_000), "3.0 MB", "", FG),
                (Status::Failed, Some(2_000_000), "3.0 MB", "", FG),
                (Status::Done, Some(2_000_000), "2.0 MB", "-33.33%", GREEN),
                (Status::Done, Some(4_000_000), "4.0 MB", "+33.33%", RED),
                (Status::Done, Some(3_000_000), "3.0 MB", "+0.00%", RED),
                (Status::Done, Some(0), "0 B", "-100.00%", GREEN),
                (Status::Done, None, "未 知", "", FG),
            ] {
                view.status = status;
                view.page.rows[0].out_size = bytes;
                let frame = terminal.draw(|f| view.draw(f)).unwrap();
                let w = width as usize;
                let rows = if width < 50 { 2 } else { 1 };
                let cells = &frame.buffer.content[(2 + rows) * w..(2 + 2 * rows) * w];
                let text: String = cells.iter().map(|c| c.symbol()).collect();
                assert!(text.contains(label), "{width} {text}");
                if change.is_empty() {
                    assert!(!text.contains('%'));
                } else {
                    let colored: String = cells
                        .iter()
                        .filter(|c| c.fg == color)
                        .map(|c| c.symbol())
                        .collect();
                    assert!(colored.contains(change), "{width} {text}");
                }
            }
        }
        assert!(size_change(Some(0), Some(42)).is_none());
        assert!(size_change(None, Some(42)).is_none());
    }

    #[test]
    fn list_split_and_cursor_match_pagination() {
        for (width, height, top, lines) in [
            (120, 42, 24, 1),
            (80, 24, 13, 1),
            (50, 22, 12, 1),
            (49, 22, 12, 2),
            (26, 9, 4, 2),
            (26, 8, 6, 2),
            (26, 5, 3, 2),
        ] {
            let heading = if top >= 2 + 2 * lines { lines } else { 0 };
            let count = ((top - 2 - heading) / lines).max(1);
            assert_eq!(page_size(width, height), count);
            for status in Status::ALL {
                let mut view = View {
                    width,
                    height,
                    screen: Screen::List,
                    status,
                    reordering: status == Status::Pending,
                    page: Page {
                        rows: (1..=count)
                            .map(|i| Row {
                                id: i as i64,
                                src: "中文目录\\样例.mp4".into(),
                                ..Row::default()
                            })
                            .collect(),
                        selected: count + count - 1,
                        offset: count,
                        total: count * 2,
                        ..Page::default()
                    },
                    ..View::default()
                };
                let mut terminal =
                    Terminal::new(TestBackend::new(width as u16, height as u16)).unwrap();
                for mono in [false, true] {
                    view.mono = mono;
                    let frame = terminal.draw(|f| view.draw(f)).unwrap();
                    let rows: Vec<_> = frame.buffer.content.chunks(width).collect();
                    let text = |i: usize| rows[i].iter().map(|c| c.symbol()).collect::<String>();
                    if view.reordering {
                        assert!(text(1).replace(' ', "").contains("调序·待处理"));
                        let footer = text(height - 1).replace(' ', "");
                        assert!(
                            footer.contains("Enter") && footer.contains("Esc"),
                            "{footer}"
                        );
                    }
                    if height >= 9 {
                        assert!(text(1 + top).contains('选'));
                        if height == 9 {
                            let label = match status {
                                Status::Pending => '预',
                                Status::Running => '进',
                                Status::Done => '实',
                                Status::Failed => '失',
                                Status::Skipped => '跳',
                            };
                            assert!(text(2 + top).contains(label));
                        }
                    } else {
                        assert!(!(2..height - 1).any(|i| text(i).contains('选')));
                    }
                    let selected = 2 + heading + (count - 1) * lines;
                    assert!(text(selected).contains('>'));
                    for (y, row) in rows.iter().enumerate().take(top).skip(2) {
                        for cell in &row[2..width - 2] {
                            let highlighted = if mono {
                                assert_eq!(cell.bg, Color::Reset);
                                cell.modifier.contains(Modifier::REVERSED)
                            } else {
                                cell.bg == RAIL
                            };
                            assert_eq!(highlighted, (selected..selected + lines).contains(&y));
                        }
                    }
                }
            }
        }
    }
}
