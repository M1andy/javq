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
        let height = row_height(area.width as usize) as u16;
        let idw = (self.summary.max_id.to_string().len() + 1).max(5);
        let pending = self.screen == Screen::List && status == Status::Pending;
        let position_width = page.total.to_string().len().max(2);
        let head_width = if pending {
            position_width + 3
        } else if area.width >= 24 {
            "序号 ".width()
        } else {
            0
        };
        let width = area.width as usize;
        // Align the path column across all recent panels.
        let show_change = status == Status::Done || self.screen == Screen::Overview;
        let size_width = if show_change { 19 } else { 9 };
        let reserved = if height == 1 { size_width + 6 } else { 0 };
        let namew = 12.min(width.saturating_sub(2 + head_width + idw + 3 + reserved));
        let mut remaining = area;
        for (i, row) in page.rows.iter().enumerate() {
            let (record, rest) = split(remaining, height);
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
            let id = format!("#{}", row.id);
            let name = ellipsis(&number(&row.src), namew);
            let mut line = Line::from(mark.fg(YELLOW));
            if pending {
                let position = page.offset + i + 1;
                let tint = if selected { YELLOW } else { CYAN };
                line.push_span(format!("{position:>position_width$}").fg(tint).bold());
                line.push_span(" │ ".fg(divider));
            } else if head_width > 0 {
                line.push_span("序号 ".fg(FG));
            }
            line.push_span(format!("{id:>idw$}").fg(FG));
            line.push_span(" │ ".fg(divider));
            line.push_span(name.clone().fg(FG));
            let path = match status {
                Status::Pending if session => row.preview.as_deref().unwrap_or(""),
                Status::Done => row.out.as_deref().unwrap_or("未记录"),
                _ => &row.src,
            };
            let note = if status == Status::Pending && session && !row.note.is_empty() {
                format!("{}  ", row.note)
            } else {
                String::new()
            };
            if height == 2 {
                f.render_widget(line, r);
                line = Line::default();
            } else {
                line.push_span(
                    format!("{} │ ", " ".repeat(namew.saturating_sub(name.width()))).fg(divider),
                );
            }
            let size = size_label(row.display_size(status));
            if height == 1 {
                line.push_span(" ".repeat(9usize.saturating_sub(size.width())));
            }
            line.push_span(size.fg(FG));
            if show_change {
                let change = if status == Status::Done {
                    change_span(row)
                } else {
                    None
                };
                if let Some(change) = change {
                    let gap = if height == 1 {
                        10usize.saturating_sub(change.width()).max(1)
                    } else {
                        1
                    };
                    line.push_span(" ".repeat(gap));
                    line.push_span(change);
                } else if height == 1 {
                    line.push_span(" ".repeat(10));
                }
            }
            if line.width() + 3 < width {
                line.push_span(" │ ".fg(divider));
                line.push_span(note.fg(ORANGE));
                line.push_span(ellipsis(path, width.saturating_sub(line.width())).fg(FG));
            }
            f.render_widget(line, if height == 2 { next } else { r });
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
            let text = match self.row() {
                Some(row) if area.height < 5 => compact_item(self.status, row),
                _ => self.item(),
            };
            for (line, r) in text.lines().zip(area.rows()) {
                f.render_widget(ellipsis(line, area.width as usize), r);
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
                let cells = &frame.buffer.content[2 * w..4 * w];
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
            let count = ((top - 2) / lines).max(1);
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
                    let selected = 2 + (count - 1) * lines;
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
