use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock, Weak};
use std::thread;

use crate::config::Config;
use crate::scan::{resume, Rules};

use super::{file_size, Row, Status};

struct Request {
    status: Status,
    src: String,
    saved: Option<String>,
    custom: bool,
    attempts: u32,
    start: Option<f64>,
    modified: Option<f64>,
    size: Option<u64>,
    result: OnceLock<(Option<u64>, Output)>,
}

impl Request {
    fn matches(&self, status: Status, row: &Row) -> bool {
        self.status == status
            && self.src == row.src
            && self.saved == row.out
            && self.custom == row.custom_output
            && self.attempts == row.attempts
            && self.start == row.start
            && self.modified == row.modified
            && self.size == row.size
    }

    fn check(&self, rules: &Rules) -> Output {
        let saved = self.saved.as_deref().map(Path::new);
        match rules.output(Path::new(&self.src), saved, self.custom) {
            Ok((_, Some(existing))) => {
                let note = if resume(&existing).is_dir() {
                    "已有输出，预计跳过（仍有断点目录，请核查完整性）"
                } else {
                    "已有输出，预计跳过"
                };
                Output(Some(existing.display().to_string()), note)
            }
            Ok((path, None)) => Output(Some(path.display().to_string()), ""),
            Err(_) => Output(None, "暂不可用"),
        }
    }
}

struct Output(Option<String>, &'static str);

pub(super) struct Previews {
    visible: HashMap<i64, Arc<Request>>,
    send: SyncSender<Weak<Request>>,
}

impl Previews {
    pub(super) fn new(cfg: &Config) -> Self {
        let rules = Rules::new(cfg);
        let (send, recv) = sync_channel::<Weak<Request>>(128);
        // A missing worker is reported by try_send as Disconnected. Never wait
        // for a directory on a slow or disconnected volume when exiting.
        let _ = thread::Builder::new()
            .name("javq-preview".into())
            .spawn(move || {
                for pending in recv {
                    if let Some(request) = pending.upgrade() {
                        let size = if request.status == Status::Done {
                            request.saved.as_deref().and_then(file_size)
                        } else {
                            file_size(&request.src)
                        };
                        let output = if request.status == Status::Pending {
                            request.check(&rules)
                        } else {
                            Output(None, "")
                        };
                        let _ = request.result.set((size, output));
                    }
                }
            });
        Self {
            visible: HashMap::new(),
            send,
        }
    }

    pub(super) fn remove(&mut self, id: i64) {
        self.visible.remove(&id);
    }

    pub(super) fn verify<'a>(
        &mut self,
        rows: impl IntoIterator<Item = (Status, &'a mut Row)>,
        force: bool,
    ) {
        // Each generation owns its own result slot. Removing the last viewport
        // reference cancels queued checks and isolates any late completion,
        // even if a refresh requests the exact same ID and paths again.
        let mut previous = std::mem::take(&mut self.visible);
        if force {
            previous.clear();
        }
        for (status, row) in rows {
            row.live_size = None;
            if status == Status::Done && (row.out_size.is_some() || row.out.is_none()) {
                continue;
            }
            row.preview = None;
            if status == Status::Pending {
                row.note = "核验中".into();
            }
            if !self.visible.contains_key(&row.id) {
                let request = match previous.remove(&row.id).filter(|r| r.matches(status, row)) {
                    Some(request) => request,
                    None => {
                        let request = Arc::new(Request {
                            status,
                            src: row.src.clone(),
                            saved: row.out.clone(),
                            custom: row.custom_output,
                            attempts: row.attempts,
                            start: row.start,
                            modified: row.modified,
                            size: row.size,
                            result: OnceLock::new(),
                        });
                        match self.send.try_send(Arc::downgrade(&request)) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => continue, // retry next tick
                            Err(TrySendError::Disconnected(_)) => {
                                row.note = "暂不可用".into();
                                continue;
                            }
                        }
                        request
                    }
                };
                self.visible.insert(row.id, request);
            }
            let request = &self.visible[&row.id];
            if request.matches(status, row) {
                if let Some((size, Output(path, note))) = request.result.get() {
                    row.live_size = *size;
                    row.preview.clone_from(path);
                    row.note = (*note).into();
                }
            }
        }
    }
}
