use bevy::prelude::*;

use crate::backend::{Backend, Cmd};
use crate::core::h3_grid;
use crate::core::hex;
use crate::rendering::globe::PlanetGlobe;
use crate::rendering::theme;
use crate::ui::command_bar::CommandBarState;
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::{
    AipeCell, InSpace, Placement, PlacementKind, Space, SpaceIndex, WorldOrigin,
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
pub fn nav_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut nav: ResMut<NavState>,
    mut target: ResMut<CameraTarget>,
    mut transition: ResMut<PlanetTransition>,
    mut command_bar: Option<ResMut<CommandBarState>>,
    focus: Res<InputFocus>,
    spaces: Query<(Entity, &SpaceIndex, &Transform), With<Space>>,
    space_data: Query<&Space>,
    cells: Query<(Entity, &InSpace, &Transform), With<AipeCell>>,
    globe_q: Query<&Transform, With<PlanetGlobe>>,
    time: Res<Time>,
) {
    if focus.layer != InputLayer::Navigation {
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

    // Auto-focus the first space when arriving at Home with nothing focused.
    if nav.level == NavLevel::Home && nav.focused_space.is_none() {
        if let Some((entity, _, _)) = spaces.iter().min_by_key(|(_, idx, _)| idx.0) {
            nav.focused_space = Some(entity);
        }
    }

    match nav.level {
        NavLevel::Planet => {
            handle_planet_input(&keyboard, &mut nav, &mut transition, &space_data, &globe_q)
        }
        NavLevel::Home => handle_canvas_input(&keyboard, &mut nav, &mut transition, &spaces),
        NavLevel::Space | NavLevel::Cell => {
            handle_space_input(&keyboard, &mut nav, command_bar.as_deref_mut(), &cells)
        }
        NavLevel::Panel => {} // Handled by panel_nav_input / panel_text_input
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

    // ── Enter: drill into focused space ────────────────────────────────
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
    command_bar: Option<&mut CommandBarState>,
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
        // Space has no aipes — prompt to create one.
        if let Some(cb) = command_bar
            && !cb.input_active
        {
            cb.input_active = true;
            cb.input = "new aipe ".to_string();
            cb.selected = 0;
        }
        return;
    }

    if nav.focused_cell.is_none()
        || !space_cells
            .iter()
            .any(|(e, _)| Some(*e) == nav.focused_cell)
    {
        nav.focused_cell = Some(space_cells[0].0);
    }

    navigate_among_cells(keyboard, nav, &space_cells);

    if keyboard.just_pressed(KeyCode::Enter) && nav.focused_cell.is_some() {
        nav.level = NavLevel::Panel;
    }
}

/// Shared arrow-key cell navigation.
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

// ── Placement input (space + aipe) ──────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn placement_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    mut placement: ResMut<Placement>,
    mut nav: ResMut<NavState>,
    backend: Option<Res<Backend>>,
    world_origin: Res<WorldOrigin>,
    spaces: Query<&Space>,
    aipe_cells: Query<&AipeCell>,
) {
    if focus.layer != InputLayer::Placement {
        return;
    }
    let Some(ref kind) = placement.kind.clone() else {
        return;
    };

    if keyboard.just_pressed(KeyCode::Escape) {
        placement.cancel();
        return;
    }

    let Some(origin) = world_origin.cell else {
        return;
    };

    // Build the candidate set and occupied set based on placement kind.
    let (candidates, occupied) = match kind {
        PlacementKind::Space => {
            let occupied: Vec<h3o::CellIndex> = crate::world::space::occupied_h3_cells(&spaces);

            // Init cursor at origin if needed.
            if placement.cursor_cell.is_none() {
                placement.cursor_cell = Some(h3_grid::canvas_pos_to_cell(
                    Vec2::ZERO,
                    origin,
                    world_origin.scale,
                    h3_grid::SPACE_RESOLUTION,
                ));
            }

            let cursor = placement.cursor_cell.unwrap();
            let neighbors = h3_grid::neighbors(cursor);
            let cands: Vec<h3o::CellIndex> = neighbors
                .into_iter()
                .filter(|c| !occupied.contains(c))
                .collect();
            (cands, occupied)
        }
        PlacementKind::Aipe { space_cell } => {
            let children = h3_grid::children(*space_cell, h3_grid::AGENT_RESOLUTION);
            let occupied: Vec<h3o::CellIndex> =
                aipe_cells.iter().filter_map(|c| c.h3_cell).collect();

            // Init cursor at first free child.
            if placement.cursor_cell.is_none() {
                let free = children.iter().find(|c| !occupied.contains(c)).copied();
                placement.cursor_cell = free.or_else(|| children.first().copied());
            }

            let cands: Vec<h3o::CellIndex> = children
                .into_iter()
                .filter(|c| !occupied.contains(c) && Some(*c) != placement.cursor_cell)
                .collect();
            (cands, occupied)
        }
    };

    let Some(cursor_cell) = placement.cursor_cell else {
        return;
    };

    // ── Direction keys: move cursor among candidates ────────────────────
    if let Some(dir) = hex::nav_direction(&keyboard, true) {
        let cur_pos = h3_grid::cell_to_canvas_pos(cursor_cell, origin, world_origin.scale);

        let positioned: Vec<(h3o::CellIndex, Vec2)> = candidates
            .iter()
            .map(|c| {
                (
                    *c,
                    h3_grid::cell_to_canvas_pos(*c, origin, world_origin.scale),
                )
            })
            .collect();

        if let Some((next_cell, _)) = positioned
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
            placement.cursor_cell = Some(*next_cell);
        }
    }

    // ── Enter: confirm ──────────────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        if occupied.contains(&cursor_cell) {
            return;
        }

        if let Some(ref backend) = backend {
            match kind {
                PlacementKind::Space => {
                    let cell = qdos_system_api::H3Cell(u64::from(cursor_cell));
                    let region = qdos_system_api::H3Cell(u64::from(
                        cursor_cell
                            .parent(h3o::Resolution::Seven)
                            .unwrap_or(cursor_cell),
                    ));
                    backend.send(Cmd::CreateSpace(qdos_system_api::msg::space::CreateSpace {
                        cell,
                        region,
                        parent: None,
                        kind: qdos_system_api::msg::space::SpaceKind::Other(placement.name.clone()),
                    }));
                    nav.level = NavLevel::Home;
                    info!("Placement confirmed — CreateSpace \"{}\"", placement.name);
                }
                PlacementKind::Aipe { space_cell } => {
                    let space = qdos_system_api::H3Cell(u64::from(*space_cell));
                    let cell = qdos_system_api::H3Cell(u64::from(cursor_cell));
                    backend.send(Cmd::CreateAipe(qdos_system_api::msg::aipe::CreateAipe {
                        username: placement.name.clone(),
                        bio: String::new(),
                        space,
                        cell: Some(cell),
                        skills: vec![],
                        spawned_by: None,
                    }));
                    info!(
                        "Placement confirmed — CreateAipe \"{}\" at {:#x}",
                        placement.name,
                        u64::from(cursor_cell),
                    );
                }
            }
        }

        placement.pending_focus = Some(cursor_cell);
        placement.kind = None;
        placement.cursor_cell = None;
    }
}
