//! Panel state, data types, and quote-tracking logic.

use bevy::prelude::*;

// ── Constants ───────────────────────────────────────────────────────────────

pub(super) const DEFAULT_INPUT: &str = "msg r#'";
pub(crate) const PANEL_WIDTH: u32 = 420;
pub(super) const PANEL_HEIGHT: u32 = 700;
pub(super) const SLIDE_SPEED: f32 = 8.0;

/// Minimum seconds between Blitz re-renders (debounce).
pub(super) const RENDER_DEBOUNCE_SECS: f32 = 0.05; // 50ms → max 20 renders/sec

// ── Resources ───────────────────────────────────────────────────────────────

#[derive(Resource)]
pub struct PanelState {
    pub showing: Option<Entity>,
    pub active_tab: PanelTab,
    pub log_entries: Vec<LogEntry>,
    /// The full editable input buffer. Pre-filled with `msg r#'` but fully editable.
    pub input: String,
    /// Whether the text input box is focused (captures all keys).
    pub input_focused: bool,
    pub slide_t: f32,
    pub slide_target: f32,
    pub skills: Vec<SkillInfo>,
    pub tasks: Vec<TaskInfo>,
    pub dirty: bool,
    /// Set to true to re-fetch log/skills/tasks from the backend.
    pub refresh_backend: bool,
    /// Cooldown timer to debounce re-renders during rapid typing.
    pub(super) render_cooldown: f32,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            showing: None,
            active_tab: PanelTab::Conversation,
            log_entries: Vec::new(),
            input: DEFAULT_INPUT.to_string(),
            input_focused: false,
            slide_t: 0.0,
            slide_target: 0.0,
            skills: Vec::new(),
            tasks: Vec::new(),
            dirty: false,
            refresh_backend: false,
            render_cooldown: 0.0,
        }
    }
}

// ── Tab enum ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelTab {
    #[default]
    Conversation,
    Skills,
    Tasks,
    Machine,
}

impl PanelTab {
    pub fn label(self) -> &'static str {
        match self {
            PanelTab::Conversation => "conv",
            PanelTab::Skills => "skills",
            PanelTab::Tasks => "tasks",
            PanelTab::Machine => "machine",
        }
    }

    pub fn all() -> &'static [PanelTab] {
        &[
            PanelTab::Conversation,
            PanelTab::Skills,
            PanelTab::Tasks,
            PanelTab::Machine,
        ]
    }

    pub fn next(self) -> PanelTab {
        match self {
            PanelTab::Conversation => PanelTab::Skills,
            PanelTab::Skills => PanelTab::Tasks,
            PanelTab::Tasks => PanelTab::Machine,
            PanelTab::Machine => PanelTab::Conversation,
        }
    }

    pub fn prev(self) -> PanelTab {
        match self {
            PanelTab::Conversation => PanelTab::Machine,
            PanelTab::Skills => PanelTab::Conversation,
            PanelTab::Tasks => PanelTab::Skills,
            PanelTab::Machine => PanelTab::Tasks,
        }
    }

    pub fn from_index(i: usize) -> Option<PanelTab> {
        match i {
            0 => Some(PanelTab::Conversation),
            1 => Some(PanelTab::Skills),
            2 => Some(PanelTab::Tasks),
            3 => Some(PanelTab::Machine),
            _ => None,
        }
    }
}

// ── Data types ──────────────────────────────────────────────────────────────

pub struct LogEntry {
    pub source: String,
    pub text: String,
    pub kind: LogKind,
}

#[derive(Clone, Copy)]
pub enum LogKind {
    Normal,
    Error,
    System,
}

pub struct SkillInfo {
    pub icon: String,
    pub name: String,
    pub desc: String,
    pub active: bool,
}

pub struct TaskInfo {
    pub title: String,
    pub meta: String,
    pub priority: TaskPriority,
}

#[derive(Clone, Copy)]
pub enum TaskPriority {
    High,
    Normal,
    Low,
}

impl TaskPriority {
    pub(super) fn label(self) -> &'static str {
        match self {
            TaskPriority::High => "!!",
            TaskPriority::Normal => " !",
            TaskPriority::Low => " .",
        }
    }
}

// ── Quote tracking (nushell-aware Enter behavior) ───────────────────────────

/// Check if the input has an unclosed quote, meaning Enter should add a
/// newline instead of submitting.
pub(super) fn has_open_quote(input: &str) -> bool {
    find_open_quote(input).is_some()
}

#[derive(Debug)]
pub(super) enum OpenQuote {
    RawString,
    Single,
    Double,
    Backtick,
}

/// Like `has_open_quote` but returns which quote type is open.
pub(super) fn find_open_quote(input: &str) -> Option<OpenQuote> {
    let mut i = 0;
    let bytes = input.as_bytes();
    let len = bytes.len();

    while i < len {
        match bytes[i] {
            b'r' if i + 2 < len && bytes[i + 1] == b'#' && bytes[i + 2] == b'\'' => {
                i += 3;
                loop {
                    if i >= len {
                        return Some(OpenQuote::RawString);
                    }
                    if bytes[i] == b'\'' && i + 1 < len && bytes[i + 1] == b'#' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            b'\'' => {
                i += 1;
                while i < len && bytes[i] != b'\'' {
                    i += 1;
                }
                if i >= len {
                    return Some(OpenQuote::Single);
                }
                i += 1;
            }
            b'"' => {
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        break;
                    }
                    i += 1;
                }
                if i >= len {
                    return Some(OpenQuote::Double);
                }
                i += 1;
            }
            b'`' => {
                i += 1;
                while i < len && bytes[i] != b'`' {
                    i += 1;
                }
                if i >= len {
                    return Some(OpenQuote::Backtick);
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    None
}
