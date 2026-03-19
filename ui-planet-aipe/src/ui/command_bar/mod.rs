mod actions;
mod suggestions;

use askama::Template;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use crate::backend::Backend;
use crate::navigation::{NavLevel, NavState};
use crate::ui::blitz_render;
use crate::ui::input_focus::{InputFocus, InputLayer};


// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct CommandBarPlugin;

impl Plugin for CommandBarPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CommandBarState::default())
            .insert_resource(CommandBarRenderState::default())
            .add_message::<RunCommandEvent>()
            .add_systems(Startup, spawn_command_bar_ui)
            .add_systems(
                Update,
                (
                    activate_command_bar,
                    command_bar_input,
                    suggestions::generate_suggestions,
                    sync_backend_status,
                    sync_command_bar_ui,
                    actions::execute_commands,
                )
                    .chain(),
            );
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

#[derive(Resource, Default)]
pub struct CommandBarState {
    pub input_active: bool,
    pub input: String,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
    pub connected: bool,
    /// Skip input processing on the frame the bar activates so the trigger key
    /// (Space / `/`) doesn't leak into the text field.
    just_activated: bool,
}

/// Separate from CommandBarState to avoid triggering change detection loops.
#[derive(Resource, Default)]
struct CommandBarRenderState {
    handle: Option<Handle<Image>>,
}

// ── Data types ──────────────────────────────────────────────────────────────

pub struct Suggestion {
    pub icon: &'static str,
    pub label: String,
    pub action: CommandAction,
    /// Command prefix to fill into input when this suggestion is arrow-selected.
    /// Empty means no auto-fill.
    pub completion: String,
}

impl Suggestion {
    fn new(icon: &'static str, label: String, action: CommandAction) -> Self {
        Self {
            icon,
            label,
            action,
            completion: String::new(),
        }
    }

    fn with_completion(mut self, completion: impl Into<String>) -> Self {
        self.completion = completion.into();
        self
    }
}

#[derive(Clone, Debug)]
pub enum CommandAction {
    // Space operations
    CreateSpace { name: String },
    DeleteSpace { entity: Entity },

    // Aipe operations
    CreateAipe { name: String },
    DeleteAipe { entity: Entity },

    // Skill operations
    InstallSkill { skill: String },
    UninstallSkill { skill: String },

    // Task operations
    AssignTask { goal: String },

    // Execution
    Exec { script: String },

    // Navigation (local)
    FocusSpace { entity: Entity },
    FocusAipe { entity: Entity },
}

#[derive(Message)]
struct RunCommandEvent(CommandAction);

// ── UI marker components ────────────────────────────────────────────────────

#[derive(Component)]
struct CommandBarRoot;

#[derive(Component)]
struct CommandBarImageNode;

const MAX_SUGGESTIONS: usize = 6;
/// Height of the input row alone (no suggestions).
pub(crate) const BAR_HEIGHT: u32 = 44;
/// Default bar width when docked bottom-left.
pub(crate) const BAR_DEFAULT_WIDTH: u32 = 500;
const SUGGESTION_ROW_HEIGHT: u32 = 32;

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_command_bar_ui(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(16.0),
                width: Val::Px(BAR_DEFAULT_WIDTH as f32),
                height: Val::Px(BAR_HEIGHT as f32),
                // Centered — left is computed in sync_command_bar_ui.
                left: Val::Px(150.0),
                ..default()
            },
            GlobalZIndex(900),
            Visibility::Visible,
            CommandBarRoot,
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::default(),
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                CommandBarImageNode,
            ));
        });
}

// ── Activate / deactivate input ─────────────────────────────────────────────

fn activate_command_bar(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<CommandBarState>,
    focus: Res<InputFocus>,
) {
    if state.input_active
        || (focus.layer != InputLayer::Navigation && focus.layer != InputLayer::PanelNav)
    {
        return;
    }

    if keyboard.just_pressed(KeyCode::Space) || keyboard.just_pressed(KeyCode::Slash) {
        state.input_active = true;
        state.just_activated = true;
        state.input.clear();
        state.suggestions.clear();
        state.selected = 0;
    }
}

// ── Text input handling ─────────────────────────────────────────────────────

fn command_bar_input(
    mut events: MessageReader<KeyboardInput>,
    mut state: ResMut<CommandBarState>,
    mut run_events: MessageWriter<RunCommandEvent>,
) {
    if !state.input_active {
        events.clear();
        return;
    }

    if state.just_activated {
        state.just_activated = false;
        events.clear();
        return;
    }

    for event in events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }

        match &event.logical_key {
            Key::Character(c) => {
                state.input.push_str(c.as_str());
                state.selected = 0;
            }
            Key::Space => {
                state.input.push(' ');
                state.selected = 0;
            }
            Key::Backspace => {
                state.input.pop();
                state.selected = 0;
            }
            Key::Escape => {
                state.input_active = false;
                state.input.clear();
                state.suggestions.clear();
            }
            Key::ArrowDown | Key::Tab if !state.suggestions.is_empty() => {
                state.selected = (state.selected + 1) % state.suggestions.len();
            }
            Key::ArrowUp if !state.suggestions.is_empty() => {
                state.selected = if state.selected == 0 {
                    state.suggestions.len() - 1
                } else {
                    state.selected - 1
                };
            }
            Key::Enter => {
                if let Some(action) = state
                    .suggestions
                    .get(state.selected)
                    .map(|s| s.action.clone())
                {
                    run_events.write(RunCommandEvent(action));
                }

                state.input_active = false;
                state.input.clear();
                state.suggestions.clear();
            }
            _ => {}
        }
    }
}

// ── Sync backend connectivity ───────────────────────────────────────────────

fn sync_backend_status(
    backend: Option<Res<Backend>>,
    mut state: ResMut<CommandBarState>,
) {
    let connected = backend.is_some_and(|b| b.connected);
    if state.connected != connected {
        state.connected = connected;
    }
}

// ── HTML generation (Askama template) ───────────────────────────────────────

struct SuggestionView<'a> {
    selected: bool,
    icon: &'static str,
    label: &'a str,
}

#[derive(Template)]
#[template(path = "command_bar.html")]
struct CommandBarTemplate<'a> {
    width: u32,
    input_with_cursor: &'a str,
    suggestions: Vec<SuggestionView<'a>>,
    nav_icon: &'a str,
    input_active: bool,
    connected: bool,
    placeholder: &'a str,
}

fn command_bar_html(state: &CommandBarState, nav_icon: &str, blink: bool, width: u32, placeholder: &str) -> String {
    let cursor_char = if blink { "|" } else { "" };
    let input_with_cursor = format!("{}{cursor_char}", state.input);

    let suggestions: Vec<SuggestionView> = state
        .suggestions
        .iter()
        .enumerate()
        .map(|(i, sug)| SuggestionView {
            selected: i == state.selected,
            icon: sug.icon,
            label: &sug.label,
        })
        .collect();

    let tmpl = CommandBarTemplate {
        width,
        input_with_cursor: &input_with_cursor,
        suggestions,
        nav_icon,
        input_active: state.input_active,
        connected: state.connected,
        placeholder,
    };

    tmpl.render().expect("command bar template render failed")
}

// ── Sync UI (Blitz render) ──────────────────────────────────────────────────

#[derive(SystemParam)]
struct CommandBarRenderer<'w, 's> {
    render_state: ResMut<'w, CommandBarRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Node, With<CommandBarRoot>>,
    img_q: Query<'w, 's, &'static mut ImageNode, With<CommandBarImageNode>>,
    windows: Query<'w, 's, &'static Window>,
}

#[derive(SystemParam)]
struct ContextInfo<'w> {
    nav: Res<'w, NavState>,
}

impl ContextInfo<'_> {
    fn nav_icon(&self) -> &'static str {
        match self.nav.level {
            NavLevel::Cell | NavLevel::Panel => {
                // At cell/panel level, show aipe glyph
                "\u{2B23}" // ⬣
            }
            _ => "\u{2B21}", // ⬡
        }
    }

    fn placeholder(&self) -> &'static str {
        match self.nav.level {
            NavLevel::Panel => "exec, assign, install...",
            NavLevel::Cell => "exec, assign, install...",
            NavLevel::Space => "new aipe, navigate...",
            _ => "type a command...",
        }
    }
}

fn sync_command_bar_ui(
    state: Res<CommandBarState>,
    ctx: ContextInfo,
    mut renderer: CommandBarRenderer,
) {
    if !state.is_changed() {
        return;
    }

    let window_width = renderer
        .windows
        .single()
        .map(|w| w.resolution.width() as u32)
        .unwrap_or(800);

    // Center the bar in the full window width — cards float above, not beside.
    let bar_width = BAR_DEFAULT_WIDTH.min(window_width.saturating_sub(32));

    // Compute dynamic height: base 44px + suggestions when active.
    let suggestion_count = if state.input_active {
        state.suggestions.len() as u32
    } else {
        0
    };
    let dynamic_height = BAR_HEIGHT
        + if suggestion_count > 0 {
            suggestion_count * SUGGESTION_ROW_HEIGHT + 8 + 1 // 8px padding + 1px divider
        } else {
            0
        };

    let center_left = ((window_width.saturating_sub(bar_width)) / 2) as f32;

    // Update the root node position and size.
    for mut node in renderer.root_q.iter_mut() {
        node.height = Val::Px(dynamic_height as f32);
        node.left = Val::Px(center_left);
        node.bottom = Val::Px(16.0);
        node.width = Val::Px(bar_width as f32);
    }

    let nav_icon = ctx.nav_icon();
    let placeholder = ctx.placeholder();
    let html = command_bar_html(&state, nav_icon, true, bar_width, placeholder);

    let scale = renderer
        .windows
        .single()
        .map(|w| w.scale_factor())
        .unwrap_or(1.0);
    let handle = renderer.blitz.request_render(
        html,
        bar_width,
        dynamic_height,
        scale,
        &mut renderer.images,
        renderer.render_state.handle.as_ref(),
    );

    renderer.render_state.handle = Some(handle.clone());
    for mut img_node in renderer.img_q.iter_mut() {
        img_node.image = handle.clone();
    }
}
