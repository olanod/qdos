//! Card stack state, data types, and layout constants.

use bevy::prelude::*;

// ── Constants ───────────────────────────────────────────────────────────────

/// Max card width — matches command bar default width.
pub(crate) const CARD_MAX_WIDTH: u32 = 500;
/// Card dimensions computed from viewport.
pub(crate) fn card_dimensions(window_width: u32, window_height: u32) -> (u32, u32) {
    let width = CARD_MAX_WIDTH.min(window_width.saturating_sub(32));
    let height = (window_height / 4).clamp(160, 420);
    (width, height)
}
/// Card open/close spring speed (inverse seconds).
pub(super) const CARD_SPRING_SPEED: f32 = 10.0;

/// Number of tabs.
pub(super) const TAB_COUNT: usize = 4;
/// Blitz render channels: 0 = command bar, 1..4 = cards, 5 = tab pills.
pub(super) const CARD_CHANNEL_BASE: u8 = 1;
pub(super) const PILLS_CHANNEL: u8 = 5;

/// Minimum seconds between Blitz re-renders (debounce).
pub(super) const RENDER_DEBOUNCE_SECS: f32 = 0.05;

/// Height of the tab pills row.
pub(super) const PILLS_HEIGHT: u32 = 28;

// ── Resources ───────────────────────────────────────────────────────────────

#[derive(Resource)]
pub struct PanelState {
    pub showing: Option<Entity>,
    pub active_tab: PanelTab,
    pub log_entries: Vec<LogEntry>,
    pub skills: Vec<SkillInfo>,
    pub tasks: Vec<TaskInfo>,
    /// Per-tab dirty flag.
    pub(super) dirty_tabs: [bool; TAB_COUNT],
    /// Dirty flag for the tab pills row.
    pub(super) dirty_pills: bool,
    /// Set to true to re-fetch log/skills/tasks from the backend.
    pub refresh_backend: bool,
    /// Cooldown timer to debounce re-renders.
    pub(super) render_cooldown: f32,
    /// 0.0 = cards hidden, 1.0 = fully shown.
    pub open_t: f32,
    pub open_target: f32,
}

impl PanelState {
    /// Mark all cards + pills as dirty (e.g. on open).
    pub fn mark_all_dirty(&mut self) {
        self.dirty_tabs = [true; TAB_COUNT];
        self.dirty_pills = true;
    }

    /// Convenience: mark the dirty flag for the public API (sync systems).
    pub fn set_dirty(&mut self) {
        // Mark the active tab and pills dirty.
        if let Some(idx) = self.active_tab.index() {
            self.dirty_tabs[idx] = true;
        }
    }
}

// Keep `dirty` field accessible for backward compat with sync.rs
impl PanelState {
    /// Backward-compatible dirty setter used by sync systems.
    pub fn set_dirty_flag(&mut self, val: bool) {
        if val {
            self.set_dirty();
        }
    }
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            showing: None,
            active_tab: PanelTab::Conversation,
            log_entries: Vec::new(),
            skills: Vec::new(),
            tasks: Vec::new(),
            dirty_tabs: [false; TAB_COUNT],
            dirty_pills: false,
            refresh_backend: false,
            render_cooldown: 0.0,
            open_t: 0.0,
            open_target: 0.0,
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
            PanelTab::Conversation => "log",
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

    pub fn index(self) -> Option<usize> {
        match self {
            PanelTab::Conversation => Some(0),
            PanelTab::Skills => Some(1),
            PanelTab::Tasks => Some(2),
            PanelTab::Machine => Some(3),
        }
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
