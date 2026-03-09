use bevy::prelude::*;

use crate::canvas::MainCamera;
use crate::command_bar::CommandBarState;
use crate::hex;
use crate::textures::PaperTextures;
use crate::theme;
use crate::wire::{WireModeState, WireViewState};
use crate::h3_grid;
use crate::zone::{
    self, AipeCell, CellBaseZ, InZone, Zone, ZoneBorder, ZoneBorderOf, ZoneIndex, ZonePlacement,
    ZoneRadius,
};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct FocusPlugin;

impl Plugin for FocusPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(NavState::default())
            .insert_resource(CameraTarget::default())
            .insert_resource(PlanetTransition::default())
            .add_systems(
                Update,
                (
                    nav_input,
                    planet_transition,
                    placement_input,
                    update_camera_target,
                    animate_camera,
                    draw_focus_ring,
                    draw_placement_cursor,
                    cell_focus_elevation,
                    zone_focus_glow,
                    dim_inactive_zones,
                    update_transition_fade,
                    update_level_hint,
                )
                    .chain(),
            )
            .add_systems(Startup, (spawn_level_hint, spawn_transition_fade));
    }
}

// ── Resources ───────────────────────────────────────────────────────────────

/// The five navigation levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavLevel {
    /// Level 0 — planet: slowly rotating globe showing H3 res1 cells.
    Planet,
    /// Level 1 — canvas: pan, Tab between zones, 1–9 jump.
    #[default]
    Canvas,
    /// Level 2 — inside a zone: arrow-keys between cells.
    Zone,
    /// Level 3 — cell focused: Enter opens panel, arrow-keys still move.
    Cell,
    /// Level 4 — panel open (placeholder for now).
    Panel,
}

impl NavLevel {
    pub fn label(self) -> &'static str {
        match self {
            NavLevel::Planet => "PLANET",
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

/// Tracks the animated transition between Planet and Canvas views.
#[derive(Resource, Default)]
pub struct PlanetTransition {
    /// Current phase of the transition, if any.
    pub phase: TransitionPhase,
    /// Crossfade factor: 0.0 = full globe, 1.0 = full canvas.
    /// Used by visibility systems to blend between the two views.
    pub crossfade: f32,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum TransitionPhase {
    /// No transition running.
    #[default]
    Idle,
    /// Rotating globe to face the target cell, then zooming in.
    ZoomingIn {
        /// Globe rotation at the start of the transition.
        start_rot: Quat,
        /// The target rotation for the globe (so the zone faces camera).
        target_rot: Quat,
        /// Progress 0..1.
        progress: f32,
    },
    /// Zooming out from canvas to planet.
    ZoomingOut {
        /// Progress 0..1.
        progress: f32,
    },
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

/// Drives the camera position and zoom.  Other systems write to this and
/// `animate_camera` smoothly lerps the actual camera toward the goal.
#[derive(Resource)]
pub struct CameraTarget {
    /// Point on the board (z = 0) that should appear at screen centre.
    pub center: Vec2,
    /// Distance from the board surface (controls zoom).
    pub distance: f32,
}

impl Default for CameraTarget {
    fn default() -> Self {
        Self {
            center: Vec2::ZERO,
            distance: theme::CAMERA_DISTANCE,
        }
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// Fullscreen fade overlay used during planet ↔ canvas transitions.
#[derive(Component)]
struct TransitionFade;

/// Marker on the small HUD text that shows current nav level.
#[derive(Component)]
struct LevelHint;

// ── Startup ─────────────────────────────────────────────────────────────────

fn spawn_level_hint(mut commands: Commands) {
    commands
        .spawn((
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

/// Spawn a fullscreen overlay node for transition fades.
/// Starts fully transparent; `update_transition_fade` drives the alpha.
fn spawn_transition_fade(mut commands: Commands) {
    commands.spawn((
        Node {
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            position_type: PositionType::Absolute,
            ..default()
        },
        BackgroundColor(Color::NONE),
        GlobalZIndex(998), // just below the HUD text
        TransitionFade,
    ));
}

/// Set the fade overlay alpha from the transition's crossfade value.
fn update_transition_fade(
    transition: Res<PlanetTransition>,
    mut query: Query<&mut BackgroundColor, With<TransitionFade>>,
) {
    let alpha = transition.crossfade;
    let color = if alpha > 0.001 {
        // Use the canvas background color for a natural paper-white fade.
        theme::with_alpha(theme::CANVAS_BG, alpha)
    } else {
        Color::NONE
    };
    for mut bg in query.iter_mut() {
        bg.0 = color;
    }
}

// ── Helpers: key mapping ────────────────────────────────────────────────────

fn shift_held(keyboard: &ButtonInput<KeyCode>) -> bool {
    keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight)
}

/// Continuous pan direction (Shift held).
fn pan_direction(keyboard: &ButtonInput<KeyCode>) -> Vec2 {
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

// ── Input handling ──────────────────────────────────────────────────────────

/// Central input dispatcher — reads keys and updates `NavState` + `CameraTarget`.
#[allow(clippy::too_many_arguments)]
fn nav_input(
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
    globe_q: Query<&Transform, With<crate::canvas::PlanetGlobe>>,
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
    globe_q: &Query<&Transform, With<crate::canvas::PlanetGlobe>>,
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

// ── Planet transition ───────────────────────────────────────────────────────

/// Transition duration in seconds.
const TRANSITION_DURATION: f32 = 1.1;

/// Progress at which the screen fade peaks (fully opaque) and the scene
/// swaps from globe to canvas (or vice-versa).  At 0.65 the globe has
/// had time to rotate and zoom in close before the fade begins.
const SWAP_POINT: f32 = 0.65;

/// How wide the fade bell is: the fade is fully transparent outside
/// [SWAP_POINT - FADE_HALF, SWAP_POINT + FADE_HALF] and opaque at SWAP_POINT.
const FADE_HALF: f32 = 0.15;

/// Drives the animated zoom-in / zoom-out between Planet and Canvas.
///
/// Uses a fullscreen fade overlay (warm white) that peaks at the swap
/// point.  While the overlay is opaque, the globe/canvas visibility is
/// swapped.  The camera smoothly zooms the entire time with a single
/// ease curve — no sub-segment jerkiness.
fn planet_transition(
    mut nav: ResMut<NavState>,
    mut transition: ResMut<PlanetTransition>,
    mut target: ResMut<CameraTarget>,
    mut camera_q: Query<&mut Transform, (With<MainCamera>, Without<crate::canvas::PlanetGlobe>)>,
    mut globe_q: Query<
        &mut Transform,
        (
            With<crate::canvas::PlanetGlobe>,
            Without<MainCamera>,
        ),
    >,
    time: Res<Time>,
) {
    let dt = time.delta_secs();
    let tilt = theme::CAMERA_TILT_DEG.to_radians();

    let phase = transition.phase;

    match phase {
        TransitionPhase::Idle => {}

        TransitionPhase::ZoomingIn {
            start_rot,
            target_rot,
            progress,
        } => {
            let p = (progress + dt / TRANSITION_DURATION).min(1.0);
            let t = ease_in_out(p);

            // Globe rotation: slerp smoothly over the whole animation.
            if let Ok(mut globe_tf) = globe_q.single_mut() {
                globe_tf.rotation = start_rot.slerp(target_rot, t);
            }

            // Camera: smooth zoom from planet distance → canvas distance.
            let dist = theme::PLANET_CAMERA_DISTANCE
                + (theme::CAMERA_DISTANCE - theme::PLANET_CAMERA_DISTANCE) * t;
            if let Ok(mut cam_tf) = camera_q.single_mut() {
                cam_tf.translation =
                    Vec3::new(0.0, -dist * tilt.sin(), dist * tilt.cos());
            }

            // Fade overlay: bell curve peaking at SWAP_POINT.
            transition.crossfade = fade_bell(p);

            // Swap scene at the peak of the fade.
            if p >= SWAP_POINT && nav.level == NavLevel::Planet {
                nav.level = NavLevel::Canvas;
            }

            if p >= 1.0 {
                target.center = Vec2::ZERO;
                target.distance = theme::CAMERA_DISTANCE;
                transition.crossfade = 0.0;
                transition.phase = TransitionPhase::Idle;
            } else {
                transition.phase = TransitionPhase::ZoomingIn {
                    start_rot,
                    target_rot,
                    progress: p,
                };
            }
        }

        TransitionPhase::ZoomingOut { progress } => {
            let p = (progress + dt / TRANSITION_DURATION).min(1.0);
            let t = ease_in_out(p);

            // Camera: smooth zoom from canvas distance → planet distance.
            let dist = theme::CAMERA_DISTANCE
                + (theme::PLANET_CAMERA_DISTANCE - theme::CAMERA_DISTANCE) * t;
            if let Ok(mut cam_tf) = camera_q.single_mut() {
                cam_tf.translation =
                    Vec3::new(0.0, -dist * tilt.sin(), dist * tilt.cos());
            }

            // Fade overlay.
            transition.crossfade = fade_bell(p);

            // Swap scene at the peak of the fade.
            if p >= SWAP_POINT && nav.level != NavLevel::Planet {
                nav.level = NavLevel::Planet;
            }

            if p >= 1.0 {
                target.center = Vec2::ZERO;
                target.distance = theme::PLANET_CAMERA_DISTANCE;
                transition.crossfade = 0.0;
                transition.phase = TransitionPhase::Idle;
            } else {
                transition.phase = TransitionPhase::ZoomingOut { progress: p };
            }
        }
    }
}

/// Bell-shaped fade: 0 → 1 → 0 centered on `SWAP_POINT`.
/// Returns the opacity of the fullscreen fade overlay.
fn fade_bell(p: f32) -> f32 {
    let d = ((p - SWAP_POINT) / FADE_HALF).abs();
    (1.0 - d).max(0.0)
}

/// Smooth ease-in-out curve (cubic).
fn ease_in_out(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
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

// ── Level 1: Zone ───────────────────────────────────────────────────────────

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

// ── Level 2: Cell ───────────────────────────────────────────────────────────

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

// ── Level 3: Panel ──────────────────────────────────────────────────────────

fn handle_panel_input(keyboard: &ButtonInput<KeyCode>, nav: &mut NavState) {
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Cell;
    }
}

// ── Placement input ─────────────────────────────────────────────────────────

/// Handles input while the zone-placement picker is active.
///
/// mnei / arrow keys move the cursor between grid cells (skipping occupied
/// ones).  Enter confirms, Escape cancels.
#[allow(clippy::too_many_arguments)]
fn placement_input(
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

        // Generate an H3 cell for the new zone.  Use the placement cursor
        // cell if available, otherwise pick a random one.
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

// ── Camera target tracking ──────────────────────────────────────────────────

fn update_camera_target(
    nav: Res<NavState>,
    placement: Res<ZonePlacement>,
    mut target: ResMut<CameraTarget>,
    zones: Query<(&Transform, &ZoneRadius), With<Zone>>,
) {
    // During placement, track the cursor.
    if placement.active && placement.is_changed() {
        let pos = hex::axial_to_pixel(
            placement.cursor_q,
            placement.cursor_r,
            theme::GRID_HEX_RADIUS,
        );
        target.center = pos;
        target.distance = theme::CAMERA_DISTANCE;
        return;
    }

    if !nav.is_changed() {
        return;
    }

    // Planet view: center on origin, zoom way out.
    if nav.level == NavLevel::Planet {
        target.center = Vec2::ZERO;
        target.distance = theme::PLANET_CAMERA_DISTANCE;
        return;
    }

    if let Some(zone_e) = nav.focused_zone
        && let Ok((tf, zr)) = zones.get(zone_e)
    {
        target.center = tf.translation.truncate();

        let inside = matches!(nav.level, NavLevel::Zone | NavLevel::Cell | NavLevel::Panel);
        if inside {
            let half_tan = (theme::CAMERA_FOV * 0.5).tan();
            let d = zr.0 / (theme::ZONE_ZOOM_FRACTION * half_tan);
            target.distance = d.max(theme::MIN_ZOOM_DISTANCE);
        } else {
            target.distance = theme::CAMERA_DISTANCE;
        }
    }
}

/// Smoothly move the camera toward `CameraTarget`.
fn animate_camera(
    target: Res<CameraTarget>,
    transition: Res<PlanetTransition>,
    time: Res<Time>,
    mut camera_q: Query<&mut Transform, With<MainCamera>>,
) {
    // During transitions, planet_transition drives the camera directly.
    if transition.phase != TransitionPhase::Idle {
        return;
    }

    let Ok(mut cam_tf) = camera_q.single_mut() else {
        return;
    };

    let tilt = theme::CAMERA_TILT_DEG.to_radians();
    let goal = Vec3::new(
        target.center.x,
        target.center.y - target.distance * tilt.sin(),
        target.distance * tilt.cos(),
    );

    let blend = (theme::CAMERA_LERP_SPEED * time.delta_secs()).min(1.0);
    let delta = (goal - cam_tf.translation) * blend;
    cam_tf.translation += delta;
}

// ── Placement cursor ────────────────────────────────────────────────────────

/// Draw a pulsing hex outline at the placement cursor position.
fn draw_placement_cursor(placement: Res<ZonePlacement>, mut gizmos: Gizmos, time: Res<Time>) {
    if !placement.active {
        return;
    }

    let pos = hex::axial_to_pixel(
        placement.cursor_q,
        placement.cursor_r,
        theme::GRID_HEX_RADIUS,
    );

    let t = time.elapsed_secs();
    let pulse = 0.45 + 0.55 * (t * 3.0).sin().abs();
    let color = theme::with_alpha(theme::FOCUS_RING, pulse);

    let radius = theme::GRID_HEX_RADIUS * 0.98;
    let z = 0.5;

    // Draw two concentric rings for thickness.
    for offset in [-2.0_f32, 0.0, 2.0] {
        draw_hex_ring_3d(&mut gizmos, pos, z, radius + offset, 0.0, color);
    }
}

// ── Focus ring drawing ──────────────────────────────────────────────────────

fn draw_focus_ring(
    nav: Res<NavState>,
    mut gizmos: Gizmos,
    time: Res<Time>,
    zone_q: Query<(&Transform, &ZoneRadius, &Zone), With<Zone>>,
    cell_q: Query<&Transform, With<AipeCell>>,
) {
    let t = time.elapsed_secs();
    let pulse = 0.85 + 0.15 * (t * 3.5).sin();
    let color = theme::with_alpha(theme::FOCUS_RING, pulse);

    match nav.level {
        NavLevel::Planet => {
            // No focus ring on the planet view.
        }
        NavLevel::Canvas => {
            if let Some(zone_e) = nav.focused_zone
                && let Ok((tf, zr, zone)) = zone_q.get(zone_e)
            {
                let center = tf.translation.truncate();
                let z = tf.translation.z + theme::ZONE_FILL_HEIGHT + 1.0;
                let radius = zr.0 + theme::ZONE_BORDER_THICKNESS + 4.0;
                let tilt = zone.rotation_deg.to_radians();
                draw_hex_ring_3d(&mut gizmos, center, z, radius, tilt, color);
                draw_hex_ring_3d(&mut gizmos, center, z, radius + 1.5, tilt, color);
            }
        }
        NavLevel::Zone | NavLevel::Cell | NavLevel::Panel => {
            if let Some(zone_e) = nav.focused_zone
                && let Ok((tf, zr, zone)) = zone_q.get(zone_e)
            {
                let center = tf.translation.truncate();
                let z = tf.translation.z + theme::ZONE_FILL_HEIGHT + 1.0;
                let radius = zr.0 + theme::ZONE_BORDER_THICKNESS + 4.0;
                let tilt = zone.rotation_deg.to_radians();
                let dim = theme::with_alpha(theme::FOCUS_RING, 0.3);
                draw_hex_ring_3d(&mut gizmos, center, z, radius, tilt, dim);
            }
            if let Some(cell_e) = nav.focused_cell
                && let Ok(tf) = cell_q.get(cell_e)
            {
                let center = tf.translation.truncate();
                let z = tf.translation.z + theme::CELL_FILL_HEIGHT + 1.0;
                let radius = theme::HEX_CELL_RADIUS + theme::CELL_RING_THICKNESS + 4.0;
                draw_hex_ring_3d(&mut gizmos, center, z, radius, 0.0, color);
                draw_hex_ring_3d(&mut gizmos, center, z, radius + 1.5, 0.0, color);
            }
        }
    }
}

fn draw_hex_ring_3d(
    gizmos: &mut Gizmos,
    center: Vec2,
    z: f32,
    radius: f32,
    tilt: f32,
    color: Color,
) {
    let verts = hex::hex_vertices(radius);
    let rot = Mat2::from_angle(tilt);
    for i in 0..6 {
        let a = center + rot * verts[i];
        let b = center + rot * verts[(i + 1) % 6];
        gizmos.line(Vec3::new(a.x, a.y, z), Vec3::new(b.x, b.y, z), color);
    }
}

// ── Cell focus elevation ────────────────────────────────────────────────────

fn cell_focus_elevation(
    nav: Res<NavState>,
    time: Res<Time>,
    mut cells: Query<(Entity, &mut Transform, &CellBaseZ), With<AipeCell>>,
) {
    let blend = (6.0 * time.delta_secs()).min(1.0);
    let should_elevate = matches!(nav.level, NavLevel::Zone | NavLevel::Cell | NavLevel::Panel);

    for (entity, mut tf, base) in cells.iter_mut() {
        let target_z = if should_elevate && Some(entity) == nav.focused_cell {
            base.0 + theme::CELL_FOCUS_ELEVATION
        } else {
            base.0
        };
        tf.translation.z += (target_z - tf.translation.z) * blend;
    }
}

// ── Zone focus glow ─────────────────────────────────────────────────────────

fn zone_focus_glow(
    nav: Res<NavState>,
    borders: Query<(&ZoneBorderOf, &MeshMaterial3d<StandardMaterial>), With<ZoneBorder>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    time: Res<Time>,
) {
    let pulse = 0.70 + 0.30 * (time.elapsed_secs() * 2.5).sin();

    for (border_of, mat_handle) in &borders {
        let is_focused = Some(border_of.0) == nav.focused_zone;

        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            if is_focused {
                // Focused zone: pulsing amber glow layered on top.
                let amber = theme::FOCUS_RING.to_srgba();
                let strength = theme::ZONE_GLOW_STRENGTH * pulse;
                mat.emissive = LinearRgba::new(
                    amber.red * strength,
                    amber.green * strength,
                    amber.blue * strength,
                    1.0,
                );
            } else {
                // Unfocused zones: restore the baseline self-luminous
                // border colour so it remains visible under bright light
                // (previously BLACK, which wiped out the spawn-time glow).
                let bc = mat.base_color.to_srgba();
                let s = theme::ZONE_BORDER_EMISSIVE;
                mat.emissive = LinearRgba::new(bc.red * s, bc.green * s, bc.blue * s, 1.0);
            }
        }
    }
}

// ── Dim inactive zones ──────────────────────────────────────────────────────

/// When the user drills into a zone, fade out every *other* zone (fill +
/// border) and hide their cells so the active zone dominates the view.
/// Exiting back to Canvas restores everything.
fn dim_inactive_zones(
    nav: Res<NavState>,
    zone_fills: Query<(Entity, &MeshMaterial3d<StandardMaterial>), With<Zone>>,
    borders: Query<(&ZoneBorderOf, &MeshMaterial3d<StandardMaterial>), With<ZoneBorder>>,
    mut cells: Query<(Entity, &InZone, &mut Visibility), With<AipeCell>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !nav.is_changed() {
        return;
    }

    let on_planet = nav.level == NavLevel::Planet;
    let inside = matches!(nav.level, NavLevel::Zone | NavLevel::Cell | NavLevel::Panel);

    // Helper: set alpha on a material, toggling alpha mode as needed.
    let set_alpha = |mat: &mut StandardMaterial, active: bool| {
        let c = mat.base_color.to_srgba();
        if on_planet {
            // Hide all zone geometry during planet view.
            mat.base_color = Color::srgba(c.red, c.green, c.blue, 0.0);
            mat.alpha_mode = AlphaMode::Blend;
        } else if inside && !active {
            mat.base_color = Color::srgba(c.red, c.green, c.blue, theme::ZONE_DIM_ALPHA);
            mat.alpha_mode = AlphaMode::Blend;
        } else {
            mat.base_color = Color::srgba(c.red, c.green, c.blue, 1.0);
            mat.alpha_mode = AlphaMode::Opaque;
        }
    };

    // ── Zone fills ──────────────────────────────────────────────────────
    for (entity, mat_handle) in zone_fills.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, Some(entity) == nav.focused_zone);
        }
    }

    // ── Zone borders ────────────────────────────────────────────────────
    for (border_of, mat_handle) in borders.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, Some(border_of.0) == nav.focused_zone);
        }
    }

    // ── Cells of non-focused zones: hide entirely ───────────────────────
    for (_entity, in_zone, mut vis) in cells.iter_mut() {
        if on_planet {
            *vis = Visibility::Hidden;
        } else {
            let active = Some(in_zone.0) == nav.focused_zone;
            *vis = if inside && !active {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
        }
    }
}

// ── Level hint HUD ──────────────────────────────────────────────────────────

fn update_level_hint(
    nav: Res<NavState>,
    placement: Res<ZonePlacement>,
    wire_mode: Res<WireModeState>,
    wire_view: Res<WireViewState>,
    mut query: Query<&mut Text, With<LevelHint>>,
) {
    if !nav.is_changed()
        && !placement.is_changed()
        && !wire_mode.is_changed()
        && !wire_view.is_changed()
    {
        return;
    }

    for mut text in &mut query {
        if placement.active {
            **text = format!(
                "PLACE ZONE · \"{}\"  ↑↓←→ move · Enter place · Esc cancel",
                placement.name
            );
            return;
        }

        let base = match nav.level {
            NavLevel::Canvas => nav.level.label().to_string(),
            _ => {
                let idx = nav.focused_zone.map(|_| "").unwrap_or("");
                format!("{}{}", nav.level.label(), idx)
            }
        };

        **text = if wire_mode.active {
            format!("{} · WIRE MODE", base)
        } else if wire_view.active {
            format!("{} · WIRE VIEW", base)
        } else {
            base
        };
    }
}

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
