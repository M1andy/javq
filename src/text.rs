use std::sync::LazyLock;

use ratatui::{style::Style, text::Span};
use regex::Regex;
use unicode_width::UnicodeWidthStr;

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|\x1b[ -/]*[^\[\]]|[\x00-\x1f\x7f-\x9f]").unwrap()
});

pub fn clean(s: &str) -> String {
    ANSI.replace_all(s, "").into_owned()
}

// Use the same grapheme boundaries as Ratatui. In particular, a long path
// without whitespace must wrap without losing any characters or spaces.
pub fn wrap(text: &str, width: u16) -> Vec<String> {
    let text = clean(text);
    if text.width() <= width as usize {
        return vec![text];
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for atom in Span::raw(text).styled_graphemes(Style::default()) {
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
