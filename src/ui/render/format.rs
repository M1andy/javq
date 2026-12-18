use super::*;
use chrono::{DateTime, Local};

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

// Use the same grapheme boundaries as Ratatui. In particular, a long path
// without whitespace must wrap without losing any characters or spaces.
pub(super) fn wrap(text: &str, width: u16) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for atom in Span::raw(clean(text)).styled_graphemes(Style::default()) {
        let n = atom.symbol.width();
        if used > 0 && used + n > width as usize {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push_str(atom.symbol);
        used += n;
    }
    lines.push(line);
    lines
}

pub(super) fn size_label(bytes: Option<u64>) -> String {
    match bytes {
        None => "未知".into(),
        Some(0) => "0 B".into(),
        Some(bytes) => list::size(bytes),
    }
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
