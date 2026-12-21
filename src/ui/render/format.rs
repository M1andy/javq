use super::*;
use chrono::{DateTime, Local};

impl View {
    pub(super) fn search_term(&self) -> String {
        if !matches!(self.screen, Screen::List | Screen::Item) {
            return String::new();
        }
        if let Some(editor) = &self.editor {
            if matches!(editor.mode, edit::Mode::Search { .. }) {
                return editor.text.trim().to_lowercase();
            }
        }
        self.last_search
            .as_ref()
            .map_or_else(String::new, |(q, _)| q.to_lowercase())
    }
}

// Search uses lowercase strings, whose byte offsets need not be valid in
// the original. Walk whole graphemes to keep accents and wide glyphs intact.
pub(super) fn highlighted(text: &str, needle: &str, width: usize) -> Line<'static> {
    if needle.is_empty() {
        return Line::from(ellipsis(text, width));
    }
    let text = clean(text);
    let folded = text.to_lowercase();
    let mut matches = folded.match_indices(needle).peekable();
    let Some(&(first, _)) = matches.peek() else {
        return Line::from(ellipsis(&text, width));
    };
    let mut line = Line::default();
    let mut offset = 0;
    let mut used = 0;
    let mut part = String::new();
    let mut active = false;
    let push = |line: &mut Line<'static>, part: String, hit| {
        if !part.is_empty() {
            line.push_span(if hit {
                part.fg(YELLOW).bold().underlined()
            } else {
                part.into()
            });
        }
    };
    let total = text.width();
    let mut skip = 0;
    if total > width {
        // Leave context on both sides when the first hit is in a long path.
        let context = width.saturating_sub(needle.width() + 2) / 2;
        skip = folded[..first]
            .width()
            .saturating_sub(context)
            .min(total - width + 1);
    }
    let mut pos = 0;
    for atom in Span::raw(text).styled_graphemes(Style::default()) {
        let end = offset
            + atom
                .symbol
                .chars()
                .flat_map(char::to_lowercase)
                .map(char::len_utf8)
                .sum::<usize>();
        let hit = matches.peek().is_some_and(|&(start, _)| start < end);
        while matches
            .peek()
            .is_some_and(|&(start, _)| start + needle.len() <= end)
        {
            matches.next();
        }
        offset = end;
        let n = atom.symbol.width();
        pos += n;
        if pos <= skip && end <= first {
            if used == 0 && width > needle.width() {
                line.push_span("…");
                used = 1;
            }
            continue;
        }
        if used + n > width || (used + n == width && pos < total && !hit) {
            if used < width {
                push(&mut line, std::mem::take(&mut part), active);
                line.push_span("…");
            }
            break;
        }
        if active != hit {
            push(&mut line, std::mem::take(&mut part), active);
            active = hit;
        }
        part.push_str(atom.symbol);
        used += n;
    }
    push(&mut line, part, active);
    line
}

pub(super) fn ellipsis(text: &str, width: usize) -> String {
    let text = clean(text);
    let total = text.width();
    if total <= width || width == 0 {
        return if width == 0 { String::new() } else { text };
    }
    let left = (width - 1) / 3;
    let right = width - 1 - left;
    let mut out = String::new();
    let mut pos = 0;
    let mut cut = false;
    for atom in Span::raw(text).styled_graphemes(Style::default()) {
        let n = atom.symbol.width();
        if pos + n <= left || pos >= total - right {
            out.push_str(atom.symbol);
        } else if !cut {
            out.push('…');
            cut = true;
        }
        pos += n;
    }
    out
}

pub(super) fn change_span(row: &Row) -> Option<Span<'static>> {
    let (text, smaller) = size_change(row.size, row.display_size(Status::Done))?;
    Some(text.fg(if smaller { GREEN } else { RED }))
}

pub(super) fn time(epoch: Option<f64>) -> String {
    epoch
        .filter(|v| v.is_finite() && *v >= 0.)
        .and_then(|v| DateTime::from_timestamp(v as i64, 0))
        .map(|t| {
            t.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "未记录".into())
}

pub(super) fn duration(seconds: Option<f64>) -> String {
    let Some(s) = seconds.filter(|v| v.is_finite() && *v >= 0. && *v < u64::MAX as f64) else {
        return "估算中".into();
    };
    let s = s as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

pub(super) fn eta(now: f64, left: Option<f64>) -> String {
    let t = time(left.filter(|s| *s >= 0.).map(|s| now + s));
    if t == "未记录" {
        "估算中".into()
    } else {
        t
    }
}

pub(super) fn elapsed(row: &Row, now: f64) -> Option<f64> {
    let now = row.finish.unwrap_or(now);
    row.start
        .filter(|s| s.is_finite() && *s >= 0. && *s <= now)
        .map(|s| now - s)
}

pub(super) fn remaining(row: &Row, summary: &Summary, now: f64) -> Option<f64> {
    if row.finish.is_some() {
        return None;
    }
    let pct = row.progress.pct.clamp(0., 100.);
    if pct > 1. {
        Some(elapsed(row, now)? * (100. - pct) / pct)
    } else {
        Some(summary.seconds_per_byte? * row.size.filter(|n| *n > 0)? as f64 * (1. - pct / 100.))
    }
}

pub(super) fn queue_left(summary: &Summary, current: Option<&Row>, now: f64) -> Option<f64> {
    let live = match summary.running {
        0 => 0.,
        1 => remaining(current?, summary, now)?,
        _ => return None,
    };
    if summary.pending == 0 {
        Some(live)
    } else if summary.unknown || summary.bytes <= 0. {
        None
    } else {
        Some(live + summary.seconds_per_byte? * summary.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clocks_and_width() {
        let summary = Summary {
            seconds_per_byte: Some(0.1),
            ..Default::default()
        };
        for size in [None, Some(0)] {
            let row = Row {
                size,
                ..Default::default()
            };
            assert_eq!(remaining(&row, &summary, 300.), None);
        }
        let ended = Row {
            start: Some(1.),
            finish: Some(61.),
            ..Default::default()
        };
        assert_eq!(elapsed(&ended, 9999.), Some(60.));
        assert_eq!(remaining(&ended, &summary, 9999.), None);
        assert_eq!(duration(Some(360000.)), "100:00:00");
        assert_eq!(eta(100., Some(f64::MAX)), "估算中");
        assert_eq!(size_label(None), "未知");
        assert_eq!(size_label(Some(0)), "0 B");
        let path = "中文e\u{301}".repeat(50) + ".mp4";
        let short = ellipsis(&path, 20);
        assert!(short.width() <= 20 && short.ends_with(".mp4"));
        assert_eq!(wrap(&path, 10).join(""), path);
    }
}
