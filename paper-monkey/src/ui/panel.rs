use bevy::input::ButtonState;
use bevy::input::keyboard::Key;
use bevy::prelude::*;

use crate::ui::command_bar::CommandBarState;
use crate::navigation::{NavLevel, NavState};
use crate::rendering::theme;
use crate::world::space::{AipeCell, AipeStatus, InSpace, Space};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct PanelPlugin;

impl Plugin for PanelPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PanelState::default())
            .add_systems(Startup, spawn_panel_ui)
            .add_systems(
                Update,
                (
                    panel_lifecycle,
                    panel_input,
                    panel_slide_animation,
                    sync_panel_ui,
                )
                    .chain(),
            );
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

#[derive(Resource)]
pub struct PanelState {
    /// Which aipe entity the panel is showing (mirrors NavState::focused_cell
    /// at the moment the panel opened).
    pub showing: Option<Entity>,
    /// Current active tab.
    pub active_tab: PanelTab,
    /// Chat messages (mock data for now).
    pub chat_messages: Vec<ChatMessage>,
    /// Current chat input buffer.
    pub chat_input: String,
    /// Slide animation progress: 0.0 = fully off-screen, 1.0 = fully visible.
    pub slide_t: f32,
    /// Target slide value (0 or 1).
    pub slide_target: f32,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            showing: None,
            active_tab: PanelTab::Chat,
            chat_messages: Vec::new(),
            chat_input: String::new(),
            slide_t: 0.0,
            slide_target: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelTab {
    #[default]
    Chat,
    Config,
    Connections,
    Log,
}

impl PanelTab {
    pub fn label(self) -> &'static str {
        match self {
            PanelTab::Chat => "Chat",
            PanelTab::Config => "Config",
            PanelTab::Connections => "Connections",
            PanelTab::Log => "Log",
        }
    }

    pub fn all() -> &'static [PanelTab] {
        &[
            PanelTab::Chat,
            PanelTab::Config,
            PanelTab::Connections,
            PanelTab::Log,
        ]
    }

    pub fn next(self) -> PanelTab {
        match self {
            PanelTab::Chat => PanelTab::Config,
            PanelTab::Config => PanelTab::Connections,
            PanelTab::Connections => PanelTab::Log,
            PanelTab::Log => PanelTab::Chat,
        }
    }
}

pub struct ChatMessage {
    pub from_user: bool,
    pub text: String,
}

// ── UI marker components ────────────────────────────────────────────────────

#[derive(Component)]
struct PanelRoot;

#[derive(Component)]
struct PanelHeaderName;

#[derive(Component)]
struct PanelHeaderGlyph;

#[derive(Component)]
struct PanelMetaText;

#[derive(Component)]
struct PanelTaskText;

#[derive(Component)]
struct PanelChatArea;

#[derive(Component)]
struct PanelChatContent;

#[derive(Component)]
struct PanelInputText;

#[derive(Component)]
struct PanelInputCursor;

#[derive(Component)]
struct PanelTabButton(PanelTab);

// ── Constants ───────────────────────────────────────────────────────────────

const PANEL_WIDTH: f32 = 420.0;
const SLIDE_SPEED: f32 = 8.0; // ~180ms at 60fps (ease-out feel)

// ── Spawn UI ────────────────────────────────────────────────────────────────

fn spawn_panel_ui(mut commands: Commands) {
    let bg = Color::srgb(0.975, 0.965, 0.950);
    let border = theme::darken(theme::CANVAS_BG, 0.10);
    let divider = theme::darken(theme::CANVAS_BG, 0.07);
    let input_bg = Color::srgb(0.96, 0.95, 0.94);

    // Root — absolute-positioned on the right edge, full height.
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(-PANEL_WIDTH), // starts off-screen
                top: Val::Px(0.0),
                width: Val::Px(PANEL_WIDTH),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                border: UiRect::left(Val::Px(1.5)),
                ..default()
            },
            BackgroundColor(bg),
            BorderColor::all(border),
            GlobalZIndex(800),
            Visibility::Visible,
            PanelRoot,
        ))
        .with_children(|panel| {
            // ── Header ──────────────────────────────────────────────
            panel
                .spawn(Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(16.0), Val::Px(14.0)),
                    column_gap: Val::Px(10.0),
                    ..default()
                })
                .with_children(|header| {
                    // Glyph
                    header.spawn((
                        Text::new("??"),
                        TextFont {
                            font_size: 18.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_PRIMARY),
                        PanelHeaderGlyph,
                    ));

                    // Name
                    header.spawn((
                        Text::new("-"),
                        TextFont {
                            font_size: 16.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_PRIMARY),
                        PanelHeaderName,
                    ));
                });

            // ── Meta line (space + status) ───────────────────────────
            panel
                .spawn(Node {
                    padding: UiRect::new(Val::Px(16.0), Val::Px(16.0), Val::Px(0.0), Val::Px(10.0)),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn((
                        Text::new("Space: - / Status: -"),
                        TextFont {
                            font_size: 12.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_SECONDARY),
                        PanelMetaText,
                    ));
                });

            // Divider
            panel.spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(1.0),
                    ..default()
                },
                BackgroundColor(divider),
            ));

            // ── Task block ──────────────────────────────────────────
            panel
                .spawn(Node {
                    padding: UiRect::axes(Val::Px(16.0), Val::Px(12.0)),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn((
                        Text::new("No active task"),
                        TextFont {
                            font_size: 12.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_SECONDARY),
                        PanelTaskText,
                    ));
                });

            // Divider
            panel.spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(1.0),
                    ..default()
                },
                BackgroundColor(divider),
            ));

            // ── Chat area (scrollable output) ───────────────────────
            panel
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        flex_grow: 1.0,
                        padding: UiRect::axes(Val::Px(16.0), Val::Px(10.0)),
                        overflow: Overflow::clip_y(),
                        ..default()
                    },
                    PanelChatArea,
                ))
                .with_children(|area| {
                    area.spawn((
                        Text::new(""),
                        TextFont {
                            font_size: 13.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_PRIMARY),
                        TextLayout::new_with_linebreak(LineBreak::WordBoundary),
                        PanelChatContent,
                    ));
                });

            // ── Chat input ──────────────────────────────────────────
            panel
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        margin: UiRect::axes(Val::Px(12.0), Val::Px(8.0)),
                        padding: UiRect::axes(Val::Px(12.0), Val::Px(10.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(input_bg),
                    BorderColor::all(border),
                    BorderRadius::all(Val::Px(6.0)),
                ))
                .with_children(|input_row| {
                    input_row.spawn((
                        Text::new(""),
                        TextFont {
                            font_size: 13.0,
                            ..default()
                        },
                        TextColor(theme::TEXT_PRIMARY),
                        PanelInputText,
                    ));

                    input_row.spawn((
                        Text::new("|"),
                        TextFont {
                            font_size: 13.0,
                            ..default()
                        },
                        TextColor(theme::FOCUS_RING),
                        PanelInputCursor,
                    ));
                });

            // Divider
            panel.spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(1.0),
                    ..default()
                },
                BackgroundColor(divider),
            ));

            // ── Tab bar ─────────────────────────────────────────────
            panel
                .spawn(Node {
                    flex_direction: FlexDirection::Row,
                    padding: UiRect::axes(Val::Px(8.0), Val::Px(8.0)),
                    column_gap: Val::Px(2.0),
                    ..default()
                })
                .with_children(|tab_bar| {
                    for &tab in PanelTab::all() {
                        tab_bar
                            .spawn((
                                Node {
                                    padding: UiRect::axes(Val::Px(14.0), Val::Px(8.0)),
                                    ..default()
                                },
                                BackgroundColor(Color::NONE),
                                BorderRadius::all(Val::Px(5.0)),
                                PanelTabButton(tab),
                            ))
                            .with_children(|btn| {
                                btn.spawn((
                                    Text::new(tab.label()),
                                    TextFont {
                                        font_size: 12.0,
                                        ..default()
                                    },
                                    TextColor(theme::TEXT_SECONDARY),
                                ));
                            });
                    }
                });
        });
}

// ── Lifecycle: open/close panel based on nav level ──────────────────────────

fn panel_lifecycle(nav: Res<NavState>, mut panel: ResMut<PanelState>, cells: Query<&AipeCell>) {
    match nav.level {
        NavLevel::Panel => {
            let cell_entity = nav.focused_cell;
            if panel.showing != cell_entity {
                // Panel just opened or target changed.
                panel.showing = cell_entity;
                panel.slide_target = 1.0;
                panel.active_tab = PanelTab::Chat;
                panel.chat_input.clear();

                // Populate mock chat history for the aipe.
                panel.chat_messages.clear();
                if let Some(entity) = cell_entity
                    && let Ok(cell) = cells.get(entity)
                {
                    populate_mock_chat(&mut panel.chat_messages, cell);
                }
            }
        }
        _ => {
            if panel.showing.is_some() && panel.slide_target != 0.0 {
                panel.slide_target = 0.0;
            }
            // Once fully closed, clear showing.
            if panel.slide_t <= 0.001 {
                panel.showing = None;
            }
        }
    }
}

fn populate_mock_chat(messages: &mut Vec<ChatMessage>, cell: &AipeCell) {
    let push = |msgs: &mut Vec<ChatMessage>, from_user: bool, text: &str| {
        msgs.push(ChatMessage {
            from_user,
            text: text.to_string(),
        });
    };

    match cell.status {
        AipeStatus::Active => {
            push(messages, true, "Start working on your current task.");
            push(messages, false, "Understood. Processing now...");
            push(
                messages,
                false,
                "Found 14 results. Filtering to top candidates.",
            );
        }
        AipeStatus::Error => {
            push(messages, false, "Error: connection timed out after 30s.");
            push(
                messages,
                false,
                "Retried 3 times. Giving up. Needs attention.",
            );
        }
        AipeStatus::Waiting => {
            push(messages, false, "Waiting for input from upstream aipe.");
        }
        AipeStatus::Idle => {
            push(messages, false, "Ready. No tasks in queue.");
        }
    }
}

// ── Text input for the chat ─────────────────────────────────────────────────

fn panel_input(
    mut events: MessageReader<bevy::input::keyboard::KeyboardInput>,
    nav: Res<NavState>,
    command_bar: Res<CommandBarState>,
    mut panel: ResMut<PanelState>,
) {
    if nav.level != NavLevel::Panel || command_bar.open {
        events.clear();
        return;
    }

    for event in events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }

        match &event.logical_key {
            // Tab cycles panel tabs (not text input).
            Key::Tab => {
                panel.active_tab = panel.active_tab.next();
            }
            // Chat input when on Chat tab.
            Key::Character(c) if panel.active_tab == PanelTab::Chat => {
                panel.chat_input.push_str(c.as_str());
            }
            Key::Space if panel.active_tab == PanelTab::Chat => {
                panel.chat_input.push(' ');
            }
            Key::Backspace if panel.active_tab == PanelTab::Chat => {
                panel.chat_input.pop();
            }
            Key::Enter
                if panel.active_tab == PanelTab::Chat && !panel.chat_input.trim().is_empty() =>
            {
                let msg = panel.chat_input.trim().to_string();
                panel.chat_messages.push(ChatMessage {
                    from_user: true,
                    text: msg.clone(),
                });
                // Mock response.
                panel.chat_messages.push(ChatMessage {
                    from_user: false,
                    text: format!("Acknowledged: \"{}\"", msg),
                });
                panel.chat_input.clear();
            }
            // Escape is handled by the focus system (drops from Panel → Cell).
            // We don't consume it here.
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

    // Ease toward target.
    let diff = panel.slide_target - panel.slide_t;
    if diff.abs() < 0.001 {
        panel.slide_t = panel.slide_target;
    } else {
        panel.slide_t += diff * SLIDE_SPEED * dt;
        panel.slide_t = panel.slide_t.clamp(0.0, 1.0);
    }

    // Map slide_t to right offset: 0 → -PANEL_WIDTH (off-screen), 1 → 0 (visible).
    // Use ease-out curve for a paper-slide feel.
    let eased = ease_out_cubic(panel.slide_t);
    let right_px = -PANEL_WIDTH * (1.0 - eased);

    for mut node in root_q.iter_mut() {
        node.right = Val::Px(right_px);
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t1 = 1.0 - t;
    1.0 - t1 * t1 * t1
}

// ── Sync UI content ─────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_panel_ui(
    panel: Res<PanelState>,
    nav: Res<NavState>,
    time: Res<Time>,
    cells: Query<(&AipeCell, &InSpace)>,
    spaces: Query<&Space>,
    // Header
    mut glyph_q: Query<
        &mut Text,
        (
            With<PanelHeaderGlyph>,
            Without<PanelHeaderName>,
            Without<PanelMetaText>,
            Without<PanelTaskText>,
            Without<PanelChatContent>,
            Without<PanelInputText>,
            Without<PanelInputCursor>,
        ),
    >,
    mut name_q: Query<
        &mut Text,
        (
            With<PanelHeaderName>,
            Without<PanelHeaderGlyph>,
            Without<PanelMetaText>,
            Without<PanelTaskText>,
            Without<PanelChatContent>,
            Without<PanelInputText>,
            Without<PanelInputCursor>,
        ),
    >,
    mut meta_q: Query<
        &mut Text,
        (
            With<PanelMetaText>,
            Without<PanelHeaderGlyph>,
            Without<PanelHeaderName>,
            Without<PanelTaskText>,
            Without<PanelChatContent>,
            Without<PanelInputText>,
            Without<PanelInputCursor>,
        ),
    >,
    mut task_q: Query<
        &mut Text,
        (
            With<PanelTaskText>,
            Without<PanelHeaderGlyph>,
            Without<PanelHeaderName>,
            Without<PanelMetaText>,
            Without<PanelChatContent>,
            Without<PanelInputText>,
            Without<PanelInputCursor>,
        ),
    >,
    mut chat_q: Query<
        &mut Text,
        (
            With<PanelChatContent>,
            Without<PanelHeaderGlyph>,
            Without<PanelHeaderName>,
            Without<PanelMetaText>,
            Without<PanelTaskText>,
            Without<PanelInputText>,
            Without<PanelInputCursor>,
        ),
    >,
    mut input_q: Query<
        &mut Text,
        (
            With<PanelInputText>,
            Without<PanelHeaderGlyph>,
            Without<PanelHeaderName>,
            Without<PanelMetaText>,
            Without<PanelTaskText>,
            Without<PanelChatContent>,
            Without<PanelInputCursor>,
        ),
    >,
    mut cursor_q: Query<&mut TextColor, With<PanelInputCursor>>,
    mut tab_q: Query<(&PanelTabButton, &mut BackgroundColor, &Children)>,
    mut tab_text_q: Query<&mut TextColor, (Without<PanelInputCursor>, With<Text>)>,
) {
    let Some(cell_entity) = panel.showing else {
        // Panel is closed — clear everything.
        let clear_text = |t: &mut Text| **t = String::new();
        glyph_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        name_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        meta_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        task_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        chat_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        input_q.iter_mut().for_each(|mut t| clear_text(&mut t));
        cursor_q
            .iter_mut()
            .for_each(|mut c| *c = TextColor(Color::NONE));
        return;
    };

    let Ok((cell, in_space)) = cells.get(cell_entity) else {
        return;
    };
    let space_name = spaces.get(in_space.0).map(|z| z.name.as_str()).unwrap_or("-");

    let status_label = match cell.status {
        AipeStatus::Idle => "* Idle",
        AipeStatus::Active => "* Active",
        AipeStatus::Waiting => "* Waiting",
        AipeStatus::Error => "* Error",
    };

    // ── Header ──────────────────────────────────────────────────────────
    for mut t in glyph_q.iter_mut() {
        **t = format!("[{}]", cell.glyph);
    }
    for mut t in name_q.iter_mut() {
        **t = cell.name.clone();
    }

    // ── Meta ────────────────────────────────────────────────────────────
    for mut t in meta_q.iter_mut() {
        **t = format!("Space: {}  {}", space_name, status_label);
    }

    // ── Task ────────────────────────────────────────────────────────────
    for mut t in task_q.iter_mut() {
        if cell.queue_depth > 0 {
            **t = format!("Current task active · Queue: {}", cell.queue_depth);
        } else {
            **t = match cell.status {
                AipeStatus::Active => "Processing...".to_string(),
                AipeStatus::Error => "Task failed - see chat for details".to_string(),
                AipeStatus::Waiting => "Waiting for upstream input".to_string(),
                AipeStatus::Idle => "No active task".to_string(),
            };
        }
    }

    // ── Chat content ────────────────────────────────────────────────────
    for mut t in chat_q.iter_mut() {
        if panel.active_tab == PanelTab::Chat {
            let lines: String = panel
                .chat_messages
                .iter()
                .map(|msg| {
                    if msg.from_user {
                        format!("you: {}\n", msg.text)
                    } else {
                        format!("> {}\n", msg.text)
                    }
                })
                .collect();
            **t = if lines.is_empty() {
                "No messages yet.".to_string()
            } else {
                lines
            };
        } else {
            **t = match panel.active_tab {
                PanelTab::Config => "System prompt, model assignment, and trigger\nconditions will be configurable here.".to_string(),
                PanelTab::Connections => "Incoming and outgoing wire connections\nwill be listed here.".to_string(),
                PanelTab::Log => "Raw event log with timestamps will\nappear here.".to_string(),
                PanelTab::Chat => unreachable!(),
            };
        }
    }

    // ── Input field ─────────────────────────────────────────────────────
    let show_input = panel.active_tab == PanelTab::Chat && nav.level == NavLevel::Panel;

    for mut t in input_q.iter_mut() {
        if show_input {
            if panel.chat_input.is_empty() {
                **t = "type a message...".to_string();
            } else {
                **t = panel.chat_input.clone();
            }
        } else {
            **t = String::new();
        }
    }

    // Cursor blink
    let blink = if show_input && !panel.chat_input.is_empty() {
        ((time.elapsed_secs() * 2.5).sin() > 0.0) as u8 as f32
    } else {
        0.0
    };
    for mut c in cursor_q.iter_mut() {
        *c = TextColor(theme::with_alpha(theme::FOCUS_RING, blink));
    }

    // ── Tab bar ─────────────────────────────────────────────────────────
    let amber = theme::FOCUS_RING.to_srgba();
    let active_bg = Color::srgba(amber.red, amber.green, amber.blue, 0.12);

    for (tab_btn, mut bg, children) in tab_q.iter_mut() {
        let is_active = tab_btn.0 == panel.active_tab;
        *bg = if is_active {
            BackgroundColor(active_bg)
        } else {
            BackgroundColor(Color::NONE)
        };

        // Update text color for tab labels.
        for child in children.iter() {
            if let Ok(mut text_color) = tab_text_q.get_mut(child) {
                *text_color = if is_active {
                    TextColor(theme::TEXT_PRIMARY)
                } else {
                    TextColor(theme::TEXT_SECONDARY)
                };
            }
        }
    }
}
