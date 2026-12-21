use super::*;

impl Data {
    // Search the same ordered scope as page(), without probing the filesystem
    // or materializing every job. A sole match may wrap back to itself.
    pub fn search(
        &self,
        db: &Connection,
        status: Status,
        session: bool,
        page: &Page,
        query: &str,
        backwards: bool,
    ) -> Result<Option<usize>> {
        let needle = query.to_lowercase();
        let matches = |id: i64, src: &str, out: Option<&str>| {
            src.to_lowercase().contains(&needle)
                || out.is_some_and(|s| s.to_lowercase().contains(&needle))
                || format!("#{id}").contains(&needle)
        };
        let mut best = None;
        let mut consider = |index: usize| {
            let (from, to) = if backwards {
                (index, page.selected)
            } else {
                (page.selected, index)
            };
            let distance = if to > from {
                to - from
            } else {
                page.total - from + to
            };
            if best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, index));
            }
            distance == 1
        };
        if let Some(rows) = self.session_rows(status, session) {
            for (i, row) in rows.iter().enumerate() {
                if matches(row.id, &row.src, row.out.as_deref()) && consider(i) {
                    break;
                }
            }
        } else {
            let mut stmt = db.prepare(&format!(
                "SELECT id,src_path,out_path FROM jobs WHERE status=? ORDER BY {} LIMIT ?",
                status.order()
            ))?;
            let mut rows = stmt.query(params![status.key(), page.total])?;
            let mut i = 0;
            while let Some(row) = rows.next()? {
                let src: String = row.get(1)?;
                let out: Option<String> = row.get(2)?;
                if matches(row.get(0)?, &src, out.as_deref()) && consider(i) {
                    break;
                }
                i += 1;
            }
        }
        Ok(best.map(|(_, index)| index))
    }
}
