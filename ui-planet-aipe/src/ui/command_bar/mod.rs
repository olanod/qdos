mod actions;
mod suggestions;
mod template;

use crate::backend::Backend;
use crate::navigation::NavState;
use crate::ui::blitz_render;
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::ui::layout::{BAR_HEIGHT, SUGGESTION_ROW_HEIGHT, UI_MAX_WIDTH, UiLayout};
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;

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
    last_height: u32,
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

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_command_bar_ui(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(16.0),
                width: Val::Px(UI_MAX_WIDTH as f32),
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
    keyboard: Res<ButtonInput<KeyCode>>,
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

        let alt = keyboard.pressed(KeyCode::AltLeft) || keyboard.pressed(KeyCode::AltRight);

        match &event.logical_key {
            // Alt+N / Alt+E: cycle suggestions (Colemak-DH down/up).
            Key::Character(c) if alt && !state.suggestions.is_empty() => {
                match c.as_str() {
                    "n" => state.selected = (state.selected + 1) % state.suggestions.len(),
                    "e" => state.selected = if state.selected == 0 { state.suggestions.len() - 1 } else { state.selected - 1 },
                    _ => {}
                }
            }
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

fn sync_backend_status(backend: Option<Res<Backend>>, mut state: ResMut<CommandBarState>) {
    let connected = backend.is_some_and(|b| b.connected);
    if state.connected != connected {
        state.connected = connected;
    }
}

// ── Sync UI (Blitz render) ──────────────────────────────────────────────────

#[derive(SystemParam)]
struct CommandBarRenderer<'w, 's> {
    render_state: ResMut<'w, CommandBarRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Node, With<CommandBarRoot>>,
    img_q: Query<'w, 's, &'static mut ImageNode, With<CommandBarImageNode>>,
}

fn sync_command_bar_ui(
    state: Res<CommandBarState>,
    layout: Res<UiLayout>,
    nav: Res<NavState>,
    mut renderer: CommandBarRenderer,
) {
    if !state.is_changed() && !layout.is_changed() {
        return;
    }

    let bar_width = layout.width;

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

    // Update the root node position and size.
    for mut node in renderer.root_q.iter_mut() {
        node.height = Val::Px(dynamic_height as f32);
        node.left = Val::Px(layout.center_left);
        node.bottom = Val::Px(16.0);
        node.width = Val::Px(bar_width as f32);
    }

    let nav_icon = template::nav_icon(&nav);
    let placeholder = template::placeholder(&nav);
    let html = template::command_bar_html(
        &state,
        nav_icon,
        true,
        bar_width,
        dynamic_height,
        placeholder,
    );

    // If the bar height changed, discard the old handle to avoid stretching
    // the previous texture into the new dimensions while the render is in flight.
    let existing = renderer
        .render_state
        .handle
        .as_ref()
        .filter(|_| renderer.render_state.last_height == dynamic_height);
    let handle = renderer.blitz.request_render(
        html,
        bar_width,
        dynamic_height,
        layout.scale_factor,
        &mut renderer.images,
        existing,
    );
    renderer.render_state.last_height = dynamic_height;

    renderer.render_state.handle = Some(handle.clone());
    for mut img_node in renderer.img_q.iter_mut() {
        img_node.image = handle.clone();
    }
}
