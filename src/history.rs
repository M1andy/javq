//! 日志按任务追加。只在后台定位某次尝试，并为它建立稀疏行索引。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::thread;

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Local};
use regex::Regex;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
};

use crate::progress::{Lines, Splitter};
use crate::text::wrap;

pub(crate) type FileId = (u32, u32, u32);

pub(crate) fn identity(file: &File) -> io::Result<FileId> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // 文件在调用期间保持打开，输出结构由本函数独占。
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

fn header(attempts: u32, start: f64) -> Option<String> {
    if !start.is_finite() {
        return None;
    }
    let time = DateTime::from_timestamp(start.floor() as i64, 0)?.with_timezone(&Local);
    Some(format!(
        "===== {} attempt {attempts} =====",
        time.format("%Y-%m-%d %H:%M:%S")
    ))
}

pub struct Mark {
    file: File,
    start: u64,
}

#[derive(Clone)]
pub struct Segment {
    file: FileId,
    start: u64,
    end: u64,
}

impl Mark {
    /// 在日志线程退出后，通过原句柄取得实际范围，不重新按路径找文件。
    pub fn finish(self) -> Option<Segment> {
        Some(Segment {
            file: identity(&self.file).ok()?,
            start: self.start,
            end: self.file.metadata().ok()?.len(),
        })
    }
}

pub fn open(id: i64, attempts: u32, start: f64) -> io::Result<(File, Mark)> {
    fs::create_dir_all("logs")?;
    append(Path::new(&format!("logs/{id}.log")), attempts, start)
}

fn append(path: &Path, attempts: u32, start: f64) -> io::Result<(File, Mark)> {
    let line = header(attempts, start).ok_or_else(|| io::Error::other("无效开始时间"))?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let mark = Mark {
        start: file.metadata()?.len() + 1,
        file: file.try_clone()?,
    };
    writeln!(file, "\n{line}")?;
    Ok((file, mark))
}

const STRIDE: usize = 128;
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^===== [0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} attempt [0-9]+ =====$",
    )
    .unwrap()
});

struct Index {
    path: PathBuf,
    file: FileId,
    // Byte offset and first screen row for each block of logical lines.
    offsets: Vec<(u64, usize)>,
    width: u16,
    total: usize,
    end: u64,
}

fn scan(
    file: &mut File,
    start: u64,
    end: u64,
    cancelled: &AtomicBool,
    mut visit: impl FnMut(u64, &[u8], bool),
    stop: impl Fn() -> bool,
) -> Result<()> {
    file.seek(SeekFrom::Start(start))?;
    let mut splitter = Splitter::default();
    let mut buf = [0; 32768];
    let mut left = end - start;
    while !cancelled.load(Ordering::Relaxed) && !stop() {
        let n = left.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        splitter.feed(&buf[..n], |offset, bytes, continued| {
            visit(start + offset, bytes, continued);
        });
        if n == 0 {
            break;
        }
        left -= n as u64;
    }
    Ok(())
}

fn read_file(path: &Path) -> Result<File> {
    File::open(path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            anyhow::anyhow!("日志文件不存在")
        } else {
            anyhow::anyhow!("无法读取日志文件 {err}")
        }
    })
}

impl Index {
    fn build(
        path: PathBuf,
        attempts: u32,
        start: Option<f64>,
        segment: Option<Segment>,
        width: u16,
        cancelled: &AtomicBool,
    ) -> Result<Self> {
        let expected = start
            .and_then(|s| header(attempts, s))
            .context("缺少有效开始时间，无法定位日志")?;
        let mut file = read_file(&path)?;
        let id = identity(&file)?;
        let len = file.metadata()?.len();
        let (begin, end) = if let Some(s) = &segment {
            ensure!(id == s.file, "本次日志文件已被替换");
            ensure!(len >= s.end && s.end > s.start, "本次日志已被截短");
            (s.start, s.end)
        } else {
            (0, len)
        };
        let mut index = Self {
            path,
            file: id,
            offsets: vec![],
            width,
            total: 0,
            end,
        };
        let mut matches = 0;
        let mut inside = false;
        let mut logical = 0usize;
        scan(
            &mut file,
            begin,
            end,
            cancelled,
            |offset, line, continuation| {
                if !continuation
                    && line.starts_with(b"===== ")
                    && line.len() < 80
                    && HEADER.is_match(&String::from_utf8_lossy(line))
                {
                    if inside {
                        index.end = offset;
                        inside = false;
                    }
                    if line == expected.as_bytes() && (segment.is_none() || offset == begin) {
                        matches += 1;
                        inside = true;
                    }
                }
                if inside && matches == 1 {
                    if logical.is_multiple_of(STRIDE) {
                        index.offsets.push((offset, index.total));
                    }
                    index.total += wrap(&String::from_utf8_lossy(line), width).len();
                    logical += 1;
                }
            },
            || false,
        )?;
        ensure!(matches != 0, "没有与此次尝试对应的日志段");
        ensure!(matches == 1, "多个日志段匹配此次尝试，无法唯一定位");
        Ok(index)
    }

    fn page(
        &self,
        (anchor, limit): (Option<usize>, usize),
        cancelled: &AtomicBool,
    ) -> Result<Lines> {
        let mut file = read_file(&self.path)?;
        ensure!(identity(&file)? == self.file, "日志文件已被替换");
        ensure!(file.metadata()?.len() >= self.end, "日志文件已被截短");
        let tail = self.total.saturating_sub(limit);
        let first = anchor.unwrap_or(tail).min(self.total.saturating_sub(1));
        let mut rows = Vec::new();
        if limit > 0 {
            let block = self.offsets.partition_point(|&(_, row)| row <= first) - 1;
            let (offset, mut number) = self.offsets[block];
            let full = std::cell::Cell::new(false);
            scan(
                &mut file,
                offset,
                self.end,
                cancelled,
                |_, line, _| {
                    if full.get() {
                        return;
                    }
                    for part in wrap(&String::from_utf8_lossy(line), self.width) {
                        if number >= first {
                            rows.push(part.into());
                            if rows.len() == limit {
                                full.set(true);
                                break;
                            }
                        }
                        number += 1;
                    }
                },
                || full.get(),
            )?;
        }
        Ok(Lines {
            first,
            total: self.total,
            rows,
            expired: false,
        })
    }
}

type Request = (Option<usize>, usize, u16);
type Reply = Result<Lines, String>;

/// 每个详情只持有一个 Reader。关闭或切换时取消索引并丢弃尚未送达的页。
pub struct Reader {
    cancelled: Arc<AtomicBool>,
    send: Sender<Request>,
    receive: Receiver<Reply>,
    pending: Option<Request>,
    displayed: Option<Request>,
    error: Option<String>,
}

impl Reader {
    pub fn new(id: i64, attempts: u32, start: Option<f64>, segment: Option<Segment>) -> Self {
        Self::spawn(format!("logs/{id}.log").into(), attempts, start, segment)
    }

    fn spawn(path: PathBuf, attempts: u32, start: Option<f64>, segment: Option<Segment>) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        let (send, requests) = mpsc::channel();
        let (replies, receive) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("javq-history".into())
            .spawn(move || {
                let mut index: Option<Index> = None;
                let mut segment = segment;
                for (anchor, limit, width) in requests {
                    if index.as_ref().is_none_or(|i| i.width != width) {
                        match Index::build(
                            path.clone(),
                            attempts,
                            start,
                            segment.clone(),
                            width,
                            &cancel,
                        ) {
                            Ok(next) => {
                                // Resizing must keep the same attempt even if
                                // another worker has since appended to the file.
                                segment = Some(Segment {
                                    file: next.file,
                                    start: next.offsets[0].0,
                                    end: next.end,
                                });
                                index = Some(next);
                            }
                            Err(err) => {
                                let _ = replies.send(Err(err.to_string()));
                                break;
                            }
                        }
                    }
                    let reply = index
                        .as_ref()
                        .unwrap()
                        .page((anchor, limit), &cancel)
                        .map_err(|e| e.to_string());
                    if replies.send(reply).is_err() {
                        break;
                    }
                }
            });
        Self {
            cancelled,
            send,
            receive,
            pending: None,
            displayed: None,
            error: worker.err().map(|e| format!("无法启动日志读取线程 {e}")),
        }
    }

    /// 最多一个未完成请求，键盘连发只保留目标页，不排队读取中间页。
    pub fn page(
        &mut self,
        anchor: Option<usize>,
        limit: usize,
        width: u16,
    ) -> Result<Option<Lines>, String> {
        let wanted = (anchor, limit, width);
        if let Some(key) = self.pending {
            match self.receive.try_recv() {
                Ok(Ok(lines)) if key == wanted => {
                    self.pending = None;
                    self.displayed = Some(key);
                    return Ok(Some(lines));
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => self.error = Some(err),
                Err(TryRecvError::Disconnected) => self.error = Some("日志读取线程异常".into()),
                Err(TryRecvError::Empty) => return Ok(None),
            }
            self.pending = None;
        }
        if let Some(err) = &self.error {
            return Err(err.clone());
        }
        if self.displayed == Some(wanted) {
            return Ok(None);
        }
        self.send.send(wanted).map_err(|_| "日志读取线程异常")?;
        self.pending = Some(wanted);
        Ok(None)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrapped_rows_are_pageable_across_sparse_blocks() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("long.log");
        let time = 1_700_000_000.;
        let (mut file, _) = append(&path, 1, time)?;
        let mut expected = header(1, time).unwrap();
        for i in 0..STRIDE + 3 {
            let text = format!("第{i}行  {}", "中文e\u{301}".repeat(7));
            writeln!(file, "\x1b[32m{text}\x1b[0m")?;
            expected.push_str(&text);
        }
        let last = "尾".repeat(400) + "END";
        writeln!(file, "{last}")?;
        expected.push_str(&last);
        drop(file);
        let cancelled = AtomicBool::new(false);
        for width in [21, 80] {
            let index = Index::build(path.clone(), 1, Some(time), None, width, &cancelled)?;
            let mut actual = String::new();
            for start in (0..index.total).step_by(9) {
                let page = index.page((Some(start), 9), &cancelled)?;
                for row in page.rows {
                    assert!(unicode_width::UnicodeWidthStr::width(row.as_ref()) <= width as usize);
                    actual.push_str(&row);
                }
            }
            assert_eq!(actual, expected);
            let end = index.page((None, 3), &cancelled)?;
            assert!(end.rows.join("").ends_with("END"));
        }
        Ok(())
    }

    #[test]
    fn attempt_boundaries_and_ambiguity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("42.log");
        let time = 1_700_000_000.;
        let cancelled = AtomicBool::new(false);
        let build = |mark| Index::build(path.clone(), 2, Some(time), mark, 1024, &cancelled);
        assert!(build(None).is_err());
        for sec in [time - 1., time, time + 1.] {
            let (mut file, _) = append(&path, 2, sec)?;
            if sec == time {
                for i in 0..3000 {
                    write!(file, "\x1b[Amiddle {i}\r")?
                }
                write!(file, "唯一标记{}END", "尾".repeat(300))?;
            } else {
                write!(file, "邻段")?
            }
        }
        let index = build(None)?;
        assert_eq!(index.total, 3002);
        let tail = index.page((None, 2), &cancelled)?;
        assert_eq!(&*tail.rows[0], "middle 2999");
        assert_eq!(index.page((Some(2982), 39), &cancelled)?.first, 2982);
        assert!(tail.rows[1].starts_with("唯一标记") && tail.rows[1].ends_with("END"));
        assert_eq!(
            &*index.page((Some(128), 3), &cancelled)?.rows[0],
            "middle 127"
        );
        let (mut file, mark) = append(&path, 2, time)?;
        write!(file, "最后一次")?;
        drop(file);
        let segment = mark.finish().unwrap();
        assert!(build(None).is_err());
        assert_eq!(
            build(Some(segment.clone()))?
                .page((None, 1), &cancelled)?
                .rows,
            [Arc::<str>::from("最后一次")]
        );
        fs::write(&path, "short")?;
        assert!(build(Some(segment)).is_err());
        Ok(())
    }
}
