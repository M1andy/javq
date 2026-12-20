use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use regex::Regex;
use rusqlite::Connection;

use crate::text::clean;

static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:install(?:ation|ing)?|verif(?:y|ying|ied|ication)|check(?:ing|ed)?|download(?:ing)?|extract(?:ing)?|unpack(?:ing)?|speed\s+test|error|exception|traceback|failed|failure|fatal|invalid|missing|warning|warn|denied)\b").unwrap()
});
static TQDM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([a-zA-Z][^:|]{0,99}?):\s*(\d{1,3}(?:\.\d+)?)\s*%\|").unwrap());
static COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\|\s*([\d,]+)\s*/\s*([\d,]+)(?:\s|\[|$)").unwrap());
static PERCENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d.])(\d{1,3}(?:\.\d+)?)\s*%").unwrap());
static HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:progress|processing|restoring|restoration|denois\w*|encod\w*|compos\w*|scan(?:ning)?|frames?|steps?)\b").unwrap()
});

const STAGES: [&str; 6] = [
    "Mosaic scan",
    "Processing video",
    "LTX 1/4 scan",
    "LTX 2/4 encode",
    "LTX 3/4 denoise",
    "LTX 4/4 compose",
];
const WEIGHTS: [f64; 6] = [0.01, 0.02, 0.0485, 0.1067, 0.6499, 0.1649];

struct Parsed {
    stage: String,
    pct: f64,
    is_bar: bool,
}

fn parse(s: &str) -> Option<Parsed> {
    if !s.contains('%') || SKIP.is_match(s) {
        return None;
    }
    let (label, pct, is_bar) = if let Some(m) = TQDM.captures(s) {
        let mut p = m[2].parse::<f64>().ok()?;
        if p > 100. {
            return None;
        }
        if let Some(c) = COUNT.captures(&s[m.get(0)?.end()..]) {
            let total = c[2].replace(',', "").parse::<f64>().ok()?;
            if total > 0. {
                p = (c[1].replace(',', "").parse::<f64>().ok()? * 100. / total).min(100.);
            }
        }
        (m.get(1)?.as_str(), p, true)
    } else {
        if !HINT.is_match(s) {
            return None;
        }
        let m = PERCENT.captures(s)?;
        (&s[..m.get(1)?.start()], m[1].parse().ok()?, false)
    };
    if !(0.0..=100.).contains(&pct) {
        return None;
    }
    let name = label
        .trim_matches([' ', ':', '-', '|', '[', ']', '(', ')'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = STAGES
        .iter()
        .find(|n| n.eq_ignore_ascii_case(&name))
        .copied()
        .unwrap_or(if name.is_empty() { "处理中" } else { &name });
    Some(Parsed {
        stage: name.chars().take(80).collect(),
        pct,
        is_bar,
    })
}

#[derive(Default, Clone)]
pub struct Progress {
    pub pct: f64,
    pub stage: Option<String>,
    pub stage_pct: f64,
    pub last: String,
}

#[derive(Default)]
pub struct Tracker {
    learned: [f64; 6],
    profile: Vec<(String, f64)>,
    pub state: Progress,
    started: Option<Instant>,
    timings: BTreeMap<String, f64>,
    recent: VecDeque<Arc<str>>,
    video: String,
    tail_bar: Option<String>,
    bytes: usize,
    total: usize,
    pub truncated: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Lines {
    pub first: usize,
    pub total: usize,
    pub rows: Vec<Arc<str>>,
    pub expired: bool,
}

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 2 * 1024 * 1024;

impl Tracker {
    // Only carry over the bounded display log. Reset stage, timing and
    // line folding even if consecutive attempts have identical filenames.
    pub fn start_video(&mut self, src: &str, previous: Option<&mut Self>) {
        self.video = clean(&crate::data::number(src));
        if let Some(previous) = previous {
            self.recent = std::mem::take(&mut previous.recent);
            self.bytes = std::mem::take(&mut previous.bytes);
            self.total = std::mem::take(&mut previous.total);
        }
    }

    pub fn oldest(&self) -> usize {
        self.total - self.recent.len()
    }

    /// 行号从 0 开始，淘汰旧行时不改变其余行的编号。
    pub fn lines(&self, anchor: Option<usize>, limit: usize) -> Lines {
        let oldest = self.oldest();
        let tail = self.total.saturating_sub(limit).max(oldest);
        let first = anchor
            .unwrap_or(tail)
            .max(oldest)
            .min(self.total.saturating_sub(1));
        Lines {
            first,
            total: self.total,
            rows: self
                .recent
                .iter()
                .skip(first - oldest)
                .take(limit)
                .cloned()
                .collect(),
            expired: anchor.is_some_and(|line| line < oldest),
        }
    }

    pub fn new(db: &Connection) -> rusqlite::Result<Self> {
        let mut tracker = Self::default();
        let mut stmt = db.prepare(
            "SELECT stage_timings FROM jobs WHERE status='done' AND stage_timings!=''
             ORDER BY COALESCE(finished_at,started_at,0) DESC,id DESC LIMIT 20",
        )?;
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let Ok(data) = serde_json::from_str::<serde_json::Value>(&row?) else {
                continue;
            };
            let values = STAGES.map(|s| data[s].as_f64().filter(|v| *v > 0.).unwrap_or_default());
            if values.iter().filter(|v| **v > 0.).count() >= 2 {
                for (sum, v) in tracker.learned.iter_mut().zip(values) {
                    *sum += v;
                }
            }
        }
        Ok(tracker)
    }

    fn choose(&mut self, stage: &str) {
        let Some(index) = STAGES.iter().position(|s| *s == stage) else {
            self.profile.push((stage.into(), 1.));
            return;
        };
        let start = if index < 2 { 0 } else { 2 };
        let observed: f64 = (start..6)
            .filter(|&i| self.learned[i] > 0.)
            .map(|i| WEIGHTS[i])
            .sum();
        let scale = if observed > 0. {
            self.learned[start..].iter().sum::<f64>() / observed
        } else {
            1.
        };
        let weights: [f64; 6] = std::array::from_fn(|i| {
            if self.learned[i] > 0. {
                self.learned[i]
            } else {
                WEIGHTS[i] * scale
            }
        });
        let total = weights[start..].iter().sum::<f64>();
        self.profile = (start..6)
            .map(|i| (STAGES[i].into(), weights[i] / total))
            .collect();
    }

    pub fn finish(&mut self) {
        if let (Some(name), Some(t)) = (&self.state.stage, self.started.take()) {
            *self.timings.entry(name.clone()).or_default() += t.elapsed().as_secs_f64();
        }
    }

    pub fn timings(&self) -> Option<String> {
        (!self.timings.is_empty()).then(|| serde_json::json!(self.timings).to_string())
    }

    fn observe(&mut self, line: &str, continuation: bool) {
        if line.is_empty() {
            return;
        }
        let parsed = parse(line);
        // Speed tests share one display line across all four passes. They
        // remain excluded from file progress, stage timing and ETA.
        let bar = if continuation {
            None
        } else if line.starts_with("LTX speed test") && TQDM.is_match(line) {
            Some("LTX speed test")
        } else {
            parsed
                .as_ref()
                .filter(|p| p.is_bar)
                .map(|p| p.stage.as_str())
        };
        if bar.is_some() && bar == self.tail_bar.as_deref() {
            self.bytes -= self.recent.pop_back().unwrap().len();
        } else {
            self.total += 1;
        }
        self.tail_bar = bar.map(str::to_owned);
        let display: Arc<str> = if bar.is_some() && !self.video.is_empty() {
            format!("{} | {line}", self.video).into()
        } else {
            line.into()
        };
        self.bytes += display.len();
        self.recent.push_back(display);
        while self.recent.len() > MAX_LINES || self.bytes > MAX_BYTES {
            self.bytes -= self.recent.pop_front().unwrap().len();
        }
        // 超长逻辑行会被分段展示，错误摘要仍保留整行末尾 200 个字符。
        let suffix;
        let last = if continuation && line.chars().take(200).count() < 200 {
            suffix = format!("{}{line}", self.state.last);
            &suffix
        } else {
            line
        };
        let start = last.char_indices().rev().nth(199).map_or(0, |p| p.0);
        self.truncated = continuation || start != 0;
        self.state.last = last[start..].into();
        let Some(Parsed { stage, pct, .. }) = parsed else {
            return;
        };
        if self.profile.is_empty() {
            self.choose(&stage)
        }
        let idx = self
            .profile
            .iter()
            .position(|(s, _)| s == &stage)
            .unwrap_or_else(|| {
                for (_, w) in &mut self.profile {
                    *w *= 0.95;
                }
                self.profile.push((stage.clone(), 0.05));
                self.profile.len() - 1
            });
        if self.state.stage.as_ref() != Some(&stage) {
            self.finish();
            self.started = Some(Instant::now());
            self.state.stage = Some(stage);
            self.state.stage_pct = pct;
        } else {
            self.state.stage_pct = self.state.stage_pct.max(pct);
        }
        let before: f64 = self.profile[..idx].iter().map(|p| p.1).sum();
        self.state.pct = self
            .state
            .pct
            .max((100. * before + self.state.stage_pct * self.profile[idx].1).min(100.));
    }
}

/// 实时和历史共用行边界。超长行分片时保留 UTF-8 续字节，偏移量指向原始文件。
#[derive(Default)]
pub(crate) struct Splitter {
    line: Vec<u8>,
    offset: u64,
    continuation: bool,
}

impl Splitter {
    pub fn feed(&mut self, chunk: &[u8], mut emit: impl FnMut(u64, &[u8], bool)) {
        for &byte in chunk {
            let newline = matches!(byte, b'\r' | b'\n');
            if newline
                || (self.line.len() >= 65536 && (byte & 0xc0 != 0x80 || self.line.len() >= 65540))
            {
                self.flush(&mut emit);
                self.continuation = !newline;
            }
            if !newline {
                self.line.push(byte);
            }
            self.offset += 1;
        }
        if chunk.is_empty() {
            self.flush(&mut emit);
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(u64, &[u8], bool)) {
        if !self.line.is_empty() {
            emit(
                self.offset - self.line.len() as u64,
                &self.line,
                self.continuation,
            );
            self.line.clear();
        }
    }
}

/// 原始字节直接写日志。清理、写入和读取时均不持有进度锁。
pub fn pump(mut pipe: impl Read, mut log: impl Write, tracker: &Mutex<Tracker>) -> io::Result<()> {
    let mut chunk = [0; 16384];
    let mut splitter = Splitter::default();
    loop {
        let n = pipe.read(&mut chunk)?;
        log.write_all(&chunk[..n])?;
        splitter.feed(&chunk[..n], |_, bytes, continuation| {
            let text = clean(&String::from_utf8_lossy(bytes));
            tracker.lock().unwrap().observe(text.trim(), continuation);
        });
        if n == 0 {
            return log.flush();
        }
    }
}

pub fn tail(id: i64, count: usize) -> io::Result<String> {
    let mut file = File::open(format!("logs/{id}.log"))?;
    let mut pos = file.seek(SeekFrom::End(0))?;
    let mut chunks = Vec::new();
    let mut breaks = 0;
    let mut next_lf = false;
    while count > 0 && pos > 0 && breaks <= count {
        let n = pos.min(32768);
        pos -= n;
        file.seek(SeekFrom::Start(pos))?;
        let mut buf = vec![0; n as usize];
        file.read_exact(&mut buf)?;
        for &b in buf.iter().rev() {
            if b == b'\n' || (b == b'\r' && !next_lf) {
                breaks += 1;
            }
            next_lf = b == b'\n';
        }
        chunks.push(buf);
    }
    chunks.reverse();
    let content = String::from_utf8_lossy(&chunks.concat())
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = content
        .lines()
        .rev()
        .take(count)
        .map(|l| clean(l).trim_end().to_owned())
        .collect::<Vec<_>>();
    lines.reverse();
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use rusqlite::Connection;

    use super::{parse, pump, Tracker};

    #[test]
    fn test_progress_learn_from_history() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        for (id, history) in [
            "invalid",
            r#"{"LTX 1/4 scan":2000}"#,
            r#"{"LTX 1/4 scan":1,"LTX 2/4 encode":1,"LTX 3/4 denoise":7,"LTX 4/4 compose":1}"#,
        ]
        .iter()
        .enumerate()
        {
            db.execute(
                "INSERT INTO jobs(src_path,src_key,status,stage_timings) VALUES(?1,?1,'done',?2)",
                rusqlite::params![id, history],
            )?;
        }
        let mut t = Tracker::new(&db)?;
        t.observe("LTX 3/4 denoise: 50%|", false);
        assert!((t.state.pct - 55.).abs() < 0.001);
        Ok(())
    }

    #[test]
    fn test_progress_frames() {
        let mut tracker = Tracker::default();
        for s in [
            "speed test: 100%|",
            "checked 100%",
            "fatal: restoring failed 100%",
            "unrelated 30%",
        ] {
            assert!(parse(s).is_none());
        }
        assert_eq!(parse("Restoring video 37%").unwrap().pct, 37.);
        for (line, expected) in [
            ("LTX 1/4 scan: 50%|", 2.5),
            ("LTX 2/4 encode: 100%|", 16.),
            ("LTX 3/4 denoise: 0%|#| 50/100", 49.5),
            ("LTX 3/4 denoise: 40%|", 49.5),
        ] {
            tracker.observe(line, false);
            assert!((tracker.state.pct - expected).abs() < 1e-6);
        }
        let raw =
            b"Mosaic scan: 100%|\rProcessing video: 100%|\n\x1b[ALTX 3/4 denoise: 0%| | 1/100";
        let state = Mutex::new(Tracker::default());
        let mut log = vec![];
        pump(&raw[..], &mut log, &state).unwrap();
        assert_eq!(log, raw);
        assert!((state.lock().unwrap().state.pct - 19.1699).abs() < 1e-6);
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn speed_test_and_video_boundaries() -> io::Result<()> {
        let raw = concat!(
            "\rLTX speed test 1/4 scan:   0%|          | 0/209 [00:00<?, ?frame/s]\x1b[A",
            "\rLTX speed test 1/4 scan:   2%|▏         | 4/209 [00:03<02:35,  1.31frame/s]",
            "\rLTX speed test 2/4 encode: 100%|#| 209/209",
            "\rLTX speed test 3/4 denoise: 100%|#| 209/209",
            "\rLTX speed test 4/4 compose: 100%|██████████| 209/209 [00:54<00:00,  3.87frame/s]\n",
        );
        let mut first = Tracker::default();
        first.start_video("dass-123-C.mp4", None);
        let tracker = Mutex::new(first);
        let mut saved = Vec::new();
        pump(raw.as_bytes(), &mut saved, &tracker)?;
        let mut first = tracker.into_inner().unwrap();
        assert_eq!(saved, raw.as_bytes());
        assert_eq!(first.total, 1);
        assert!(first.recent[0].contains("speed test 4/4 compose"));
        assert!(first.state.stage.is_none() && first.timings().is_none());
        assert_eq!(first.state.pct, 0.);
        first.observe("LTX 1/4 scan: 100%|", false);
        let mut next = Tracker::default();
        next.start_video("ABC-002.mkv", Some(&mut first));
        next.observe("LTX 1/4 scan: 0%|", false);
        next.observe("LTX 1/4 scan: 50%|", false);
        assert_eq!(next.total, 3);
        assert_eq!(&*next.recent[1], "DASS-123 | LTX 1/4 scan: 100%|");
        assert_eq!(&*next.recent[2], "ABC-002 | LTX 1/4 scan: 50%|");
        assert_eq!(next.state.stage.as_deref(), Some("LTX 1/4 scan"));
        assert_eq!(next.state.last, "LTX 1/4 scan: 50%|");
        assert!((next.state.pct - 2.5).abs() < 1e-6);
        Ok(())
    }

    #[test]
    fn live_progress_updates_in_place() -> io::Result<()> {
        let raw = "LTX 3/4 denoise: 11%|\rLTX 3/4 denoise: 12%|";
        let tracker = Mutex::new(Tracker::default());
        let mut saved = vec![];
        pump(raw.as_bytes(), &mut saved, &tracker)?;
        assert_eq!(saved, raw.as_bytes());
        let t = tracker.into_inner().unwrap();
        let page = t.lines(None, 12);
        assert_eq!(page.rows.len(), 1, "{:?}", page.rows);
        assert!(page.rows[0].contains("12%"));
        assert_eq!(page.total, 1);
        assert_eq!(t.bytes, page.rows[0].len());
        assert_eq!(t.oldest(), 0);
        Ok(())
    }

    #[test]
    fn progress_keeps_stage_changes_and_intervening_logs() -> io::Result<()> {
        let raw = concat!(
            "LTX 2/4 encode: 100%|\r\n",
            "\rLTX 3/4 denoise:  11%|▉         | 1897/16880 [00:46<10:50, 23.04step/s, run 4:42:05 left]",
            "\rLTX 3/4 denoise:  12%|█▏        | 2084/16880 [02:48<2:08:56, 1.91step/s, run 4:47:57 left]",
            "\r\nwarning: retry\nLTX 3/4 denoise: 12%|#| 2090/16880\r",
            "LTX 3/4 denoise: 12%|#| 2100/16880\n",
            "Processing video 50%\nProcessing video 51%\n",
        );
        let tracker = Mutex::new(Tracker::default());
        let mut saved = vec![];
        pump(raw.as_bytes(), &mut saved, &tracker)?;
        assert_eq!(saved, raw.as_bytes());
        let t = tracker.into_inner().unwrap();
        let page = t.lines(Some(0), 12);
        assert_eq!(page.total, 6);
        assert!(page.rows[0].contains("encode"));
        assert!(page.rows[1].contains("2084/16880"));
        assert_eq!(&*page.rows[2], "warning: retry");
        assert!(page.rows[3].contains("2100/16880"));
        assert_eq!(&*page.rows[4], "Processing video 50%");
        assert_eq!(&*page.rows[5], "Processing video 51%");
        assert_eq!(t.bytes, page.rows.iter().map(|r| r.len()).sum::<usize>());
        Ok(())
    }

    #[test]
    fn bounded_and_anchored() -> io::Result<()> {
        let raw = format!(
            "一\r二\r\n\x1b[32m三\n{}中文\n标记{}",
            "x".repeat(65535),
            "结".repeat(300)
        );
        let t = Mutex::new(Tracker::default());
        let mut saved = vec![];
        pump(raw.as_bytes(), &mut saved, &t)?;
        assert_eq!(saved, raw.as_bytes());
        let mut t = t.into_inner().unwrap();
        let lines = t.lines(Some(0), 20);
        assert_eq!(
            lines.rows[..3]
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<&str>>(),
            ["一", "二", "三"]
        );
        assert!(lines
            .rows
            .iter()
            .map(|s| s.as_ref())
            .collect::<String>()
            .contains("中文"));
        assert!(t.truncated);
        assert_eq!(t.state.last, "结".repeat(200));
        for i in 0..3000 {
            t.observe(&format!("row {i}"), false)
        }
        let page = t.lines(Some(0), 2);
        assert!(page.expired);
        assert_eq!(&*page.rows[0], "row 1000");
        let fixed = t.total - 20;
        assert_eq!(t.lines(Some(fixed), 39).first, fixed);
        assert!(Arc::ptr_eq(&page.rows[0], &t.recent[0]));
        let anchor = t.lines(Some(page.first + 4), 5);
        t.observe("new", false);
        assert_eq!(anchor.rows, t.lines(Some(anchor.first), 5).rows);
        for _ in 0..50 {
            t.observe(&"a".repeat(65536), false)
        }
        assert!(t.bytes <= MAX_BYTES && t.recent.len() <= MAX_LINES);
        Ok(())
    }
}
