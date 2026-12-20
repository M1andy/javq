use super::*;
use crate::data::file_size;
const SEP: &str = " │ ";

pub(super) fn size_label(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "未知".into();
    };
    if bytes == 0 {
        return "0 B".into();
    }
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1000. || unit == "TB" {
            return format!("{v:.1} {unit}");
        }
        v /= 1000.;
    }
    unreachable!()
}

pub(super) fn size_change(input: Option<u64>, output: Option<u64>) -> Option<(String, bool)> {
    let input = input.filter(|&n| n > 0)?;
    let output = output?;
    let smaller = output < input;
    let sign = if smaller { '-' } else { '+' };
    let percent = output.abs_diff(input) as f64 * 100. / input as f64;
    Some((format!("{sign}{percent:.2}%"), smaller))
}

fn clip(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    if w == 0 {
        return String::new();
    }
    let mut left = (w - 1) / 3;
    let mut right = w - 1 - left;
    let head = s
        .chars()
        .take_while(|c| {
            let n = c.width().unwrap_or(0);
            if n > left {
                return false;
            }
            left -= n;
            true
        })
        .collect::<String>();
    let tail = s
        .chars()
        .rev()
        .take_while(|c| {
            let n = c.width().unwrap_or(0);
            if n > right {
                return false;
            }
            right -= n;
            true
        })
        .collect::<Vec<_>>();
    format!("{head}…{}", tail.into_iter().rev().collect::<String>())
}

pub fn list(db: &Connection, status: Option<String>, limit: i64) -> Result<()> {
    let terminal = io::stdout().is_terminal();
    let color = terminal && std::env::var_os("NO_COLOR").is_none();
    let width = if terminal {
        crossterm::terminal::size()?.0.min(140) as usize
    } else {
        106
    };
    let order = if status.as_deref() == Some("pending") {
        db::PENDING_ORDER
    } else {
        "id"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT id,status,progress,attempts,src_size,src_path,out_size,out_path FROM jobs
         WHERE (?1 IS NULL OR status=?1) ORDER BY {order} LIMIT ?2",
    ))?;
    let mut rows = stmt.query(params![status, limit])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        let state: String = r.get(1)?;
        let src: String = r.get(5)?;
        let pct = match state.as_str() {
            "done" => "100%".to_string(),
            "pending" | "running" => format!("{:.0}%", r.get::<_, f64>(2)?),
            _ => "-".into(),
        };
        let mut prefix = format!("{:<5}{SEP}{:7}{SEP}", r.get::<_, i64>(0)?, state);
        if width >= 36 {
            prefix += &format!("{pct:>5}{SEP}");
        }
        let mut change = String::new();
        let mut change_width = 0;
        if width >= 56 {
            let input = r.get(4)?;
            let bytes = if state == "done" {
                let path: Option<String> = r.get(7)?;
                r.get::<_, Option<u64>>(6)?
                    .or_else(|| path.and_then(file_size))
            } else {
                file_size(&src).or(input)
            };
            let label = size_label(bytes);
            let padding = " ".repeat(10usize.saturating_sub(label.width()));
            prefix += &format!("{:4}{SEP}{padding}{label}{SEP}", r.get::<_, u32>(3)?);
            if width >= 66 {
                let (value, smaller) = if state == "done" {
                    size_change(input, bytes).unwrap_or_default()
                } else {
                    Default::default()
                };
                change_width = value.width().max(9) + SEP.width();
                change = if color && !value.is_empty() {
                    let code = if smaller { 32 } else { 31 };
                    format!("\x1b[{code}m{value:>9}\x1b[0m{SEP}")
                } else {
                    format!("{value:>9}{SEP}")
                };
            }
        }
        if count == 0 {
            let (header, rule) = list_heading(width);
            println!("{header}\n{rule}");
        }
        println!(
            "{prefix}{change}{}",
            clip(
                &clean(&src),
                width.saturating_sub(prefix.width() + change_width)
            )
        );
        count += 1;
    }
    println!("共 {count} 条");
    Ok(())
}

fn list_heading(width: usize) -> (String, String) {
    let mut header = format!("ID   {SEP}状态   {SEP}");
    if width >= 36 {
        header += &format!(" 进度{SEP}");
    }
    if width >= 56 {
        header += &format!("次数{SEP}      大小{SEP}");
    }
    if width >= 66 {
        header += &format!(" 体积变化{SEP}");
    }
    let mut rule = header
        .split('│')
        .map(|column| "─".repeat(column.width()))
        .collect::<Vec<_>>()
        .join("┼");
    rule.push_str(&"─".repeat(width.saturating_sub(rule.width())));
    header.push_str("路径");
    (header, rule)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_ui_list_column_separators() {
        for (width, expected) in [(26, 2), (36, 3), (56, 5), (66, 6), (106, 6)] {
            let (heading, rule) = list_heading(width);
            assert_eq!(rule.width(), width);
            assert_eq!(heading.matches('│').count(), expected);
            for (i, _) in heading.match_indices('│') {
                assert_eq!(rule.chars().nth(heading[..i].width()), Some('┼'));
            }
        }
    }
}
