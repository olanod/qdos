use askama::Template;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::fmt::Write;

use crate::core::hex;
use crate::navigation::{NavLevel, NavState};
use crate::rendering::canvas::MainCamera;
use crate::rendering::theme;
use crate::ui::blitz_render;
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::{AipeCell, InSpace, Space, SpaceIndex, SpacePlacement};
use crate::world::wire::{self, WireConnection};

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
                    generate_suggestions,
                    sync_command_bar_ui,
                    execute_commands,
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
}

#[derive(Clone, Debug)]
pub enum CommandAction {
    CreateSpace { name: String },
    ConnectAipes { source: String, target: String },
    DisconnectAipes { source: String, target: String },
    ShowErrors,
    ShowActive,
    Noop,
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
    // Open from Navigation or PanelNav (panel open but input not focused).
    if state.open
        || (focus.layer != InputLayer::Navigation && focus.layer != InputLayer::PanelNav)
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
                let action = state
                    .suggestions
                    .get(state.selected)
                    .map(|s| s.action.clone())
                    .unwrap_or(CommandAction::Noop);

                run_events.write(RunCommandEvent(action));

                state.open = false;
                state.input.clear();
                state.suggestions.clear();
            }
            _ => {}
        }
    }
}

// ── Suggestion generation ───────────────────────────────────────────────────

/// Case-insensitive prefix strip: tries the raw input trimmed against common casings.
fn strip_command_prefix<'a>(input: &'a str, command: &str) -> Option<&'a str> {
    let trimmed = input.trim();
    // Try lowercase match first (most common), then Title Case.
    let mut capitalized = command.to_string();
    if let Some(first) = capitalized.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    trimmed
        .strip_prefix(command)
        .or_else(|| trimmed.strip_prefix(capitalized.as_str()))
        .map(|s| s.trim())
}

fn generate_suggestions(
    state: ResMut<CommandBarState>,
    _nav: Res<NavState>,
    spaces: Query<(&Space, &SpaceIndex)>,
    cells: Query<(&AipeCell, &InSpace)>,
) {
    if !state.is_changed() {
        return;
    }

    let state = state.into_inner();
    if !state.open {
        return;
    }

    state.suggestions.clear();
    let space_count = spaces.iter().count();
    let input = state.input.trim().to_lowercase();

    if input.is_empty() {
        generate_default_suggestions(state, space_count, &spaces);
        return;
    }

    generate_command_suggestions(state, &input, space_count, &spaces, &cells);

    // Fallback: offer to create a space with the typed name.
    if state.suggestions.is_empty() && !state.input.trim().is_empty() {
        let raw = state.input.trim().to_string();
        state.suggestions.push(Suggestion {
            icon: "+",
            label: format!("Create space \"{raw}\""),
            action: CommandAction::CreateSpace { name: raw },
        });
    }

    state.suggestions.truncate(MAX_SUGGESTIONS);
    if state.selected >= state.suggestions.len() {
        state.selected = 0;
    }
}

fn generate_default_suggestions(
    state: &mut CommandBarState,
    space_count: usize,
    spaces: &Query<(&Space, &SpaceIndex)>,
) {
    state.suggestions.push(Suggestion {
        icon: "+",
        label: "new space  - Create a new space".into(),
        action: CommandAction::CreateSpace {
            name: format!("Space {}", space_count + 1),
        },
    });
    state.suggestions.push(Suggestion {
        icon: "~",
        label: "connect <a> to <b>  - Wire two aipes".into(),
        action: CommandAction::Noop,
    });
    state.suggestions.push(Suggestion {
        icon: "*",
        label: "show errors  - Filter to error state".into(),
        action: CommandAction::ShowErrors,
    });
    state.suggestions.push(Suggestion {
        icon: "*",
        label: "show active  - Filter to active state".into(),
        action: CommandAction::ShowActive,
    });

    for (space, zi) in spaces.iter() {
        state.suggestions.push(Suggestion {
            icon: "*",
            label: format!("go to space \"{}\"  ({})", space.name, zi.0 + 1),
            action: CommandAction::Noop,
        });
    }

    state.suggestions.truncate(MAX_SUGGESTIONS);
}

fn generate_command_suggestions(
    state: &mut CommandBarState,
    input: &str,
    space_count: usize,
    spaces: &Query<(&Space, &SpaceIndex)>,
    cells: &Query<(&AipeCell, &InSpace)>,
) {
    // ── "new space" command ──────────────────────────────────────────────
    if input.starts_with("new space") || "new space".starts_with(input) {
        let name = strip_command_prefix(&state.input, "new space").unwrap_or("");
        if name.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "+",
                label: format!("Create space \"Space {}\"", space_count + 1),
                action: CommandAction::CreateSpace {
                    name: format!("Space {}", space_count + 1),
                },
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: "+",
                label: format!("Create space \"{name}\""),
                action: CommandAction::CreateSpace {
                    name: name.to_string(),
                },
            });
        }
    }

    // ── "connect" command ───────────────────────────────────────────────
    if input.starts_with("connect") || "connect".starts_with(input) {
        let after = strip_command_prefix(&state.input, "connect")
            .unwrap_or("")
            .to_string();
        suggest_connect(state, &after, cells);
    }

    // ── "disconnect" command ────────────────────────────────────────────
    if input.starts_with("disconnect") || "disconnect".starts_with(input) {
        let after = strip_command_prefix(&state.input, "disconnect")
            .unwrap_or("")
            .to_string();
        suggest_disconnect(state, &after);
    }

    // ── "show" commands ─────────────────────────────────────────────────
    if "show errors".starts_with(input) || input.starts_with("show errors") {
        state.suggestions.push(Suggestion {
            icon: "*",
            label: "Show errors".into(),
            action: CommandAction::ShowErrors,
        });
    }
    if "show active".starts_with(input) || input.starts_with("show active") {
        state.suggestions.push(Suggestion {
            icon: "*",
            label: "Show active".into(),
            action: CommandAction::ShowActive,
        });
    }

    // ── Fuzzy matching ──────────────────────────────────────────────────
    for (space, zi) in spaces.iter() {
        if space.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion {
                icon: "*",
                label: format!("Go to space \"{}\"  ({})", space.name, zi.0 + 1),
                action: CommandAction::Noop,
            });
        }
    }
    for (cell, _) in cells.iter() {
        if cell.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion {
                icon: "•",
                label: format!("Focus aipe \"{}\"", cell.name),
                action: CommandAction::Noop,
            });
        }
    }
}

fn suggest_connect(
    state: &mut CommandBarState,
    after: &str,
    cells: &Query<(&AipeCell, &InSpace)>,
) {
    if after.is_empty() || !after.contains(" to ") {
        state.suggestions.push(Suggestion {
            icon: "~",
            label: "connect <source> to <target>  - type names then Enter".into(),
            action: CommandAction::Noop,
        });

        if !after.is_empty() {
            let partial = after.to_lowercase();
            for (cell, _) in cells.iter() {
                if cell.name.to_lowercase().contains(&partial) {
                    state.suggestions.push(Suggestion {
                        icon: "~",
                        label: format!("connect {} to ...", cell.name),
                        action: CommandAction::Noop,
                    });
                }
            }
        }
    } else if let Some((src_name, tgt_name)) = after.split_once(" to ") {
        let src = src_name.trim();
        let tgt = tgt_name.trim();

        if !src.is_empty() && !tgt.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "~",
                label: format!("Connect \"{src}\" → \"{tgt}\""),
                action: CommandAction::ConnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            });
        }

        if !src.is_empty() {
            let tgt_lower = tgt.to_lowercase();
            for (cell, _) in cells.iter() {
                let cell_lower = cell.name.to_lowercase();
                if !tgt_lower.is_empty()
                    && cell_lower.contains(&tgt_lower)
                    && cell_lower != tgt_lower
                {
                    state.suggestions.push(Suggestion {
                        icon: "~",
                        label: format!("Connect \"{src}\" → \"{}\"", cell.name),
                        action: CommandAction::ConnectAipes {
                            source: src.to_string(),
                            target: cell.name.clone(),
                        },
                    });
                }
            }
        }
    }
}

fn suggest_disconnect(state: &mut CommandBarState, after: &str) {
    if after.is_empty() || !after.contains(" from ") {
        state.suggestions.push(Suggestion {
            icon: "x",
            label: "disconnect <source> from <target>  - remove a wire".into(),
            action: CommandAction::Noop,
        });
    } else if let Some((src_name, tgt_name)) = after.split_once(" from ") {
        let src = src_name.trim();
        let tgt = tgt_name.trim();
        if !src.is_empty() && !tgt.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "x",
                label: format!("Disconnect \"{src}\" ✕ \"{tgt}\""),
                action: CommandAction::DisconnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            });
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

/// Groups the queries/resources needed to render the command bar image.
#[derive(SystemParam)]
struct CommandBarRenderer<'w, 's> {
    render_state: ResMut<'w, CommandBarRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    root_q: Query<'w, 's, &'static mut Visibility, With<CommandBarRoot>>,
    img_q: Query<'w, 's, &'static mut ImageNode, With<CommandBarImage>>,
    windows: Query<'w, 's, &'static Window>,
}

/// Groups read-only params for building the context string.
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

// ── Command execution ───────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn execute_commands(
    mut events: MessageReader<RunCommandEvent>,
    mut commands: Commands,
    _meshes: ResMut<Assets<Mesh>>,
    _materials: ResMut<Assets<StandardMaterial>>,
    mut nav: ResMut<NavState>,
    mut placement: ResMut<SpacePlacement>,
    camera_q: Query<&Transform, With<MainCamera>>,
    spaces: Query<(&SpaceIndex, &Transform), With<Space>>,
    cell_query: Query<(Entity, &AipeCell)>,
    wire_query: Query<(Entity, &WireConnection)>,
) {
    for RunCommandEvent(action) in events.read() {
        match action {
            CommandAction::CreateSpace { name } => {
                start_placement(name, &mut nav, &mut placement, &camera_q, &spaces);
            }
            CommandAction::ConnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);
                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        wire::create_wire(&mut commands, s, t);
                        info!("Connected \"{source}\" → \"{target}\"");
                    }
                    (None, _) => warn!("Could not find aipe named \"{source}\""),
                    (_, None) => warn!("Could not find aipe named \"{target}\""),
                }
            }
            CommandAction::DisconnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);
                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        if wire::remove_wire(&mut commands, &wire_query, s, t) {
                            info!("Disconnected \"{source}\" ✕ \"{target}\"");
                        } else {
                            warn!("No wire found from \"{source}\" to \"{target}\"");
                        }
                    }
                    (None, _) => warn!("Could not find aipe named \"{source}\""),
                    (_, None) => warn!("Could not find aipe named \"{target}\""),
                }
            }
            CommandAction::ShowErrors => info!("Show errors (not yet implemented)"),
            CommandAction::ShowActive => info!("Show active (not yet implemented)"),
            CommandAction::Noop => {}
        }
    }
}

fn start_placement(
    name: &str,
    nav: &mut NavState,
    placement: &mut SpacePlacement,
    camera_q: &Query<&Transform, With<MainCamera>>,
    spaces: &Query<(&SpaceIndex, &Transform), With<Space>>,
) {
    let cam_tf = camera_q.single().copied().unwrap_or(Transform::IDENTITY);

    // Project camera onto z=0 plane to find board center.
    let fwd = *cam_tf.forward();
    let board_center = if fwd.z.abs() > 1e-6 {
        let hit = cam_tf.translation + fwd * (-cam_tf.translation.z / fwd.z);
        hit.truncate()
    } else {
        cam_tf.translation.truncate()
    };

    let (qf, rf) = hex::pixel_to_axial(board_center, theme::GRID_HEX_RADIUS);
    let (start_q, start_r) = hex::axial_round(qf, rf);

    let occupied: Vec<(i32, i32)> = spaces
        .iter()
        .map(|(_, tf)| {
            let p = tf.translation.truncate();
            let (qf, rf) = hex::pixel_to_axial(p, theme::GRID_HEX_RADIUS);
            hex::axial_round(qf, rf)
        })
        .collect();

    let (cq, cr) = if occupied.contains(&(start_q, start_r)) {
        (1..=10)
            .flat_map(|ring| hex::hex_ring(start_q, start_r, ring))
            .find(|cell| !occupied.contains(cell))
            .unwrap_or((start_q, start_r))
    } else {
        (start_q, start_r)
    };

    placement.active = true;
    placement.confirmed = false;
    placement.name = name.to_string();
    placement.cursor_q = cq;
    placement.cursor_r = cr;

    nav.level = NavLevel::Home;
    info!("Placement mode for space \"{name}\"");
}
