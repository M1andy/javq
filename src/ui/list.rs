use super::*;
const SEP: &str = " │ ";

pub(super) fn size(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1000. || unit == "TB" {
            return format!("{v:.1} {unit}");
        }
        v /= 1000.;
    }
    unreachable!()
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
    let width = if io::stdout().is_terminal() {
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
        "SELECT id,status,progress,attempts,COALESCE(src_size,0),src_path FROM jobs
         WHERE (?1 IS NULL OR status=?1) ORDER BY {order} LIMIT ?2",
    ))?;
    let mut rows = stmt.query(params![status, limit])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        let state: String = r.get(1)?;
        let pct = match state.as_str() {
            "done" => "100%".to_string(),
            "pending" | "running" => format!("{:.0}%", r.get::<_, f64>(2)?),
            _ => "-".into(),
        };
        let mut prefix = format!("{:<5}{SEP}{:7}{SEP}", r.get::<_, i64>(0)?, state);
        if width >= 36 {
            prefix += &format!("{pct:>5}{SEP}");
        }
        if width >= 56 {
            prefix += &format!("{:4}{SEP}{:>10}{SEP}", r.get::<_, u32>(3)?, size(r.get(4)?));
        }
        if count == 0 {
            let (header, rule) = list_heading(width);
            println!("{header}\n{rule}");
        }
        println!(
            "{}{}",
            prefix,
            clip(
                &clean(&r.get::<_, String>(5)?),
                width.saturating_sub(prefix.width())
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
        for (width, expected) in [(26, 2), (36, 3), (56, 5), (106, 5)] {
            let (heading, rule) = list_heading(width);
            assert_eq!(rule.width(), width);
            assert_eq!(heading.matches('│').count(), expected);
            for (i, _) in heading.match_indices('│') {
                assert_eq!(rule.chars().nth(heading[..i].width()), Some('┼'));
            }
        }
    }
}
