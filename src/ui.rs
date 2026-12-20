use std::collections::HashMap;
use std::io::{self, IsTerminal};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::DefaultTerminal;
use rusqlite::{params, Connection};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::data::{number, Data, Page, Row, Status};
use crate::db::{self, Summary};
use crate::history;
use crate::platform::INTERRUPTS;
use crate::progress::{Lines, Progress, Tracker};
use crate::text::clean;

mod driver;
mod edit;
mod input;
mod list;
mod render;
pub use list::list;

pub use driver::Dashboard;
mod desktop;
use input::Intent;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum Panel {
    Queue,
    State(Status),
    #[default]
    File,
    Progress,
    Input,
    Output,
    Command,
    Live,
    Recent(Status),
    #[cfg(test)]
    ReadOnly(&'static str, &'static str),
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    #[default]
    Overview,
    List,
    Item,
    Detail(Panel),
    Disk,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum End {
    #[default]
    Running,
    Empty,
    Finished,
    Limit,
    FailFast,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    #[default]
    Input,
    Output,
    Command,
}

#[derive(Default)]
struct Current {
    row: Row,
    args: Vec<String>,
    command: String,
}

struct Confirm {
    title: String,
    body: String,
    yes: bool,
    action: Action,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Change(i64, Status),
    Continue,
}

struct Hint {
    key: &'static str,
    label: &'static str,
    right: bool,
}

#[derive(Default)]
struct ReturnPoint {
    screen: Screen,
    scroll: usize,
    field: Field,
}

#[derive(Default)]
struct View {
    mono: bool,
    now: f64,
    summary: Summary,
    current: Option<Current>,
    end: End,
    stopping: String,
    readonly: bool,
    remaining: Option<u32>,
    focus: Panel,
    screen: Screen,
    field: Field,
    recent: HashMap<Status, Page>,
    page: Page,
    status: Status,
    session: bool,
    arg: usize,
    yank_until: Option<Instant>,
    scroll: usize,
    max_scroll: usize,
    live: Lines,
    disk: Lines,
    disk_error: Option<String>,
    following: bool,
    horizontal: usize,
    live_oldest: usize,
    other_command: String,
    added: usize,
    confirm: Option<Confirm>,
    feedback: Option<String>,
    truncated: bool,
    exists: bool,
    stack: Vec<ReturnPoint>,
    offsets: HashMap<Panel, usize>,
    #[cfg(test)]
    extra: Option<Panel>,
    state_col: usize,
    prefix: bool,
    reordering: bool,
    marked: Vec<Row>,
    editor: Option<edit::Editor>,
    last_search: Option<(String, bool)>,
    selection: HashMap<(Status, bool), (usize, i64)>,
    live_anchor: Option<usize>,
    disk_anchor: Option<usize>,
    height: usize,
    width: usize,
}

#[cfg(test)]
mod tests;
