use bevy::prelude::*;

use crate::core::hex;
use crate::core::h3_grid;
use crate::rendering::globe::PlanetGlobe;
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;
use crate::ui::command_bar::CommandBarState;
use crate::world::wire::WireModeState;
use crate::world::space::{
    self, AipeCell, InSpace, Space, SpaceIndex, SpacePlacement,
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
    placement: Res<SpacePlacement>,
    spaces: Query<(Entity, &SpaceIndex, &Transform), With<Space>>,
    space_data: Query<&Space>,
    cells: Query<(Entity, &InSpace, &Transform), With<AipeCell>>,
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
            handle_planet_input(&keyboard, &mut nav, &mut transition, &space_data, &globe_q)
        }
        NavLevel::Home => {
            handle_canvas_input(&keyboard, &mut nav, &mut transition, &spaces)
        }
        NavLevel::Space => handle_space_input(&keyboard, &mut nav, &cells),
        NavLevel::Cell => handle_cell_input(&keyboard, &mut nav, &cells),
        NavLevel::Panel => handle_panel_input(&keyboard, &mut nav),
    }
}

// ── Level 0: Planet ─────────────────────────────────────────────────────────

fn handle_planet_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    transition: &mut PlanetTransition,
    spaces: &Query<&Space>,
    globe_q: &Query<&Transform, With<PlanetGlobe>>,
) {
    // Don't accept input during a transition.
    if transition.phase != TransitionPhase::Idle {
        return;
    }

    // Enter: begin zoom-in transition toward the spaces' location.
    if keyboard.just_pressed(KeyCode::Enter) {
        // Find the first space's H3 cell to determine where to rotate.
        if let Some(space) = spaces.iter().next() {
            // The cell sits at some longitude on the globe.  To bring it
            // to face the camera (+Z), we need a Y rotation of −longitude.
            // We only rotate around Y so the globe always stays "upright".
            let ll = h3o::LatLng::from(space.h3_cell);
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
            nav.level = NavLevel::Home;
        }
    }
}

// ── Level 1: Canvas ─────────────────────────────────────────────────────────

fn handle_canvas_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    transition: &mut PlanetTransition,
    spaces: &Query<(Entity, &SpaceIndex, &Transform), With<Space>>,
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

    // ── Directional space focus ──────────────────────────────────────────
    if let Some(dir) = hex::nav_direction(keyboard, true) {
        let space_positions: Vec<(Entity, Vec2)> = spaces
            .iter()
            .map(|(e, _, tf)| (e, tf.translation.truncate()))
            .collect();

        if let Some(current) = nav.focused_space {
            if let Some(next) = space_positions
                .iter()
                .find(|(e, _)| *e == current)
                .map(|(_, p)| *p)
                .and_then(|cur_pos| {
                    hex::find_nearest_in_direction(cur_pos, dir, &space_positions, current)
                })
            {
                nav.focused_space = Some(next);
            }
        } else if !space_positions.is_empty() {
            nav.focused_space = Some(space_positions[0].0);
        }
    }

    // ── Tab / Shift+Tab: cycle space focus ───────────────────────────────
    if keyboard.just_pressed(KeyCode::Tab) {
        cycle_space_focus(nav, spaces, shift_held(keyboard));
    }

    // ── Number keys 1–9: jump to space by index ─────────────────────────
    for (key, idx) in number_keys() {
        if keyboard.just_pressed(key)
            && let Some((entity, _, _)) = spaces.iter().find(|(_, zi, _)| zi.0 == idx)
        {
            nav.focused_space = Some(entity);
        }
    }

    // ── Enter: drill into focused space ──────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter)
        && let Some(space_e) = nav.focused_space
        && spaces.get(space_e).is_ok()
    {
        nav.level = NavLevel::Space;
        nav.focused_cell = None;
    }
}

fn cycle_space_focus(
    nav: &mut NavState,
    spaces: &Query<(Entity, &SpaceIndex, &Transform), With<Space>>,
    reverse: bool,
) {
    let mut sorted: Vec<(Entity, usize)> = spaces.iter().map(|(e, zi, _)| (e, zi.0)).collect();
    if sorted.is_empty() {
        return;
    }
    sorted.sort_by_key(|(_, idx)| *idx);

    let current_pos = nav
        .focused_space
        .and_then(|e| sorted.iter().position(|(se, _)| *se == e));

    let next = match (current_pos, reverse) {
        (Some(pos), false) => (pos + 1) % sorted.len(),
        (Some(0), true) => sorted.len() - 1,
        (Some(pos), true) => pos - 1,
        (None, false) => 0,
        (None, true) => sorted.len() - 1,
    };

    nav.focused_space = Some(sorted[next].0);
}

// ── Level 2: Space ───────────────────────────────────────────────────────────

fn handle_space_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InSpace, &Transform), With<AipeCell>>,
) {
    let Some(space_entity) = nav.focused_space else {
        nav.level = NavLevel::Home;
        return;
    };

    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Home;
        nav.focused_cell = None;
        return;
    }

    let space_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == space_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    if space_cells.is_empty() {
        return;
    }

    if nav.focused_cell.is_none() || !space_cells.iter().any(|(e, _)| Some(*e) == nav.focused_cell) {
        nav.focused_cell = Some(space_cells[0].0);
    }

    navigate_among_cells(keyboard, nav, &space_cells);

    if keyboard.just_pressed(KeyCode::Enter) && nav.focused_cell.is_some() {
        nav.level = NavLevel::Cell;
    }
}

// ── Level 3: Cell ───────────────────────────────────────────────────────────

fn handle_cell_input(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    cells: &Query<(Entity, &InSpace, &Transform), With<AipeCell>>,
) {
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Space;
        return;
    }

    let Some(space_entity) = nav.focused_space else {
        nav.level = NavLevel::Home;
        return;
    };

    let space_cells: Vec<(Entity, Vec2)> = cells
        .iter()
        .filter(|(_, iz, _)| iz.0 == space_entity)
        .map(|(e, _, tf)| (e, tf.translation.truncate()))
        .collect();

    navigate_among_cells(keyboard, nav, &space_cells);

    if keyboard.just_pressed(KeyCode::Enter) && nav.focused_cell.is_some() {
        nav.level = NavLevel::Panel;
    }
}

/// Shared arrow-key cell navigation used by both Space and Cell levels.
fn navigate_among_cells(
    keyboard: &ButtonInput<KeyCode>,
    nav: &mut NavState,
    space_cells: &[(Entity, Vec2)],
) {
    if let Some(dir) = hex::nav_direction(keyboard, true)
        && let Some(current) = nav.focused_cell
        && let Some(cur_pos) = space_cells
            .iter()
            .find(|(e, _)| *e == current)
            .map(|(_, p)| *p)
        && let Some(next) = hex::find_nearest_in_direction(cur_pos, dir, space_cells, current)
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
    mut placement: ResMut<SpacePlacement>,
    mut nav: ResMut<NavState>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
    space_transforms: Query<&Transform, With<Space>>,
    space_indices: Query<&SpaceIndex, With<Space>>,
) {
    if !placement.active {
        return;
    }

    // ── Escape: cancel placement ────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        placement.active = false;
        return;
    }

    let occupied = space::occupied_grid_cells(&space_transforms);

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

        let next_idx = space_indices
            .iter()
            .map(|zi| zi.0)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);

        let tilt_options = [-2.1_f32, 1.7, -1.4, 2.5, -1.9, 1.2, -2.3, 1.8];
        let rotation_deg = tilt_options[next_idx % tilt_options.len()];
        let tint_index = next_idx % theme::SPACE_TINTS.len();

        // Generate an H3 cell for the new space.
        let h3_cell = placement.cursor_cell.unwrap_or_else(|| {
            h3_grid::random_equator_cells(h3_grid::SPACE_RESOLUTION, 1, next_idx as u32 + 1000)[0]
        });

        let space_entity = space::spawn_placed_space(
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

        nav.focused_space = Some(space_entity);
        nav.level = NavLevel::Home;
        placement.active = false;
    }
}
