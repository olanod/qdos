use askama::Template;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::Key;
use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::ui::blitz_render;
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::{AipeCell, AipeStatus, InSpace, Space};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct PanelPlugin;

impl Plugin for PanelPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PanelState::default())
            .insert_resource(PanelRenderState::default())
            .add_systems(Startup, spawn_panel_ui)
            .add_systems(
                Update,
                (
                    panel_lifecycle,
                    panel_nav_input,
                    panel_text_input,
                    panel_slide_animation,
                    sync_panel_ui,
                )
                    .chain(),
            );
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

const DEFAULT_INPUT: &str = "msg r#'";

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
    dirty: bool,
    /// Cooldown timer to debounce re-renders during rapid typing.
    render_cooldown: f32,
}

/// Minimum seconds between Blitz re-renders (debounce).
const RENDER_DEBOUNCE_SECS: f32 = 0.05; // 50ms → max 20 renders/sec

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
            render_cooldown: 0.0,
        }
    }
}

/// Separate from PanelState to avoid triggering change detection loops.
#[derive(Resource, Default)]
struct PanelRenderState {
    handle: Option<Handle<Image>>,
}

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
    fn label(self) -> &'static str {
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
fn has_open_quote(input: &str) -> bool {
    find_open_quote(input).is_some()
}

// ── UI marker components ────────────────────────────────────────────────────

#[derive(Component)]
struct PanelRoot;

#[derive(Component)]
struct PanelImage;

// ── Constants ───────────────────────────────────────────────────────────────

const PANEL_WIDTH: u32 = 420;
const PANEL_HEIGHT: u32 = 700;
const SLIDE_SPEED: f32 = 8.0;

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_panel_ui(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(-(PANEL_WIDTH as f32)),
                top: Val::Px(0.0),
                width: Val::Px(PANEL_WIDTH as f32),
                height: Val::Percent(100.0),
                ..default()
            },
            GlobalZIndex(800),
            Visibility::Visible,
            PanelRoot,
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::default(),
                Node {
                    width: Val::Px(PANEL_WIDTH as f32),
                    height: Val::Px(PANEL_HEIGHT as f32),
                    ..default()
                },
                PanelImage,
            ));
        });
}

// ── Lifecycle: open/close panel based on nav level ──────────────────────────

fn panel_lifecycle(nav: Res<NavState>, mut panel: ResMut<PanelState>, cells: Query<&AipeCell>) {
    match nav.level {
        NavLevel::Panel => {
            let cell_entity = nav.focused_cell;
            if panel.showing != cell_entity {
                panel.showing = cell_entity;
                panel.slide_target = 1.0;
                panel.active_tab = PanelTab::Conversation;
                panel.input = DEFAULT_INPUT.to_string();
                panel.input_focused = false;
                panel.dirty = true;

                panel.log_entries.clear();
                panel.skills.clear();
                panel.tasks.clear();

                if let Some(entity) = cell_entity
                    && let Ok(cell) = cells.get(entity)
                {
                    populate_mock_data(&mut panel);
                    populate_mock_log(&mut panel.log_entries, cell);
                }
            }
        }
        _ => {
            if panel.showing.is_some() && panel.slide_target != 0.0 {
                panel.slide_target = 0.0;
                panel.input_focused = false;
            }
            if panel.slide_t <= 0.001 {
                panel.showing = None;
            }
        }
    }
}

fn populate_mock_log(entries: &mut Vec<LogEntry>, cell: &AipeCell) {
    let push = |entries: &mut Vec<LogEntry>, source: &str, text: &str, kind: LogKind| {
        entries.push(LogEntry {
            source: source.to_string(),
            text: text.to_string(),
            kind,
        });
    };

    push(entries, "sys", "aipe started", LogKind::System);

    match cell.status {
        AipeStatus::Active => {
            push(entries, "usr", "start working on current task", LogKind::Normal);
            push(entries, "core", "processing...", LogKind::Normal);
            push(entries, "search", "found 14 results, filtering", LogKind::Normal);
            push(entries, "core", "top 3 candidates selected", LogKind::Normal);
        }
        AipeStatus::Error => {
            push(entries, "net", "connection timed out after 30s", LogKind::Error);
            push(entries, "net", "retried 3x, giving up", LogKind::Error);
            push(entries, "sys", "needs attention", LogKind::System);
        }
        AipeStatus::Waiting => {
            push(entries, "sys", "waiting for upstream input", LogKind::System);
        }
        AipeStatus::Idle => {
            push(entries, "sys", "ready, no tasks in queue", LogKind::System);
        }
    }
}

fn populate_mock_data(panel: &mut PanelState) {
    panel.skills = vec![
        SkillInfo {
            icon: "*".into(),
            name: "web-search".into(),
            desc: "search and scrape web pages".into(),
            active: true,
        },
        SkillInfo {
            icon: "*".into(),
            name: "code-exec".into(),
            desc: "run sandboxed code snippets".into(),
            active: true,
        },
        SkillInfo {
            icon: "*".into(),
            name: "file-io".into(),
            desc: "read/write local filesystem".into(),
            active: false,
        },
        SkillInfo {
            icon: "*".into(),
            name: "calendar".into(),
            desc: "schedule and manage events".into(),
            active: false,
        },
    ];

    panel.tasks = vec![
        TaskInfo {
            title: "Summarize weekly report".into(),
            meta: "from: scheduler / 2m ago".into(),
            priority: TaskPriority::High,
        },
        TaskInfo {
            title: "Index new documents".into(),
            meta: "from: file-watcher / 15m ago".into(),
            priority: TaskPriority::Normal,
        },
        TaskInfo {
            title: "Clean up temp files".into(),
            meta: "from: cron / 1h ago".into(),
            priority: TaskPriority::Low,
        },
    ];
}

// ── Panel nav input (PanelNav layer) ────────────────────────────────────────

fn panel_nav_input(
    focus: Res<InputFocus>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<PanelState>,
    mut nav: ResMut<NavState>,
) {
    if focus.layer != InputLayer::PanelNav {
        return;
    }

    // Tab / Shift+Tab: cycle tabs.
    if keyboard.just_pressed(KeyCode::Tab) {
        let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);
        panel.active_tab = if shift {
            panel.active_tab.prev()
        } else {
            panel.active_tab.next()
        };
        panel.dirty = true;
    }

    // Number keys 1-4: jump to tab.
    let tab_keys = [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit2, 1),
        (KeyCode::Digit3, 2),
        (KeyCode::Digit4, 3),
    ];
    for (key, idx) in tab_keys {
        if keyboard.just_pressed(key) {
            if let Some(tab) = PanelTab::from_index(idx) {
                panel.active_tab = tab;
                panel.dirty = true;
            }
        }
    }

    // Enter: focus the text input (Conversation tab only).
    if keyboard.just_pressed(KeyCode::Enter) && panel.active_tab == PanelTab::Conversation {
        panel.input_focused = true;
        panel.dirty = true;
    }

    // Escape: close panel (drop to Cell level).
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Cell;
    }
}

// ── Panel text input (PanelInput layer) ─────────────────────────────────────

fn submit_input(panel: &mut PanelState) {
    let trimmed = panel.input.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    let cmd = auto_close_quotes(&trimmed);

    panel.log_entries.push(LogEntry {
        source: "usr".into(),
        text: cmd.clone(),
        kind: LogKind::Normal,
    });
    panel.log_entries.push(LogEntry {
        source: "sys".into(),
        text: format!("exec: {}", &cmd[..cmd.len().min(60)]),
        kind: LogKind::System,
    });

    panel.input = DEFAULT_INPUT.to_string();
    panel.dirty = true;
}

/// If the input has an unclosed quote, append the matching close token.
fn auto_close_quotes(input: &str) -> String {
    let mut result = input.to_string();
    // Keep closing until balanced (handles nested-ish cases).
    for _ in 0..8 {
        match find_open_quote(&result) {
            None => break,
            Some(OpenQuote::RawString) => result.push_str("'#"),
            Some(OpenQuote::Single) => result.push('\''),
            Some(OpenQuote::Double) => result.push('"'),
            Some(OpenQuote::Backtick) => result.push('`'),
        }
    }
    result
}

#[derive(Debug)]
enum OpenQuote {
    RawString,
    Single,
    Double,
    Backtick,
}

/// Like `has_open_quote` but returns which quote type is open.
fn find_open_quote(input: &str) -> Option<OpenQuote> {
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

fn panel_text_input(
    focus: Res<InputFocus>,
    mut events: MessageReader<bevy::input::keyboard::KeyboardInput>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<PanelState>,
) {
    if focus.layer != InputLayer::PanelInput {
        events.clear();
        return;
    }

    for event in events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }

        let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);

        match &event.logical_key {
            // Escape: unfocus text input -> back to PanelNav.
            Key::Escape => {
                panel.input_focused = false;
                panel.dirty = true;
            }

            // Shift+Enter: always submit (auto-closing quotes if needed).
            Key::Enter if shift => {
                submit_input(&mut panel);
            }

            // Enter: submit if input is "complete" (no open quotes),
            // otherwise add a newline for multiline editing.
            Key::Enter => {
                if has_open_quote(&panel.input) {
                    panel.input.push('\n');
                    panel.dirty = true;
                } else {
                    submit_input(&mut panel);
                }
            }

            Key::Character(c) => {
                panel.input.push_str(c.as_str());
                panel.dirty = true;
            }
            Key::Space => {
                panel.input.push(' ');
                panel.dirty = true;
            }
            Key::Backspace => {
                if !panel.input.is_empty() {
                    panel.input.pop();
                    panel.dirty = true;
                }
            }

            _ => {}
        }
    }
}

// ── Slide animation ─────────────────────────────────────────────────────────

fn panel_slide_animation(
    time: Res<Time>,
    mut panel: ResMut<PanelState>,
    mut root_q: Query<&mut Node, With<PanelRoot>>,
) {
    let dt = time.delta_secs();
    let diff = panel.slide_target - panel.slide_t;
    if diff.abs() < 0.001 {
        panel.slide_t = panel.slide_target;
    } else {
        panel.slide_t += diff * SLIDE_SPEED * dt;
        panel.slide_t = panel.slide_t.clamp(0.0, 1.0);
    }

    let eased = ease_out_cubic(panel.slide_t);
    let right_px = -(PANEL_WIDTH as f32) * (1.0 - eased);

    for mut node in root_q.iter_mut() {
        node.right = Val::Px(right_px);
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t1 = 1.0 - t;
    1.0 - t1 * t1 * t1
}

// ── HTML generation (Askama template) ───────────────────────────────────────

struct TabView {
    label: &'static str,
    active: bool,
}

struct LogEntryView<'a> {
    source: &'a str,
    text: &'a str,
    kind: LogKind,
}

struct SkillView<'a> {
    icon: &'a str,
    name: &'a str,
    desc: &'a str,
    active: bool,
}

struct TaskView<'a> {
    title: &'a str,
    meta: &'a str,
    priority: TaskPriority,
    priority_label: &'a str,
}

/// Enum mirrored for Askama template matching.
#[allow(dead_code)]
enum ActiveTab {
    Conversation,
    Skills,
    Tasks,
    Machine,
}

#[derive(Template)]
#[template(path = "aipe_panel.html")]
struct AipePanelTemplate<'a> {
    width: u32,
    height: u32,
    spacer_height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    tabs: Vec<TabView>,
    active_tab: ActiveTab,
    log_entries: Vec<LogEntryView<'a>>,
    input_text: &'a str,
    input_focused: bool,
    input_hint: &'a str,
    skills: Vec<SkillView<'a>>,
    tasks: Vec<TaskView<'a>>,
}

fn panel_html(panel: &PanelState, cell: &AipeCell, height: u32) -> String {
    let (status_label, status_color, status_bg) = match cell.status {
        AipeStatus::Idle => ("idle", "#6B6560", "rgba(107, 101, 96, 0.08)"),
        AipeStatus::Active => ("active", "#4A8", "rgba(68, 170, 136, 0.12)"),
        AipeStatus::Waiting => ("waiting", "#C87C2A", "rgba(200, 124, 42, 0.12)"),
        AipeStatus::Error => ("error", "#C44", "rgba(204, 68, 68, 0.12)"),
    };

    let tabs: Vec<TabView> = PanelTab::all()
        .iter()
        .map(|&tab| TabView {
            label: tab.label(),
            active: tab == panel.active_tab,
        })
        .collect();

    let active_tab = match panel.active_tab {
        PanelTab::Conversation => ActiveTab::Conversation,
        PanelTab::Skills => ActiveTab::Skills,
        PanelTab::Tasks => ActiveTab::Tasks,
        PanelTab::Machine => ActiveTab::Machine,
    };

    let log_entries: Vec<LogEntryView> = panel
        .log_entries
        .iter()
        .map(|e| LogEntryView {
            source: &e.source,
            text: &e.text,
            kind: e.kind,
        })
        .collect();

    let skills: Vec<SkillView> = panel
        .skills
        .iter()
        .map(|s| SkillView {
            icon: &s.icon,
            name: &s.name,
            desc: &s.desc,
            active: s.active,
        })
        .collect();

    let tasks: Vec<TaskView> = panel
        .tasks
        .iter()
        .map(|t| TaskView {
            title: &t.title,
            meta: &t.meta,
            priority: t.priority,
            priority_label: t.priority.label(),
        })
        .collect();

    // Estimate content height to compute spacer that pushes content to bottom.
    // Top chrome: header(40) + divider(1) + tabs(32) + divider(1) = 74
    let top_chrome = 74_u32;
    let content_height = match panel.active_tab {
        PanelTab::Conversation => {
            let log_count = panel.log_entries.len().max(1) as u32;
            let input_lines = panel.input.lines().count().max(1) as u32;
            // log area: padding(16) + entries(16 each)
            // divider(1)
            // input area: padding(18) + box padding(16) + lines(16 each) + hint(18)
            16 + log_count * 16 + 1 + 18 + 16 + input_lines * 16 + 18
        }
        PanelTab::Skills => {
            let count = panel.skills.len().max(1) as u32;
            16 + count * 36
        }
        PanelTab::Tasks => {
            let count = panel.tasks.len().max(1) as u32;
            16 + count * 36
        }
        PanelTab::Machine => 160,
    };
    let spacer_height = height.saturating_sub(top_chrome + content_height);

    let input_hint = if panel.input_focused {
        if has_open_quote(&panel.input) {
            "open quote: enter = newline / shift+enter = send / esc = unfocus"
        } else {
            "enter = send / shift+enter = force send / esc = unfocus"
        }
    } else {
        "enter = focus input / tab = switch tabs / 1-4 = jump tab"
    };

    let tmpl = AipePanelTemplate {
        width: PANEL_WIDTH,
        height,
        spacer_height,
        glyph: &cell.glyph,
        name: &cell.name,
        status_label,
        status_color,
        status_bg,
        tabs,
        active_tab,
        log_entries,
        input_text: &panel.input,
        input_focused: panel.input_focused,
        input_hint,
        skills,
        tasks,
    };

    tmpl.render().expect("aipe panel template render failed")
}

// ── Sync UI (Blitz render) ──────────────────────────────────────────────────

#[derive(SystemParam)]
struct PanelRenderer<'w, 's> {
    render_state: ResMut<'w, PanelRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Visibility, With<PanelRoot>>,
    img_q: Query<'w, 's, (&'static mut ImageNode, &'static mut Node), With<PanelImage>>,
    windows: Query<'w, 's, &'static Window>,
}

fn sync_panel_ui(
    mut panel: ResMut<PanelState>,
    cells: Query<(&AipeCell, &InSpace)>,
    _spaces: Query<&Space>,
    mut renderer: PanelRenderer,
    time: Res<Time>,
) {
    let is_showing = panel.showing.is_some() && panel.slide_t > 0.001;

    for mut vis in renderer.root_q.iter_mut() {
        *vis = if is_showing {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    let Some(cell_entity) = panel.showing else {
        return;
    };

    // Tick the debounce cooldown.
    if panel.render_cooldown > 0.0 {
        panel.render_cooldown -= time.delta_secs();
    }

    if !panel.dirty && !panel.is_changed() {
        return;
    }

    // Debounce: skip this frame if cooldown hasn't elapsed, keep dirty flag.
    if panel.render_cooldown > 0.0 {
        return;
    }
    panel.dirty = false;
    panel.render_cooldown = RENDER_DEBOUNCE_SECS;

    let Ok((cell, _in_space)) = cells.get(cell_entity) else {
        return;
    };

    // Use logical (CSS) height — physical_height is already HiDPI-scaled.
    let window_height = renderer
        .windows
        .single()
        .map(|w| w.resolution.height() as u32)
        .unwrap_or(PANEL_HEIGHT);
    let panel_height = window_height.max(400);

    let html = panel_html(&panel, cell, panel_height);

    let scale = renderer
        .windows
        .single()
        .map(|w| w.scale_factor())
        .unwrap_or(1.0);

    let handle = renderer.blitz.request_render(
        html,
        PANEL_WIDTH,
        panel_height,
        scale,
        &mut renderer.images,
        renderer.render_state.handle.as_ref(),
    );

    renderer.render_state.handle = Some(handle.clone());
    for (mut img_node, mut node) in renderer.img_q.iter_mut() {
        img_node.image = handle.clone();
        node.height = Val::Px(panel_height as f32);
    }
}
