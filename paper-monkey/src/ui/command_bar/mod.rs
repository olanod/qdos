mod actions;
mod suggestions;

use askama::Template;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use std::fmt::Write;

use crate::navigation::NavState;
use crate::ui::blitz_render;
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::{AipeCell, Space};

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
                    toggle_command_bar,
                    command_bar_input,
                    suggestions::generate_suggestions,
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
    pub open: bool,
    pub input: String,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
    /// Skip input processing on the frame the bar opens so the trigger key
    /// (Space / `/`) doesn't leak into the text field.
    just_opened: bool,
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

    // Wire operations (local ECS, not backend)
    ConnectAipes { source: String, target: String },
    DisconnectAipes { source: String, target: String },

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
struct CommandBarImage;

const MAX_SUGGESTIONS: usize = 6;
const BAR_WIDTH: u32 = 580;
const BAR_HEIGHT: u32 = 300;

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_command_bar_ui(mut commands: Commands) {
    commands
        .spawn((
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Start,
                padding: UiRect::top(Val::Percent(12.0)),
                position_type: PositionType::Absolute,
                ..default()
            },
            GlobalZIndex(900),
            Visibility::Hidden,
            CommandBarRoot,
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::default(),
                Node {
                    width: Val::Px(BAR_WIDTH as f32),
                    height: Val::Px(BAR_HEIGHT as f32),
                    ..default()
                },
                CommandBarImage,
            ));
        });
}

// ── Toggle open / close ─────────────────────────────────────────────────────

fn toggle_command_bar(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<CommandBarState>,
    focus: Res<InputFocus>,
) {
    if state.open || (focus.layer != InputLayer::Navigation && focus.layer != InputLayer::PanelNav)
    {
        return;
    }

    if keyboard.just_pressed(KeyCode::Space) || keyboard.just_pressed(KeyCode::Slash) {
        state.open = true;
        state.just_opened = true;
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
    if !state.open {
        events.clear();
        return;
    }

    if state.just_opened {
        state.just_opened = false;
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
                state.open = false;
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

                state.open = false;
                state.input.clear();
                state.suggestions.clear();
            }
            _ => {}
        }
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
    context: &'a str,
}

fn command_bar_html(state: &CommandBarState, context: &str, blink: bool) -> String {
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
        width: BAR_WIDTH,
        input_with_cursor: &input_with_cursor,
        suggestions,
        context,
    };

    tmpl.render().expect("command bar template render failed")
}

// ── Sync UI (Blitz render) ──────────────────────────────────────────────────

#[derive(SystemParam)]
struct CommandBarRenderer<'w, 's> {
    render_state: ResMut<'w, CommandBarRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Visibility, With<CommandBarRoot>>,
    img_q: Query<'w, 's, &'static mut ImageNode, With<CommandBarImage>>,
    windows: Query<'w, 's, &'static Window>,
}

#[derive(SystemParam)]
struct ContextInfo<'w, 's> {
    nav: Res<'w, NavState>,
    spaces: Query<'w, 's, &'static Space>,
    cells: Query<'w, 's, &'static AipeCell>,
}

impl ContextInfo<'_, '_> {
    fn build_context_string(&self) -> String {
        let mut s = format!("Context: {}", self.nav.level.label());

        if let Some(space_e) = self.nav.focused_space
            && let Ok(space) = self.spaces.get(space_e)
        {
            let _ = write!(s, " › Space: {}", space.name);
        }

        if let Some(cell_e) = self.nav.focused_cell
            && let Ok(cell) = self.cells.get(cell_e)
        {
            let _ = write!(s, " › Aipe: {}", cell.name);
        }

        s
    }
}

fn sync_command_bar_ui(
    state: Res<CommandBarState>,
    ctx: ContextInfo,
    mut renderer: CommandBarRenderer,
) {
    for mut vis in renderer.root_q.iter_mut() {
        *vis = if state.open {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    if !state.open || !state.is_changed() {
        return;
    }

    let context = ctx.build_context_string();
    let html = command_bar_html(&state, &context, true);

    let scale = renderer
        .windows
        .single()
        .map(|w| w.scale_factor())
        .unwrap_or(1.0);
    let handle = renderer.blitz.request_render(
        html,
        BAR_WIDTH,
        BAR_HEIGHT,
        scale,
        &mut renderer.images,
        renderer.render_state.handle.as_ref(),
    );

    renderer.render_state.handle = Some(handle.clone());
    for mut img_node in renderer.img_q.iter_mut() {
        img_node.image = handle.clone();
    }
}
