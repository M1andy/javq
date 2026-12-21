use super::*;

type Binding = (&'static str, &'static str);

fn section(lines: &mut Vec<Line<'static>>, name: &str, bindings: &[Binding], width: usize) {
    if bindings.is_empty() {
        return;
    }
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    let rule = "─".repeat(width.saturating_sub(name.width() + 2));
    lines.push(Line::from(vec![
        format!("{name}  ").fg(CYAN).bold(),
        rule.fg(EDGE),
    ]));
    let key_width = bindings.iter().map(|(key, _)| key.width()).max().unwrap();
    for &(key, label) in bindings {
        let indent = (key_width + 3).min(width.saturating_sub(8));
        if key.width() + 1 > indent {
            lines.push(Line::from(key).fg(YELLOW).bold());
            lines.push(Line::from(label).fg(FG));
            continue;
        }
        let mut line = Line::from(vec![
            key.fg(YELLOW).bold(),
            " ".repeat(indent - key.width()).into(),
        ]);
        for (i, part) in wrap(label, (width - indent) as u16).into_iter().enumerate() {
            if i > 0 {
                lines.push(line);
                line = Line::from(" ".repeat(indent));
            }
            line.push_span(part.fg(FG));
        }
        lines.push(line);
    }
}

impl View {
    pub(super) fn help(&mut self, f: &mut Frame, body: Rect) {
        let parent = self.stack.last().map(|e| e.screen).unwrap_or_default();
        self.screen = parent;
        let hints = self.hints();
        let context = match parent {
            Screen::Overview => self.focus.title(),
            Screen::List | Screen::Item => self.status.label(),
            Screen::Detail(p) => p.title(),
            Screen::Disk => "失败日志",
            Screen::Help => "总览",
        };
        self.screen = Screen::Help;
        let area = panel(f, body, &format!("快捷键帮助 · {context}"), true, LABEL);
        let wide = area.width >= 72;
        let columns = if wide {
            boxes(area)
        } else {
            [area, Rect::default()]
        };
        let width = columns[0].width as usize;
        let mut local = Vec::new();
        let mut controls = Vec::new();
        for h in hints {
            match h.key {
                "" | "?" | "r" => {}
                "/\\" => local.extend([("/", "向下搜索"), ("\\", "向上搜索")]),
                _ if h.right => controls.push((h.key, h.label)),
                _ => local.push((h.key, h.label)),
            }
        }
        let mut left = Vec::new();
        let mut right = Vec::new();
        section(&mut left, "当前页面", &local, width);
        let mut navigation = vec![
            (
                "方向键",
                if parent == Screen::List {
                    "↑/← 上一项，↓/→ 下一项"
                } else {
                    "对应 h / j / k / l"
                },
            ),
            ("PgUp / PgDn", "上页 / 下页"),
            ("gg / Home", "到顶部"),
            (
                "G / End",
                if parent == Screen::Detail(Panel::Live) {
                    "恢复跟随"
                } else {
                    "到底部"
                },
            ),
            ("1 – 5", "直达全库各状态"),
        ];
        if parent == Screen::Overview {
            if !matches!(self.focus, Panel::State(_)) {
                navigation.push(("h/l", "状态栏内切换状态"));
            }
            navigation.push(("Tab / Shift+Tab", "遍历栏目"));
        }
        if self.end == End::Running
            && self.current.is_some()
            && !local.iter().any(|&(k, _)| k == "d")
        {
            navigation.push(("d / D", "当前路径与命令"));
        }
        section(&mut right, "导航", &navigation, width);
        if matches!(parent, Screen::Overview | Screen::List) {
            let mut list = vec![("Ctrl+D", "下一页"), ("Ctrl+U / Ctrl+P", "上一页")];
            if parent == Screen::Overview {
                list.extend([
                    ("v", "勾选或取消一项"),
                    ("Esc", "清空选择"),
                    ("/ 或 \\", "向下或向上搜索"),
                ]);
            }
            if !self.readonly
                && self.stopping.is_empty()
                && (parent == Screen::Overview || self.status == Status::Pending)
            {
                list.push(("Enter → j/k", "合并选中项并整体移动"));
                list.push(("调序中", "↑↓ 移动，可翻页或移到首尾"));
                list.push(("Enter", "确认调序并清空选择"));
                list.push(("Esc", "退出调序并保留选择"));
            }
            if parent == Screen::Overview && !self.readonly && self.stopping.is_empty() {
                list.extend([("s", "跳过待处理项"), ("u", "重新入队")]);
            }
            if !self.readonly && self.stopping.is_empty() {
                list.push(("h/l 或 ←/→", "在确认框中选择"));
            }
            section(&mut right, "列表操作", &list, width);
        }
        controls.extend([("r / R", "刷新"), ("? / F1", "打开或关闭帮助")]);
        section(&mut left, "工作台", &controls, width);
        if parent == Screen::Overview {
            section(
                &mut left,
                "全库列表",
                &[
                    ("1 / 2", "待处理 / 运行"),
                    ("3 / 4 / 5", "完成 / 失败 / 跳过"),
                ],
                width,
            );
        }
        if !wide {
            left.push(Line::default());
            left.append(&mut right);
        }
        self.max_scroll = left
            .len()
            .max(right.len())
            .saturating_sub(area.height as usize);
        self.scroll = self.scroll.min(self.max_scroll);
        for (col, lines) in columns.into_iter().zip([left, right]) {
            for (r, line) in col.rows().zip(lines.into_iter().skip(self.scroll)) {
                f.render_widget(line, r);
            }
        }
    }
}
