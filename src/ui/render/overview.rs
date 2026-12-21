use super::*;
use Panel::*;

impl View {
    fn fixed(&self, height: u16) -> (bool, bool) {
        let queue = height >= 10 || self.focus == Queue;
        let states =
            height.saturating_sub(if queue { 3 } else { 0 }) >= 7 || matches!(self.focus, State(_));
        (queue, states)
    }
    pub(in crate::ui) fn visible_lines(&self, target: Panel) -> usize {
        let height = (self.height as u16).saturating_sub(2);
        let (queue, states) = self.fixed(height);
        let body = Rect::new(
            0,
            0,
            self.width as u16,
            height.saturating_sub(3 * (queue as u16 + states as u16)),
        );
        self.overview_panels(body)
            .iter()
            .find(|(p, _)| *p == target)
            .map_or(0, |(_, h)| {
                let lines = (*h).min(body.height).saturating_sub(2) as usize;
                if matches!(target, Recent(_)) {
                    let stride = row_height(self.width.saturating_sub(4));
                    (lines - heading_height(lines, stride)) / stride
                } else {
                    lines
                }
            })
    }
    fn overview_panels(&self, rect: Rect) -> Vec<(Panel, u16)> {
        if rect.height < 3 {
            return vec![];
        }
        let mut items = self
            .panels()
            .into_iter()
            .filter(|p| !matches!(p, Queue | State(_)))
            .map(|p| (p, p.heights(rect.width, &self.recent).0))
            .collect::<Vec<_>>();
        // Drop the inner clock borders if that fits all four recent panels.
        let required: usize = items.iter().map(|(_, h)| *h as usize).sum();
        if rect.width >= 60 && matches!(required.saturating_sub(rect.height as usize), 1 | 2) {
            if let Some((_, h)) = items.iter_mut().find(|(p, _)| *p == Progress) {
                *h -= 2;
            }
        }
        let active = items
            .iter()
            .position(|(p, _)| *p == self.focus)
            .unwrap_or(0);
        let mut first = active;
        let mut last = active;
        let mut left = rect.height.saturating_sub(items[active].1);
        // Keep the entire focused panel in view before spending space on previews.
        while first > 0 && items[first - 1].1 <= left {
            first -= 1;
            left -= items[first].1
        }
        while last + 1 < items.len() && items[last + 1].1 <= left {
            last += 1;
            left -= items[last].1
        }
        for target in [
            Recent(Status::Pending),
            Live,
            Recent(Status::Done),
            Live,
            Recent(Status::Pending),
            Recent(Status::Failed),
            Recent(Status::Skipped),
        ] {
            if left == 0 {
                break;
            }
            if let Some((_, h)) = items[first..=last].iter_mut().find(|(p, _)| *p == target) {
                let step = if matches!(target, Recent(_)) {
                    row_height(rect.width.saturating_sub(4) as usize) as u16
                } else {
                    1
                };
                let (min, ideal) = target.heights(rect.width, &self.recent);
                if let Recent(s) = target {
                    if self
                        .recent
                        .get(&s)
                        .is_none_or(|p| p.rows.len() <= 1 + ((*h - min) / step) as usize)
                    {
                        continue;
                    }
                }
                if *h < ideal && left >= step {
                    *h += step;
                    left -= step
                }
            }
        }
        if let Some((_, h)) = items[first..=last]
            .iter_mut()
            .find(|(item, _)| *item == Live)
        {
            *h += left;
        }

        items.drain(first..=last).collect()
    }
    pub(super) fn overview(&self, f: &mut Frame, mut rect: Rect) {
        let (n, total) = self.totals();
        let (queue, states) = self.fixed(rect.height);
        if queue {
            let (a, rest) = split(rect, 3);
            rect = rest;
            let title = if total == 0 {
                "已完成队列 · 全库 0 / 0 · 暂无任务".into()
            } else {
                format!("已完成队列 · 全库 {n} / {total}")
            };
            let r = panel(f, a, &title, self.focus == Queue, LABEL);
            bar(
                f,
                r,
                (total > 0).then(|| 100. * n as f64 / total as f64),
                GREEN,
            );
        }
        if states {
            let (a, rest) = split(rect, 3);
            rect = rest;
            let s = &self.summary;
            let counts = [s.pending, s.running, s.done, s.failed, s.skipped];
            let col = if let State(st) = self.focus {
                Status::ALL.iter().position(|s| *s == st).unwrap()
            } else {
                self.state_col
            };
            let labels = std::array::from_fn::<_, 5, _>(|i| {
                format!("{} {}", Status::ALL[i].label(), counts[i])
            });
            let wide = labels
                .iter()
                .all(|label| label.width() + 3 <= a.width as usize / labels.len());
            for (i, status) in Status::ALL.into_iter().enumerate() {
                if !wide && i != col {
                    continue;
                }
                let mut block = a;
                if wide {
                    block.x += (i * a.width as usize / 5) as u16;
                    block.width = a.x + ((i + 1) * a.width as usize / 5) as u16 - block.x;
                }
                let focus = self.focus == State(status);
                let style = if focus { YELLOW } else { EDGE };
                let b = Block::bordered().border_style(style).border_type(if focus {
                    BorderType::Thick
                } else {
                    BorderType::Plain
                });
                let r = b.inner(block);
                f.render_widget(b, block);
                let mut line = Line::default();
                if focus {
                    line.push_span("▶".fg(YELLOW))
                }
                line.push_span(labels[i].as_str().fg(color(status)).bold());
                f.render_widget(line.centered(), r);
            }
        }
        for (p, h) in self.overview_panels(rect) {
            let (block, rest) = split(rect, h);
            rect = rest;
            let title = if let (Command, Some(c)) = (p, &self.current) {
                format!("操作命令 · {} / {}", self.arg + 1, c.args.len())
            } else {
                p.title().into()
            };
            let r = panel(
                f,
                block,
                &title,
                p == self.focus,
                if let Recent(s) = p { color(s) } else { LABEL },
            );
            if let Recent(s) = p {
                if let Some(page) = self.recent.get(&s) {
                    self.rows(f, r, page, s, true, self.focus == p)
                }
                continue;
            }
            #[cfg(test)]
            if let ReadOnly(_, value) = p {
                f.render_widget(value, r);
                continue;
            }
            let Some(c) = &self.current else {
                f.render_widget("等待任务".fg(LABEL), r);
                continue;
            };
            let row = &c.row;
            match p {
                File => current_file(f, r, row, &self.summary, self.now),
                Progress => {
                    let (top, times) = split(r, 1);
                    bar(f, top, Some(row.progress.pct), CYAN);
                    clocks(f, times, row, &self.summary, self.now);
                }
                Input | Output => {
                    let value = if p == Input {
                        &row.src
                    } else {
                        row.out.as_deref().unwrap_or("未记录")
                    };
                    f.render_widget(ellipsis(value, r.width as usize), r);
                }
                Command => command(f, r, &c.args, self.arg, self.mono),
                Live => {
                    let i = if self.following {
                        self.live.rows.len().saturating_sub(r.height as usize)
                    } else {
                        0
                    };
                    for (line, a) in self.live.rows[i..].iter().zip(r.rows()) {
                        // Keep the video, stage and percentage intact before
                        // shortening a long tqdm bar and its timing suffix.
                        let w = r.width as usize;
                        let summary = line
                            .split_once("%|")
                            .filter(|(head, _)| head.contains(" | ") && head.width() + 2 < w)
                            .map(|(head, tail)| {
                                format!("{head}%|{}", ellipsis(tail, w - head.width() - 2))
                            })
                            .unwrap_or_else(|| ellipsis(line, w));
                        f.render_widget(summary, a)
                    }
                }
                _ => {}
            }
        }
    }
}
