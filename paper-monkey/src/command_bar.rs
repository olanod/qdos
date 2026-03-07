use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;

use crate::canvas::MainCamera;
use crate::focus::NavState;
use crate::theme;
use crate::zone::{AipeCell, InZone, Zone, ZoneIndex};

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

#[derive(Resource)]
pub struct CommandBarState {
    pub open: bool,
    pub input: String,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
    /// Skip input processing on the frame the bar opens so the trigger key
    /// (Space / `/`) doesn't leak into the text field.
    just_opened: bool,
}

impl Default for CommandBarState {
    fn default() -> Self {
        Self {
            open: false,
            input: String::new(),
            suggestions: Vec::new(),
            selected: 0,
            just_opened: false,
        }
    }
}

// ── Data types ──────────────────────────────────────────────────────────────

pub struct Suggestion {
    pub icon: &'static str,
    pub label: String,
    pub action: CommandAction,
}

#[derive(Clone, Debug)]
pub enum CommandAction {
    CreateZone { name: String },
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
                            Text::new("▎"),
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

fn toggle_command_bar(keyboard: Res<ButtonInput<KeyCode>>, mut state: ResMut<CommandBarState>) {
    if state.open {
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
            Key::ArrowDown | Key::Tab => {
                if !state.suggestions.is_empty() {
                    state.selected = (state.selected + 1) % state.suggestions.len();
                }
            }
            Key::ArrowUp => {
                if !state.suggestions.is_empty() {
                    state.selected = if state.selected == 0 {
                        state.suggestions.len() - 1
                    } else {
                        state.selected - 1
                    };
                }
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
    zones: Query<(&Zone, &ZoneIndex)>,
    cells: Query<(&AipeCell, &InZone)>,
) {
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
            label: "new zone <name>  — Create a new zone".into(),
            action: CommandAction::Noop,
        });
        state.suggestions.push(Suggestion {
            icon: "⬡",
            label: "show errors  — Filter to error state".into(),
            action: CommandAction::ShowErrors,
        });
        state.suggestions.push(Suggestion {
            icon: "⬡",
            label: "show active  — Filter to active state".into(),
            action: CommandAction::ShowActive,
        });

        // List existing zones for quick navigation.
        for (zone, zi) in zones.iter() {
            state.suggestions.push(Suggestion {
                icon: "⬡",
                label: format!("go to zone \"{}\"  ({})", zone.name, zi.0 + 1),
                action: CommandAction::Noop,
            });
        }

        state.suggestions.truncate(MAX_SUGGESTIONS);
        return;
    }

    // ── "new zone" command ──────────────────────────────────────────────
    if input.starts_with("new zone") || "new zone".starts_with(&input) {
        let name = state
            .input
            .trim()
            .strip_prefix("new zone")
            .or_else(|| state.input.trim().strip_prefix("New zone"))
            .or_else(|| state.input.trim().strip_prefix("New Zone"))
            .unwrap_or("")
            .trim();

        if name.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "+",
                label: "new zone <name>  — type a name then Enter".into(),
                action: CommandAction::Noop,
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: "+",
                label: format!("Create zone \"{}\"", name),
                action: CommandAction::CreateZone {
                    name: name.to_string(),
                },
            });
        }
    }

    // ── "show" commands ─────────────────────────────────────────────────
    if "show errors".starts_with(&input) || input.starts_with("show errors") {
        state.suggestions.push(Suggestion {
            icon: "⬡",
            label: "Show errors".into(),
            action: CommandAction::ShowErrors,
        });
    }
    if "show active".starts_with(&input) || input.starts_with("show active") {
        state.suggestions.push(Suggestion {
            icon: "⬡",
            label: "Show active".into(),
            action: CommandAction::ShowActive,
        });
    }

    // ── Zone name fuzzy matching ────────────────────────────────────────
    for (zone, zi) in zones.iter() {
        if zone.name.to_lowercase().contains(&input) {
            state.suggestions.push(Suggestion {
                icon: "⬡",
                label: format!("Go to zone \"{}\"  ({})", zone.name, zi.0 + 1),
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

    // If nothing matched but there's text, offer to create a zone with that name.
    if state.suggestions.is_empty() && !state.input.trim().is_empty() {
        let raw = state.input.trim().to_string();
        state.suggestions.push(Suggestion {
            icon: "+",
            label: format!("Create zone \"{}\"", raw),
            action: CommandAction::CreateZone { name: raw },
        });
    }

    state.suggestions.truncate(MAX_SUGGESTIONS);

    // Clamp selection.
    if state.selected >= state.suggestions.len() {
        state.selected = 0;
    }
}

// ── Sync UI ─────────────────────────────────────────────────────────────────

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
    zones: Query<&Zone>,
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
                "▸ "
            } else {
                "  "
            };
            **text = format!("{} {}  {}", prefix, sug.icon, sug.label);
        }
    }

    // ── Context hint ────────────────────────────────────────────────────
    for mut text in hint_q.iter_mut() {
        let ctx = build_context_string(&nav, &zones, &cells);
        **text = ctx;
    }
}

fn build_context_string(nav: &NavState, zones: &Query<&Zone>, cells: &Query<&AipeCell>) -> String {
    let mut parts = vec!["Context:".to_string()];

    parts.push(format!("{}", nav.level.label()));

    if let Some(zone_e) = nav.focused_zone {
        if let Ok(zone) = zones.get(zone_e) {
            parts.push(format!("› Zone: {}", zone.name));
        }
    }

    if let Some(cell_e) = nav.focused_cell {
        if let Ok(cell) = cells.get(cell_e) {
            parts.push(format!("› Aipe: {}", cell.name));
        }
    }

    parts.join(" ")
}

// ── Command execution ───────────────────────────────────────────────────────

fn execute_commands(
    mut events: MessageReader<RunCommandEvent>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut nav: ResMut<NavState>,
    camera_q: Query<&Transform, With<MainCamera>>,
    zones: Query<&ZoneIndex, With<Zone>>,
) {
    for RunCommandEvent(action) in events.read() {
        match action {
            CommandAction::CreateZone { name } => {
                // Pick the next zone index.
                let next_idx = zones
                    .iter()
                    .map(|zi| zi.0)
                    .max()
                    .map(|m| m + 1)
                    .unwrap_or(0);

                // Place new zone near the camera center, offset a little.
                let cam_pos = camera_q
                    .single()
                    .map(|tf| tf.translation.truncate())
                    .unwrap_or(Vec2::ZERO);
                let offset = Vec2::new(
                    (next_idx as f32 * 47.0) % 200.0 - 100.0,
                    (next_idx as f32 * 31.0) % 160.0 - 80.0,
                );
                let position = cam_pos + offset;

                // Pick a tint (cycle through palette).
                let tint_index = next_idx % theme::ZONE_TINTS.len();

                // Small random-ish tilt based on index.
                let tilt_options = [-2.1_f32, 1.7, -1.4, 2.5, -1.9, 1.2, -2.3, 1.8];
                let rotation_deg = tilt_options[next_idx % tilt_options.len()];

                let zone_entity = crate::zone::spawn_empty_zone(
                    &mut commands,
                    &mut meshes,
                    &mut materials,
                    name,
                    position,
                    tint_index,
                    rotation_deg,
                    next_idx,
                );

                // Focus the new zone.
                nav.focused_zone = Some(zone_entity);
                nav.level = crate::focus::NavLevel::Zone;

                info!("Created zone \"{}\" at {:?}", name, position);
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
