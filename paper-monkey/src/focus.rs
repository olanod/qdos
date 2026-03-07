use bevy::prelude::*;

use crate::canvas::MainCamera;
use crate::command_bar::CommandBarState;
use crate::hex;
use crate::theme;
use crate::zone::{AipeCell, InZone, Zone, ZoneIndex, ZoneRadius};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct FocusPlugin;

impl Plugin for FocusPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(NavState::default())
            .add_systems(
                Update,
                (nav_input, draw_focus_ring, update_level_hint).chain(),
            )
            .add_systems(Startup, spawn_level_hint);
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

/// The four navigation levels described in the plan (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavLevel {
    /// Level 0 — canvas: pan, Tab between zones, 1–9 jump.
    #[default]
    Canvas,
    /// Level 1 — inside a zone: arrow-keys between cells.
    Zone,
    /// Level 2 — cell focused: Enter opens panel, arrow-keys still move.
    Cell,
    /// Level 3 — panel open (placeholder for now).
    Panel,
}

impl NavLevel {
    pub fn label(self) -> &'static str {
        match self {
            NavLevel::Canvas => "CANVAS",
            NavLevel::Zone => "ZONE",
            NavLevel::Cell => "CELL",
            NavLevel::Panel => "PANEL",
        }
    }
}

/// Global navigation state.
#[derive(Resource)]
pub struct NavState {
    pub level: NavLevel,
    pub focused_zone: Option<Entity>,
    pub focused_cell: Option<Entity>,
}

impl Default for NavState {
    fn default() -> Self {
        Self {
            level: NavLevel::Canvas,
            focused_zone: None,
            focused_cell: None,
        }
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// Marker on the small HUD text that shows current nav level.
#[derive(Component)]
struct LevelHint;

// ── Startup ─────────────────────────────────────────────────────────────────

fn spawn_level_hint(mut commands: Commands) {
    // Tiny HUD label anchored to the top-left corner of the screen.
    commands
        .spawn((
            // Root UI node that stretches across the full viewport.
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                padding: UiRect::all(Val::Px(12.0)),
                justify_content: JustifyContent::Start,
                align_items: AlignItems::Start,
                ..default()
            },
            GlobalZIndex(999),
        ))
        .with_children(|parent| {
            parent.spawn((
                Text::new("CANVAS"),
                TextFont {
                    font_size: 12.0,
                    ..default()
                },
                TextColor(theme::TEXT_SECONDARY),
                LevelHint,
            ));
        });
}

// ── Input handling ──────────────────────────────────────────────────────────

/// Central input dispatcher — reads keys and updates `NavState` + camera.
fn nav_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut nav: ResMut<NavState>,
    command_bar: Res<CommandBarState>,
    // Queries we need across all levels:
    zones: Query<(Entity, &ZoneIndex, &Transform), With<Zone>>,
    cells: Query<(Entity, &InZone, &Transform), With<AipeCell>>,
    mut camera_q: Query<&mut Transform, (With<MainCamera>, Without<Zone>, Without<AipeCell>)>,
    time: Res<Time>,
) {
    // When the command bar is open it owns all keyboard input.
    if command_bar.open {
        return;
    }

    match nav.level {
        NavLevel::Canvas => handle_canvas_input(&keyboard, &mut nav, &zones, &mut camera_q, &time),
        NavLevel::Zone => handle_zone_input(&keyboard, &mut nav, &cells),
        NavLevel::Cell => handle_cell_input(&keyboard, &mut nav, &cells),
        NavLevel::Panel => handle_panel_input(&keyboard, &mut nav),
    }
}

// ── Level 0: Canvas ─────────────────────────────────────────────────────────

fn handle_canvas_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    zones: &Query<(Entity, &ZoneIndex, &Transform), With<Zone>>,
    camera_q: &mut Query<&mut Transform, (With<MainCamera>, Without<Zone>, Without<AipeCell>)>,
    time: &Time,
) {
    // ── Camera panning (WASD / arrows) ──────────────────────────────────
    let Ok(mut cam_tf) = camera_q.single_mut() else {
        return;
    };

    let speed = theme::PAN_SPEED * time.delta_secs();
    let mut dir = Vec2::ZERO;
    if keyboard.pressed(KeyCode::KeyW) || keyboard.pressed(KeyCode::ArrowUp) {
        dir.y += 1.0;
    }
    if keyboard.pressed(KeyCode::KeyS) || keyboard.pressed(KeyCode::ArrowDown) {
        dir.y -= 1.0;
    }
    if keyboard.pressed(KeyCode::KeyA) || keyboard.pressed(KeyCode::ArrowLeft) {
        dir.x -= 1.0;
    }
    if keyboard.pressed(KeyCode::KeyD) || keyboard.pressed(KeyCode::ArrowRight) {
        dir.x += 1.0;
    }
    if dir != Vec2::ZERO {
        let d = dir.normalize() * speed;
        cam_tf.translation.x += d.x;
        cam_tf.translation.y += d.y;
    }

    // ── Tab / Shift+Tab: cycle zone focus ───────────────────────────────
    if keyboard.just_pressed(KeyCode::Tab) {
        let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);
        cycle_zone_focus(nav, zones, shift);
    }

    // ── Number keys 1–9: jump to zone by index ─────────────────────────
    for (key, idx) in number_keys() {
        if keyboard.just_pressed(key) {
            if let Some((entity, _, _)) = zones.iter().find(|(_, zi, _)| zi.0 == idx) {
                nav.focused_zone = Some(entity);
            }
        }
    }

    // ── Enter: drill into focused zone ──────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        if let Some(zone_e) = nav.focused_zone {
            // Verify the zone still exists.
            if zones.get(zone_e).is_ok() {
                nav.level = NavLevel::Zone;
                nav.focused_cell = None;
            }
        }
    }
}

fn cycle_zone_focus(
    nav: &mut NavState,
    zones: &Query<(Entity, &ZoneIndex, &Transform), With<Zone>>,
    reverse: bool,
) {
    let mut sorted: Vec<(Entity, usize)> = zones.iter().map(|(e, zi, _)| (e, zi.0)).collect();
    if sorted.is_empty() {
        return;
    }
    sorted.sort_by_key(|(_, idx)| *idx);

    let current_pos = nav
        .focused_zone
        .and_then(|e| sorted.iter().position(|(se, _)| *se == e));

    let next = match (current_pos, reverse) {
        (Some(pos), false) => (pos + 1) % sorted.len(),
        (Some(0), true) => sorted.len() - 1,
        (Some(pos), true) => pos - 1,
        (None, false) => 0,
        (None, true) => sorted.len() - 1,
    };

    nav.focused_zone = Some(sorted[next].0);
}

// ── Level 1: Zone ───────────────────────────────────────────────────────────

fn handle_zone_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InZone, &Transform), With<AipeCell>>,
) {
    let Some(zone_entity) = nav.focused_zone else {
        // Shouldn't happen, but recover gracefully.
        nav.level = NavLevel::Canvas;
        return;
    };

    // ── Escape: back to canvas ──────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Canvas;
        nav.focused_cell = None;
        return;
    }

    // Gather cells belonging to this zone.
    let zone_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == zone_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    if zone_cells.is_empty() {
        return;
    }

    // Auto-focus first cell if none focused yet.
    if nav.focused_cell.is_none() || !zone_cells.iter().any(|(e, _)| Some(*e) == nav.focused_cell) {
        nav.focused_cell = Some(zone_cells[0].0);
    }

    // ── Directional navigation (arrows / HJKL) ─────────────────────────
    let direction = arrow_direction(keyboard);
    if let Some(dir) = direction {
        if let Some(current) = nav.focused_cell {
            if let Some(cur_pos) = zone_cells
                .iter()
                .find(|(e, _)| *e == current)
                .map(|(_, p)| *p)
            {
                if let Some(next) = find_nearest_in_direction(cur_pos, dir, &zone_cells, current) {
                    nav.focused_cell = Some(next);
                }
            }
        }
    }

    // ── Enter: drill into cell ──────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        if nav.focused_cell.is_some() {
            nav.level = NavLevel::Cell;
        }
    }
}

// ── Level 2: Cell ───────────────────────────────────────────────────────────

fn handle_cell_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InZone, &Transform), With<AipeCell>>,
) {
    // ── Escape: back to zone level ──────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Zone;
        return;
    }

    let Some(zone_entity) = nav.focused_zone else {
        nav.level = NavLevel::Canvas;
        return;
    };

    // Gather sibling cells for directional movement.
    let zone_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == zone_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    let direction = arrow_direction(keyboard);
    if let Some(dir) = direction {
        if let Some(current) = nav.focused_cell {
            if let Some(cur_pos) = zone_cells
                .iter()
                .find(|(e, _)| *e == current)
                .map(|(_, p)| *p)
            {
                if let Some(next) = find_nearest_in_direction(cur_pos, dir, &zone_cells, current) {
                    nav.focused_cell = Some(next);
                }
            }
        }
    }

    // ── Enter: open panel (Level 3 placeholder) ─────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        if nav.focused_cell.is_some() {
            nav.level = NavLevel::Panel;
        }
    }
}

// ── Level 3: Panel (placeholder) ────────────────────────────────────────────

fn handle_panel_input(keyboard: &ButtonInput<KeyCode>, nav: &mut NavState) {
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Cell;
    }
}

// ── Focus ring drawing ──────────────────────────────────────────────────────

/// Draw an amber hex outline around the currently focused entity.
fn draw_focus_ring(
    nav: Res<NavState>,
    mut gizmos: Gizmos,
    time: Res<Time>,
    zone_q: Query<(&Transform, &ZoneRadius, &Zone), With<Zone>>,
    cell_q: Query<&Transform, With<AipeCell>>,
) {
    // Subtle pulse on the ring brightness.
    let t = time.elapsed_secs();
    let pulse = 0.85 + 0.15 * (t * 3.5).sin();
    let amber = theme::FOCUS_RING.to_srgba();
    let color = Color::srgba(amber.red, amber.green, amber.blue, pulse);

    match nav.level {
        NavLevel::Canvas => {
            // Draw ring around focused zone (if any).
            if let Some(zone_e) = nav.focused_zone {
                if let Ok((tf, zr, zone)) = zone_q.get(zone_e) {
                    let center = tf.translation.truncate();
                    let radius = zr.0 + theme::ZONE_BORDER_THICKNESS + 4.0;
                    let tilt = zone.rotation_deg.to_radians();
                    draw_hex_ring(&mut gizmos, center, radius, tilt, color);
                    draw_hex_ring(&mut gizmos, center, radius + 1.5, tilt, color);
                }
            }
        }
        NavLevel::Zone | NavLevel::Cell | NavLevel::Panel => {
            // Always show a dimmer ring on the parent zone.
            if let Some(zone_e) = nav.focused_zone {
                if let Ok((tf, zr, zone)) = zone_q.get(zone_e) {
                    let center = tf.translation.truncate();
                    let radius = zr.0 + theme::ZONE_BORDER_THICKNESS + 4.0;
                    let tilt = zone.rotation_deg.to_radians();
                    let dim = Color::srgba(amber.red, amber.green, amber.blue, 0.3);
                    draw_hex_ring(&mut gizmos, center, radius, tilt, dim);
                }
            }
            // Bright ring on the focused cell.
            if let Some(cell_e) = nav.focused_cell {
                if let Ok(tf) = cell_q.get(cell_e) {
                    let center = tf.translation.truncate();
                    let radius = theme::HEX_CELL_RADIUS + theme::CELL_RING_THICKNESS + 4.0;
                    // Cells are not tilted, so tilt = 0.
                    draw_hex_ring(&mut gizmos, center, radius, 0.0, color);
                    draw_hex_ring(&mut gizmos, center, radius + 1.5, 0.0, color);
                }
            }
        }
    }
}

/// Draw a flat-top hex outline, optionally rotated by `tilt` radians.
fn draw_hex_ring(gizmos: &mut Gizmos, center: Vec2, radius: f32, tilt: f32, color: Color) {
    let verts = hex::hex_vertices(radius);
    let rot = Mat2::from_angle(tilt);
    for i in 0..6 {
        gizmos.line_2d(
            center + rot * verts[i],
            center + rot * verts[(i + 1) % 6],
            color,
        );
    }
}

// ── HUD hint ────────────────────────────────────────────────────────────────

fn update_level_hint(nav: Res<NavState>, mut query: Query<&mut Text, With<LevelHint>>) {
    if !nav.is_changed() {
        return;
    }
    for mut text in &mut query {
        let zone_name = match nav.level {
            NavLevel::Canvas => nav.level.label().to_string(),
            _ => {
                let idx = nav.focused_zone.map(|_| "").unwrap_or("");
                format!("{}{}", nav.level.label(), idx)
            }
        };
        **text = zone_name;
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Map arrow keys + HJKL to a world-space direction vector (just_pressed).
fn arrow_direction(keyboard: &ButtonInput<KeyCode>) -> Option<Vec2> {
    // We treat just_pressed so navigation is discrete, not continuous.
    if keyboard.just_pressed(KeyCode::ArrowRight) || keyboard.just_pressed(KeyCode::KeyL) {
        Some(Vec2::X)
    } else if keyboard.just_pressed(KeyCode::ArrowLeft) || keyboard.just_pressed(KeyCode::KeyH) {
        Some(Vec2::NEG_X)
    } else if keyboard.just_pressed(KeyCode::ArrowUp) || keyboard.just_pressed(KeyCode::KeyK) {
        Some(Vec2::Y)
    } else if keyboard.just_pressed(KeyCode::ArrowDown) || keyboard.just_pressed(KeyCode::KeyJ) {
        Some(Vec2::NEG_Y)
    } else {
        None
    }
}

/// Find the nearest candidate entity in a given direction from `origin`,
/// ignoring `exclude`. Uses a scoring metric that balances alignment with
/// distance so you always land on the intuitively correct neighbor.
fn find_nearest_in_direction(
    origin: Vec2,
    direction: Vec2,
    candidates: &[(Entity, Vec2)],
    exclude: Entity,
) -> Option<Entity> {
    candidates
        .iter()
        .filter(|(e, _)| *e != exclude)
        .filter(|(_, pos)| {
            let delta = *pos - origin;
            // Must be at least partially in the desired direction.
            delta.dot(direction) > 0.0
        })
        .min_by(|(_, a), (_, b)| {
            let score = |p: Vec2| -> f32 {
                let delta = p - origin;
                let along = delta.dot(direction);
                let perp = (delta - direction * along).length();
                // Heavily penalize perpendicular offset so the user gets the
                // cell they visually expect.
                perp * 2.0 + delta.length() * 0.5
            };
            score(*a)
                .partial_cmp(&score(*b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(e, _)| *e)
}

/// Number keys 1-9 mapped to zone indices 0-8.
fn number_keys() -> [(KeyCode, usize); 9] {
    [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit2, 1),
        (KeyCode::Digit3, 2),
        (KeyCode::Digit4, 3),
        (KeyCode::Digit5, 4),
        (KeyCode::Digit6, 5),
        (KeyCode::Digit7, 6),
        (KeyCode::Digit8, 7),
        (KeyCode::Digit9, 8),
    ]
}
