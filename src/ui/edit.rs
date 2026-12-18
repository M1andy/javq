use super::*;
use std::sync::mpsc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Output,
    Search { backwards: bool },
}

pub(super) struct Editor {
    pub mode: Mode,
    pub text: String,
    // Byte index, always on a UTF-8 boundary.
    pub cursor: usize,
    waiting_preview: bool,
    pub check: Option<mpsc::Receiver<Result<db::OutputPath>>>,
}

impl Editor {
    pub fn new(mode: Mode, text: String) -> Self {
        Self {
            mode,
            waiting_preview: mode == Mode::Output && text.is_empty(),
            check: None,
            cursor: text.len(),
            text,
        }
    }

    pub fn prefill(&mut self, preview: Option<&str>) {
        if let Some(path) = preview.filter(|_| self.waiting_preview) {
            self.text = path.to_owned();
            self.cursor = path.len();
            self.waiting_preview = false;
        }
    }

    pub fn start_check(&mut self) -> Result<()> {
        let path = self.text.clone();
        let (send, recv) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let _ = send.send(db::check_output(&path));
        })?;
        self.check = Some(recv);
        Ok(())
    }

    pub fn checked(&mut self) -> Option<Result<db::OutputPath>> {
        let result = match self.check.as_ref()?.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("输出路径核验中断")),
            Ok(result) => result,
        };
        self.check = None;
        Some(result)
    }

    fn edit(&mut self, key: KeyEvent) {
        use KeyCode::*;
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if matches!(key.code, Char('u' | 'U')) {
                self.text.clear();
                self.cursor = 0;
            }
            return;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        match key.code {
            Home => self.cursor = 0,
            End => self.cursor = self.text.len(),
            Left => {
                self.cursor = if self.cursor == 0 {
                    self.text.len()
                } else {
                    prev
                }
            }
            Right => {
                if let Some(c) = self.text[self.cursor..].chars().next() {
                    self.cursor += c.len_utf8()
                } else {
                    self.cursor = 0
                }
            }
            Backspace => {
                self.text.drain(prev..self.cursor);
                self.cursor = prev;
            }
            Delete if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
            }
            Char(c) if !c.is_control() => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8()
            }
            _ => {}
        }
    }
}

impl View {
    pub(super) fn edit_key(&mut self, key: KeyEvent) -> Intent {
        let editor = self.editor.as_mut().unwrap();
        if key.kind == KeyEventKind::Release || key.modifiers.contains(KeyModifiers::ALT) {
            return Intent::None;
        }
        self.feedback = None;
        editor.waiting_preview = false;
        match key.code {
            KeyCode::Esc => self.editor = None,
            _ if editor.check.is_some() => {}
            KeyCode::Enter if key.kind == KeyEventKind::Press => match editor.mode {
                // Keep the editor and its contents until the transaction succeeds.
                Mode::Output if self.width >= 26 && self.height >= 8 => return Intent::CheckOutput,
                Mode::Output => {}
                Mode::Search { backwards } => {
                    let needle = editor.text.trim().to_owned();
                    self.editor = None;
                    if !needle.is_empty() {
                        self.last_search = Some((needle, backwards));
                    }
                    if self.last_search.is_some() {
                        return Intent::Search(backwards);
                    }
                }
            },
            _ => editor.edit(key),
        }
        Intent::None
    }

    pub(super) fn editing_queue(&self) -> bool {
        self.reordering || self.editor.as_ref().is_some_and(|e| e.mode == Mode::Output)
    }
}
