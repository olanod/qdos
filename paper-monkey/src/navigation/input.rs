use bevy::prelude::*;

use crate::core::hex;
use crate::core::h3_grid;
use crate::rendering::globe::PlanetGlobe;
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;
use crate::ui::command_bar::CommandBarState;
use crate::world::wire::WireModeState;
use crate::world::zone::{
    self, AipeCell, InZone, Zone, ZoneIndex, ZonePlacement,
};

use super::state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

// ── Helpers: key mapping ────────────────────────────────────────────────────

pub(super) fn shift_held(keyboard: &ButtonInput<KeyCode>) -> bool {
    keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight)
}

/// Continuous pan direction (Shift held).
pub(super) fn pan_direction(keyboard: &ButtonInput<KeyCode>) -> Vec2 {
    if !shift_held(keyboard) {
        return Vec2::ZERO;
    }
    let mut dir = Vec2::ZERO;
    if keyboard.pressed(KeyCode::ArrowUp) || keyboard.pressed(KeyCode::KeyK) {
        dir.y += 1.0;
    }
    if keyboard.pressed(KeyCode::ArrowDown) || keyboard.pressed(KeyCode::KeyJ) {
        dir.y -= 1.0;
    }
    if keyboard.pressed(KeyCode::ArrowLeft) || keyboard.pressed(KeyCode::KeyH) {
        dir.x -= 1.0;
    }
    if keyboard.pressed(KeyCode::ArrowRight) || keyboard.pressed(KeyCode::KeyL) {
        dir.x += 1.0;
    }
    dir
}

pub(super) fn number_keys() -> [(KeyCode, usize); 9] {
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

// ── Input handling ──────────────────────────────────────────────────────────

/// Central input dispatcher — reads keys and updates `NavState` + `CameraTarget`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nav_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut nav: ResMut<NavState>,
    mut target: ResMut<CameraTarget>,
    mut transition: ResMut<PlanetTransition>,
    command_bar: Res<CommandBarState>,
    wire_mode: Res<WireModeState>,
    placement: Res<ZonePlacement>,
    zones: Query<(Entity, &ZoneIndex, &Transform), With<Zone>>,
    zone_data: Query<&Zone>,
    cells: Query<(Entity, &InZone, &Transform), With<AipeCell>>,
    globe_q: Query<&Transform, With<PlanetGlobe>>,
    time: Res<Time>,
) {
    if command_bar.open || wire_mode.active || placement.active {
        return;
    }

    // Block all nav input during a transition.
    if transition.phase != TransitionPhase::Idle {
        return;
    }

    // ── Camera panning (Shift + mnei / arrows) — works at ANY level ─────
    let dir = pan_direction(&keyboard);
    if dir != Vec2::ZERO {
        let d = dir.normalize() * theme::PAN_SPEED * time.delta_secs();
        target.center += d;
    }

    match nav.level {
        NavLevel::Planet => {
            handle_planet_input(&keyboard, &mut nav, &mut transition, &zone_data, &globe_q)
        }
        NavLevel::Canvas => {
            handle_canvas_input(&keyboard, &mut nav, &mut transition, &zones)
        }
        NavLevel::Zone => handle_zone_input(&keyboard, &mut nav, &cells),
        NavLevel::Cell => handle_cell_input(&keyboard, &mut nav, &cells),
        NavLevel::Panel => handle_panel_input(&keyboard, &mut nav),
    }
}

// ── Level 0: Planet ─────────────────────────────────────────────────────────

fn handle_planet_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    transition: &mut PlanetTransition,
    zones: &Query<&Zone>,
    globe_q: &Query<&Transform, With<PlanetGlobe>>,
) {
    // Don't accept input during a transition.
    if transition.phase != TransitionPhase::Idle {
        return;
    }

    // Enter: begin zoom-in transition toward the zones' location.
    if keyboard.just_pressed(KeyCode::Enter) {
        // Find the first zone's H3 cell to determine where to rotate.
        if let Some(zone) = zones.iter().next() {
            // The cell sits at some longitude on the globe.  To bring it
            // to face the camera (+Z), we need a Y rotation of −longitude.
            // We only rotate around Y so the globe always stays "upright".
            let ll = h3o::LatLng::from(zone.h3_cell);
            let cell_lng = ll.lng_radians() as f32;

            let globe_rot = globe_q
                .single()
                .map(|tf| tf.rotation)
                .unwrap_or(Quat::IDENTITY);

            // Extract the current Y rotation angle from the globe.
            let (current_y, _, _) = globe_rot.to_euler(EulerRot::YXZ);

            // Target Y angle: negate the cell longitude so it faces +Z.
            let target_y = -cell_lng;
            let target_rot = Quat::from_rotation_y(target_y);
            let start_rot = Quat::from_rotation_y(current_y);

            transition.phase = TransitionPhase::ZoomingIn {
                start_rot,
                target_rot,
                progress: 0.0,
            };
        } else {
            nav.level = NavLevel::Canvas;
        }
    }
}

// ── Level 1: Canvas ─────────────────────────────────────────────────────────

fn handle_canvas_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    transition: &mut PlanetTransition,
    zones: &Query<(Entity, &ZoneIndex, &Transform), With<Zone>>,
) {
    // Don't accept input during a transition.
    if transition.phase != TransitionPhase::Idle {
        return;
    }

    // ── Escape: begin zoom-out transition to planet view ─────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        transition.phase = TransitionPhase::ZoomingOut { progress: 0.0 };
        return;
    }

    // ── Directional zone focus ──────────────────────────────────────────
    if let Some(dir) = hex::nav_direction(keyboard, true) {
        let zone_positions: Vec<(Entity, Vec2)> = zones
            .iter()
            .map(|(e, _, tf)| (e, tf.translation.truncate()))
            .collect();

        if let Some(current) = nav.focused_zone {
            if let Some(next) = zone_positions
                .iter()
                .find(|(e, _)| *e == current)
                .map(|(_, p)| *p)
                .and_then(|cur_pos| {
                    hex::find_nearest_in_direction(cur_pos, dir, &zone_positions, current)
                })
            {
                nav.focused_zone = Some(next);
            }
        } else if !zone_positions.is_empty() {
            nav.focused_zone = Some(zone_positions[0].0);
        }
    }

    // ── Tab / Shift+Tab: cycle zone focus ───────────────────────────────
    if keyboard.just_pressed(KeyCode::Tab) {
        cycle_zone_focus(nav, zones, shift_held(keyboard));
    }

    // ── Number keys 1–9: jump to zone by index ─────────────────────────
    for (key, idx) in number_keys() {
        if keyboard.just_pressed(key)
            && let Some((entity, _, _)) = zones.iter().find(|(_, zi, _)| zi.0 == idx)
        {
            nav.focused_zone = Some(entity);
        }
    }

    // ── Enter: drill into focused zone ──────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter)
        && let Some(zone_e) = nav.focused_zone
        && zones.get(zone_e).is_ok()
    {
        nav.level = NavLevel::Zone;
        nav.focused_cell = None;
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

// ── Level 2: Zone ───────────────────────────────────────────────────────────

fn handle_zone_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InZone, &Transform), With<AipeCell>>,
) {
    let Some(zone_entity) = nav.focused_zone else {
        nav.level = NavLevel::Canvas;
        return;
    };

    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Canvas;
        nav.focused_cell = None;
        return;
    }

    let zone_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == zone_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    if zone_cells.is_empty() {
        return;
    }

    if nav.focused_cell.is_none() || !zone_cells.iter().any(|(e, _)| Some(*e) == nav.focused_cell) {
        nav.focused_cell = Some(zone_cells[0].0);
    }

    navigate_among_cells(keyboard, nav, &zone_cells);

    if keyboard.just_pressed(KeyCode::Enter) && nav.focused_cell.is_some() {
        nav.level = NavLevel::Cell;
    }
}

// ── Level 3: Cell ───────────────────────────────────────────────────────────

fn handle_cell_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InZone, &Transform), With<AipeCell>>,
) {
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Zone;
        return;
    }

    let Some(zone_entity) = nav.focused_zone else {
        nav.level = NavLevel::Canvas;
        return;
    };

    let zone_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == zone_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    navigate_among_cells(keyboard, nav, &zone_cells);

    if keyboard.just_pressed(KeyCode::Enter) && nav.focused_cell.is_some() {
        nav.level = NavLevel::Panel;
    }
}

/// Shared arrow-key cell navigation used by both Zone and Cell levels.
fn navigate_among_cells(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    zone_cells: &[(Entity, Vec2)],
) {
    if let Some(dir) = hex::nav_direction(keyboard, true)
        && let Some(current) = nav.focused_cell
        && let Some(cur_pos) = zone_cells
            .iter()
            .find(|(e, _)| *e == current)
            .map(|(_, p)| *p)
        && let Some(next) = hex::find_nearest_in_direction(cur_pos, dir, zone_cells, current)
    {
        nav.focused_cell = Some(next);
    }
}

// ── Level 4: Panel ──────────────────────────────────────────────────────────

fn handle_panel_input(keyboard: &ButtonInput<KeyCode>, nav: &mut NavState) {
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Cell;
    }
}

// ── Placement input ─────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn placement_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut placement: ResMut<ZonePlacement>,
    mut nav: ResMut<NavState>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
    zone_transforms: Query<&Transform, With<Zone>>,
    zone_indices: Query<&ZoneIndex, With<Zone>>,
) {
    if !placement.active {
        return;
    }

    // ── Escape: cancel placement ────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        placement.active = false;
        return;
    }

    let occupied = zone::occupied_grid_cells(&zone_transforms);

    // ── Direction keys: move cursor ─────────────────────────────────────
    if let Some(dir) = hex::nav_direction(&keyboard, true) {
        let cur_pos = hex::axial_to_pixel(
            placement.cursor_q,
            placement.cursor_r,
            theme::GRID_HEX_RADIUS,
        );

        // Build candidate list from the 6 hex neighbours, excluding occupied.
        let candidates: Vec<((i32, i32), Vec2)> = hex::AXIAL_DIRECTIONS
            .iter()
            .map(|(dq, dr)| (placement.cursor_q + dq, placement.cursor_r + dr))
            .filter(|cell| !occupied.contains(cell))
            .map(|(q, r)| ((q, r), hex::axial_to_pixel(q, r, theme::GRID_HEX_RADIUS)))
            .collect();

        // Pick the neighbour that best matches the pressed direction.
        if let Some(((nq, nr), _)) = candidates
            .iter()
            .filter(|(_, pos)| (*pos - cur_pos).dot(dir) > 0.0)
            .min_by(|(_, a), (_, b)| {
                let score = |p: Vec2| -> f32 {
                    let delta = p - cur_pos;
                    let along = delta.dot(dir);
                    let perp = (delta - dir * along).length();
                    perp * 2.0 + delta.length() * 0.5
                };
                score(*a)
                    .partial_cmp(&score(*b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        {
            placement.cursor_q = *nq;
            placement.cursor_r = *nr;
        }
    }

    // ── Enter: confirm placement ────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        // Don't place on an occupied cell (shouldn't happen, but guard).
        if occupied.contains(&(placement.cursor_q, placement.cursor_r)) {
            return;
        }

        let next_idx = zone_indices
            .iter()
            .map(|zi| zi.0)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);

        let tilt_options = [-2.1_f32, 1.7, -1.4, 2.5, -1.9, 1.2, -2.3, 1.8];
        let rotation_deg = tilt_options[next_idx % tilt_options.len()];
        let tint_index = next_idx % theme::ZONE_TINTS.len();

        // Generate an H3 cell for the new zone.
        let h3_cell = placement.cursor_cell.unwrap_or_else(|| {
            h3_grid::random_equator_cells(h3_grid::ZONE_RESOLUTION, 1, next_idx as u32 + 1000)[0]
        });

        let zone_entity = zone::spawn_placed_zone(
            &mut commands,
            &mut meshes,
            &mut materials,
            &paper,
            &placement.name,
            placement.cursor_q,
            placement.cursor_r,
            h3_cell,
            tint_index,
            rotation_deg,
            next_idx,
        );

        nav.focused_zone = Some(zone_entity);
        nav.level = NavLevel::Canvas;
        placement.active = false;
    }
}
