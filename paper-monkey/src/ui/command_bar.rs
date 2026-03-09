use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;

use crate::rendering::canvas::MainCamera;
use crate::navigation::NavState;
use crate::rendering::theme;
use crate::world::wire::{self, WireConnection};
use crate::world::space::{AipeCell, InSpace, Space, SpaceIndex, SpacePlacement};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct CommandBarPlugin;

impl Plugin for CommandBarPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CommandBarState::default())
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
struct CommandBarPanel;

#[derive(Component)]
struct InputText;

#[derive(Component)]
struct CursorBlink;

#[derive(Component)]
struct SuggestionNode(usize);

#[derive(Component)]
struct SuggestionLabel(usize);

#[derive(Component)]
struct ContextHint;

const MAX_SUGGESTIONS: usize = 6;

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_command_bar_ui(mut commands: Commands) {
    let panel_bg = Color::srgb(0.98, 0.97, 0.95);
    let border_color = theme::darken(theme::CANVAS_BG, 0.12);
    let divider_color = theme::darken(theme::CANVAS_BG, 0.08);

    // ── Root overlay (full-screen, centers panel) ───────────────────────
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
            // ── Panel ───────────────────────────────────────────────────
            root.spawn((
                Node {
                    width: Val::Px(580.0),
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(Val::Px(0.0)),
                    border: UiRect::all(Val::Px(1.5)),
                    ..default()
                },
                BackgroundColor(panel_bg),
                BorderColor::all(border_color),
                BorderRadius::all(Val::Px(10.0)),
                CommandBarPanel,
            ))
            .with_children(|panel| {
                // ── Input row ───────────────────────────────────────────
                panel
                    .spawn(Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(Val::Px(16.0), Val::Px(14.0)),
                        ..default()
                    })
                    .with_children(|row| {
                        // Prefix "/"
                        row.spawn((
                            Text::new("/  "),
                            TextFont {
                                font_size: 15.0,
                                ..default()
                            },
                            TextColor(theme::TEXT_SECONDARY),
                        ));

                        // Editable input text
                        row.spawn((
                            Text::new(""),
                            TextFont {
                                font_size: 15.0,
                                ..default()
                            },
                            TextColor(theme::TEXT_PRIMARY),
                            InputText,
                        ));

                        // Blinking cursor
                        row.spawn((
                            Text::new("|"),
                            TextFont {
                                font_size: 15.0,
                                ..default()
                            },
                            TextColor(theme::FOCUS_RING),
                            CursorBlink,
                        ));
                    });

                // ── Divider ─────────────────────────────────────────────
                panel.spawn((
                    Node {
                        width: Val::Percent(100.0),
                        height: Val::Px(1.0),
                        ..default()
                    },
                    BackgroundColor(divider_color),
                ));

                // ── Suggestions container ───────────────────────────────
                panel
                    .spawn(Node {
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::axes(Val::Px(4.0), Val::Px(4.0)),
                        ..default()
                    })
                    .with_children(|container| {
                        for i in 0..MAX_SUGGESTIONS {
                            container
                                .spawn((
                                    Node {
                                        flex_direction: FlexDirection::Row,
                                        align_items: AlignItems::Center,
                                        padding: UiRect::axes(Val::Px(12.0), Val::Px(8.0)),
                                        width: Val::Percent(100.0),
                                        ..default()
                                    },
                                    BackgroundColor(Color::NONE),
                                    BorderRadius::all(Val::Px(6.0)),
                                    SuggestionNode(i),
                                    Visibility::Hidden,
                                ))
                                .with_children(|row| {
                                    row.spawn((
                                        Text::new(""),
                                        TextFont {
                                            font_size: 13.0,
                                            ..default()
                                        },
                                        TextColor(theme::TEXT_PRIMARY),
                                        SuggestionLabel(i),
                                    ));
                                });
                        }
                    });

                // ── Divider ─────────────────────────────────────────────
                panel.spawn((
                    Node {
                        width: Val::Percent(100.0),
                        height: Val::Px(1.0),
                        ..default()
                    },
                    BackgroundColor(divider_color),
                ));

                // ── Context hint ────────────────────────────────────────
                panel
                    .spawn((Node {
                        padding: UiRect::axes(Val::Px(16.0), Val::Px(10.0)),
                        ..default()
                    },))
                    .with_children(|hint_row| {
                        hint_row.spawn((
                            Text::new("Context: Canvas"),
                            TextFont {
                                font_size: 11.0,
                                ..default()
                            },
                            TextColor(theme::TEXT_SECONDARY),
                            ContextHint,
                        ));
                    });
            });
        });
}

// ── Toggle open / close ─────────────────────────────────────────────────────

fn toggle_command_bar(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<CommandBarState>,
    wire_mode: Res<crate::world::wire::WireModeState>,
    placement: Res<SpacePlacement>,
) {
    if state.open {
        return;
    }

    // Don't open the command bar while wire mode or placement mode is
    // active — those modes own keyboard input.
    if wire_mode.active || placement.active {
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

    // On the frame we just opened, drain events without processing so the
    // trigger key (Space / Slash) doesn't land in the input buffer.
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

fn generate_suggestions(
    state: ResMut<CommandBarState>,
    _nav: Res<NavState>,
    spaces: Query<(&Space, &SpaceIndex)>,
    cells: Query<(&AipeCell, &InSpace)>,
) {
    let space_count = spaces.iter().count();
    // Only regenerate when the input or open-state changed.
    if !state.is_changed() {
        return;
    }

    let state = state.into_inner();

    if !state.open {
        return;
    }

    state.suggestions.clear();

    let input = state.input.trim().to_lowercase();

    if input.is_empty() {
        // Default suggestions when input is empty.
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

        // List existing spaces for quick navigation.
        for (space, zi) in spaces.iter() {
            state.suggestions.push(Suggestion {
                icon: "*",
                label: format!("go to space \"{}\"  ({})", space.name, zi.0 + 1),
                action: CommandAction::Noop,
            });
        }

        state.suggestions.truncate(MAX_SUGGESTIONS);
        return;
    }

    // ── "new space" command ──────────────────────────────────────────────
    if input.starts_with("new space") || "new space".starts_with(&input) {
        let name = state
            .input
            .trim()
            .strip_prefix("new space")
            .or_else(|| state.input.trim().strip_prefix("New space"))
            .or_else(|| state.input.trim().strip_prefix("New Space"))
            .unwrap_or("")
            .trim();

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
                label: format!("Create space \"{}\"", name),
                action: CommandAction::CreateSpace {
                    name: name.to_string(),
                },
            });
        }
    }

    // ── "connect" command ───────────────────────────────────────────────
    if input.starts_with("connect") || "connect".starts_with(&input) {
        // Parse "connect <source> to <target>"
        let after = state
            .input
            .trim()
            .strip_prefix("connect")
            .or_else(|| state.input.trim().strip_prefix("Connect"))
            .unwrap_or("")
            .trim();

        if after.is_empty() || !after.contains(" to ") {
            // Show hint or fuzzy-match cell names for source.
            state.suggestions.push(Suggestion {
                icon: "~",
                label: "connect <source> to <target>  - type names then Enter".into(),
                action: CommandAction::Noop,
            });

            // If there's a partial source name, suggest matching cells.
            if !after.is_empty() {
                let partial = after.to_lowercase();
                for (cell, _iz) in cells.iter() {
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
                    label: format!("Connect \"{}\" → \"{}\"", src, tgt),
                    action: CommandAction::ConnectAipes {
                        source: src.to_string(),
                        target: tgt.to_string(),
                    },
                });
            }

            // Also suggest matching target names.
            if !src.is_empty() {
                let tgt_lower = tgt.to_lowercase();
                for (cell, _iz) in cells.iter() {
                    if !tgt_lower.is_empty()
                        && cell.name.to_lowercase().contains(&tgt_lower)
                        && cell.name.to_lowercase() != tgt_lower
                    {
                        state.suggestions.push(Suggestion {
                            icon: "~",
                            label: format!("Connect \"{}\" → \"{}\"", src, cell.name),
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

    // ── "disconnect" command ────────────────────────────────────────────
    if input.starts_with("disconnect") || "disconnect".starts_with(&input) {
        let after = state
            .input
            .trim()
            .strip_prefix("disconnect")
            .or_else(|| state.input.trim().strip_prefix("Disconnect"))
            .unwrap_or("")
            .trim();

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
                    label: format!("Disconnect \"{}\" ✕ \"{}\"", src, tgt),
                    action: CommandAction::DisconnectAipes {
                        source: src.to_string(),
                        target: tgt.to_string(),
                    },
                });
            }
        }
    }

    // ── "show" commands ─────────────────────────────────────────────────
    if "show errors".starts_with(&input) || input.starts_with("show errors") {
        state.suggestions.push(Suggestion {
            icon: "*",
            label: "Show errors".into(),
            action: CommandAction::ShowErrors,
        });
    }
    if "show active".starts_with(&input) || input.starts_with("show active") {
        state.suggestions.push(Suggestion {
            icon: "*",
            label: "Show active".into(),
            action: CommandAction::ShowActive,
        });
    }

    // ── Space name fuzzy matching ────────────────────────────────────────
    for (space, zi) in spaces.iter() {
        if space.name.to_lowercase().contains(&input) {
            state.suggestions.push(Suggestion {
                icon: "*",
                label: format!("Go to space \"{}\"  ({})", space.name, zi.0 + 1),
                action: CommandAction::Noop,
            });
        }
    }

    // ── Aipe name fuzzy matching ────────────────────────────────────────
    for (cell, _iz) in cells.iter() {
        if cell.name.to_lowercase().contains(&input) {
            state.suggestions.push(Suggestion {
                icon: "•",
                label: format!("Focus aipe \"{}\"", cell.name),
                action: CommandAction::Noop,
            });
        }
    }

    // If nothing matched but there's text, offer to create a space with that name.
    if state.suggestions.is_empty() && !state.input.trim().is_empty() {
        let raw = state.input.trim().to_string();
        state.suggestions.push(Suggestion {
            icon: "+",
            label: format!("Create space \"{}\"", raw),
            action: CommandAction::CreateSpace { name: raw },
        });
    }

    state.suggestions.truncate(MAX_SUGGESTIONS);

    // Clamp selection.
    if state.selected >= state.suggestions.len() {
        state.selected = 0;
    }
}

// ── Sync UI ─────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_command_bar_ui(
    state: Res<CommandBarState>,
    nav: Res<NavState>,
    time: Res<Time>,
    mut root_q: Query<&mut Visibility, With<CommandBarRoot>>,
    mut input_q: Query<
        &mut Text,
        (
            With<InputText>,
            Without<ContextHint>,
            Without<SuggestionLabel>,
            Without<CursorBlink>,
        ),
    >,
    mut cursor_q: Query<&mut TextColor, With<CursorBlink>>,
    mut sug_node_q: Query<
        (&SuggestionNode, &mut Visibility, &mut BackgroundColor),
        Without<CommandBarRoot>,
    >,
    mut sug_label_q: Query<
        (&SuggestionLabel, &mut Text),
        (
            Without<InputText>,
            Without<ContextHint>,
            Without<CursorBlink>,
        ),
    >,
    mut hint_q: Query<
        &mut Text,
        (
            With<ContextHint>,
            Without<InputText>,
            Without<SuggestionLabel>,
            Without<CursorBlink>,
        ),
    >,
    spaces: Query<&Space>,
    cells: Query<&AipeCell>,
) {
    // ── Show / hide root ────────────────────────────────────────────────
    for mut vis in root_q.iter_mut() {
        *vis = if state.open {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    if !state.open {
        // Clear all child content so nothing lingers if visibility
        // propagation has a one-frame delay.
        for mut text in input_q.iter_mut() {
            **text = String::new();
        }
        for mut color in cursor_q.iter_mut() {
            *color = TextColor(Color::NONE);
        }
        for (_, mut vis, _) in sug_node_q.iter_mut() {
            *vis = Visibility::Hidden;
        }
        for (_, mut text) in sug_label_q.iter_mut() {
            **text = String::new();
        }
        for mut text in hint_q.iter_mut() {
            **text = String::new();
        }
        return;
    }

    // ── Input text ──────────────────────────────────────────────────────
    for mut text in input_q.iter_mut() {
        **text = state.input.clone();
    }

    // ── Cursor blink ────────────────────────────────────────────────────
    let blink = ((time.elapsed_secs() * 2.5).sin() > 0.0) as u8 as f32;
    let amber = theme::FOCUS_RING.to_srgba();
    for mut color in cursor_q.iter_mut() {
        *color = TextColor(Color::srgba(amber.red, amber.green, amber.blue, blink));
    }

    // ── Suggestions ─────────────────────────────────────────────────────
    let highlight_bg = Color::srgba(amber.red, amber.green, amber.blue, 0.12);

    for (node, mut vis, mut bg) in sug_node_q.iter_mut() {
        if node.0 < state.suggestions.len() {
            *vis = Visibility::Visible;
            *bg = if node.0 == state.selected {
                BackgroundColor(highlight_bg)
            } else {
                BackgroundColor(Color::NONE)
            };
        } else {
            *vis = Visibility::Hidden;
        }
    }

    for (label, mut text) in sug_label_q.iter_mut() {
        if let Some(sug) = state.suggestions.get(label.0) {
            let prefix = if label.0 == state.selected {
                "> "
            } else {
                "  "
            };
            **text = format!("{} {}  {}", prefix, sug.icon, sug.label);
        }
    }

    // ── Context hint ────────────────────────────────────────────────────
    for mut text in hint_q.iter_mut() {
        **text = build_context_string(&nav, &spaces, &cells);
    }
}

fn build_context_string(nav: &NavState, spaces: &Query<&Space>, cells: &Query<&AipeCell>) -> String {
    let mut parts = vec!["Context:".to_string(), nav.level.label().to_string()];

    if let Some(space_e) = nav.focused_space
        && let Ok(space) = spaces.get(space_e)
    {
        parts.push(format!("› Space: {}", space.name));
    }

    if let Some(cell_e) = nav.focused_cell
        && let Ok(cell) = cells.get(cell_e)
    {
        parts.push(format!("› Aipe: {}", cell.name));
    }

    parts.join(" ")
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
                // Compute starting cursor position: the grid cell nearest
                // to the camera centre that isn't already occupied.
                let cam_pos = camera_q
                    .single()
                    .map(|tf| tf.translation.truncate())
                    .unwrap_or(Vec2::ZERO);

                // Project camera position onto the canvas (ray → z=0).
                let fwd = camera_q
                    .single()
                    .map(|tf| *tf.forward())
                    .unwrap_or(-Vec3::Z);
                let board_center = if fwd.z.abs() > 1e-6 {
                    let cam3 = camera_q
                        .single()
                        .map(|tf| tf.translation)
                        .unwrap_or(Vec3::ZERO);
                    let hit = cam3 + fwd * (-cam3.z / fwd.z);
                    hit.truncate()
                } else {
                    cam_pos
                };

                let (qf, rf) = crate::core::hex::pixel_to_axial(board_center, theme::GRID_HEX_RADIUS);
                let (start_q, start_r) = crate::core::hex::axial_round(qf, rf);

                // Collect occupied cells.
                let occupied: Vec<(i32, i32)> = spaces
                    .iter()
                    .map(|(_, tf)| {
                        let p = tf.translation.truncate();
                        let (qf2, rf2) = crate::core::hex::pixel_to_axial(p, theme::GRID_HEX_RADIUS);
                        crate::core::hex::axial_round(qf2, rf2)
                    })
                    .collect();

                // If the starting cell is occupied, spiral outward to find a free one.
                let (cq, cr) = if occupied.contains(&(start_q, start_r)) {
                    (1..=10)
                        .flat_map(|ring| crate::core::hex::hex_ring(start_q, start_r, ring))
                        .find(|cell| !occupied.contains(cell))
                        .unwrap_or((start_q, start_r))
                } else {
                    (start_q, start_r)
                };

                // Activate placement mode — the focus module takes over input.
                placement.active = true;
                placement.confirmed = false;
                placement.name = name.clone();
                placement.cursor_q = cq;
                placement.cursor_r = cr;

                // Return to canvas level so the placement cursor is visible.
                nav.level = crate::navigation::NavLevel::Home;

                info!("Placement mode for space \"{}\"", name);
            }
            CommandAction::ConnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);

                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        wire::create_wire(&mut commands, s, t);
                        info!("Connected \"{}\" → \"{}\"", source, target);
                    }
                    (None, _) => {
                        warn!("Could not find aipe named \"{}\"", source);
                    }
                    (_, None) => {
                        warn!("Could not find aipe named \"{}\"", target);
                    }
                }
            }
            CommandAction::DisconnectAipes { source, target } => {
                let src_e = wire::find_cell_by_name(source, &cell_query);
                let tgt_e = wire::find_cell_by_name(target, &cell_query);

                match (src_e, tgt_e) {
                    (Some(s), Some(t)) => {
                        if wire::remove_wire(&mut commands, &wire_query, s, t) {
                            info!("Disconnected \"{}\" ✕ \"{}\"", source, target);
                        } else {
                            warn!("No wire found from \"{}\" to \"{}\"", source, target);
                        }
                    }
                    (None, _) => {
                        warn!("Could not find aipe named \"{}\"", source);
                    }
                    (_, None) => {
                        warn!("Could not find aipe named \"{}\"", target);
                    }
                }
            }
            CommandAction::ShowErrors => {
                info!("Show errors (not yet implemented)");
            }
            CommandAction::ShowActive => {
                info!("Show active (not yet implemented)");
            }
            CommandAction::Noop => {}
        }
    }
}
