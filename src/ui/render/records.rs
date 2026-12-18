use super::*;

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
        let narrow = area.width < 46;
        let idw = (self.summary.max_id.to_string().len() + 1).max(5);
        let head = if area.width >= 24 { "序号 " } else { "" };
        let namew = 12.min((area.width as usize).saturating_sub(2 + head.width() + idw + 3));
        let mut lines = area.rows();
        for (i, row) in page.rows.iter().enumerate() {
            let Some(r) = lines.next() else { break };
            let selected = focused && page.offset + i == page.selected;
            let mark = if selected { "> " } else { "  " };
            let id = format!("#{}", row.id);
            let name = ellipsis(&number(&row.src), namew);
            let mut line = Line::from(vec![
                mark.fg(YELLOW),
                format!("{head}{id:>idw$}").fg(FG),
                " │ ".fg(EDGE),
                name.clone().fg(FG),
            ]);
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
            if narrow {
                f.render_widget(line, r);
                let Some(next) = lines.next() else { break };
                f.render_widget(
                    format!(
                        "{note}{}",
                        ellipsis(path, (area.width as usize).saturating_sub(note.width()))
                    )
                    .fg(FG),
                    next,
                );
            } else {
                line.push_span(
                    format!("{} │ ", " ".repeat(namew.saturating_sub(name.width()))).fg(EDGE),
                );
                line.push_span(note.fg(ORANGE));
                line.push_span(
                    ellipsis(path, (area.width as usize).saturating_sub(line.width())).fg(FG),
                );
                f.render_widget(line, r);
            }
        }
    }
    pub(super) fn records(&self, f: &mut Frame, body: Rect) {
        let wide = body.width >= 90 && body.height >= 22;
        let (a, b) = split(body, body.height - if wide { 9 } else { 0 });
        let title = format!(
            "{} · {}  {} / {}",
            self.status.label(),
            self.scope(),
            if self.page.total == 0 {
                0
            } else {
                self.page.selected + 1
            },
            self.page.total
        );
        let area = panel(f, a, &title, true, color(self.status));
        self.rows(f, area, &self.page, self.status, self.session, true);
        if wide {
            let area = panel(f, b, "选中任务", false, LABEL);
            let text = self.item();
            for (line, r) in text.lines().zip(area.rows()) {
                f.render_widget(ellipsis(line, area.width as usize), r);
            }
        }
    }
}
