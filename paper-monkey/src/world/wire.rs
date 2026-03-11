use bevy::prelude::*;

use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::navigation::{NavLevel, NavState};
use crate::core::hex;
use crate::rendering::hex_mesh;
use crate::rendering::theme;
use crate::world::space::{AipeCell, InSpace, Space, SpaceBorder, SpaceShadow};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct WirePlugin;

impl Plugin for WirePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(WireModeState::default())
            .insert_resource(WireViewState::default())
            .add_systems(PostStartup, spawn_demo_wires)
            .add_systems(
                Update,
                (
                    toggle_wire_view,
                    wire_mode_input,
                    render_wires,
                    dim_spaces_for_wire_view,
                )
                    .chain(),
            );
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// A connection between two aipe cells (source → target).
/// Each wire is its own entity.
#[derive(Component)]
pub struct WireConnection {
    pub source: Entity,
    pub target: Entity,
}

// ── Resources ───────────────────────────────────────────────────────────────

/// State for interactive wire-creation mode (§5.6).
#[derive(Resource, Default)]
pub struct WireModeState {
    /// Whether wire mode is currently active.
    pub active: bool,
    /// The source aipe cell entity that we're wiring from.
    pub source: Option<Entity>,
    /// The candidate target cell entity the user is hovering/navigating to.
    pub candidate: Option<Entity>,
}

/// Whether the full wire-view overlay is active (§11.2, `W` key).
#[derive(Resource, Default)]
pub struct WireViewState {
    pub active: bool,
}

// ── Constants ───────────────────────────────────────────────────────────────

/// Length of each dash segment in the perforated fold line.
const DASH_LENGTH: f32 = 8.0;
/// Length of each gap in the perforated fold line.
const GAP_LENGTH: f32 = 5.0;
/// Number of sample points along each bezier curve for rendering.
const CURVE_SAMPLES: usize = 48;
/// Size of the arrowhead lines at the target end.
const ARROW_SIZE: f32 = 10.0;
/// Angle of arrowhead wings (radians, ±from reverse tangent).
const ARROW_ANGLE: f32 = 0.45;
/// Default wire alpha in normal mode.
const WIRE_ALPHA_DEFAULT: f32 = 0.35;
/// Wire alpha when highlighted (focused cell's wires).
const WIRE_ALPHA_HIGHLIGHT: f32 = 0.95;
/// Wire alpha when dimmed (non-focused wires when a cell is focused).
const WIRE_ALPHA_DIM: f32 = 0.12;
/// Wire alpha in full wire-view mode.
const WIRE_ALPHA_FULL: f32 = 0.85;
/// Wire alpha for the live preview wire in wire mode.
const WIRE_ALPHA_PREVIEW: f32 = 0.7;
/// How far the bezier control point is offset perpendicular to the direct line,
/// as a fraction of the distance between source and target.
const CURVE_OFFSET_FRACTION: f32 = 0.2;

// ── Demo wires ──────────────────────────────────────────────────────────────

/// After demo spaces are spawned, create some wires between cells by name.
fn spawn_demo_wires(mut commands: Commands, cells: Query<(Entity, &AipeCell)>) {
    let demo_connections: &[(&str, &str)] = &[
        ("Scraper", "Summarizer"),
        ("Summarizer", "Analyst"),
        ("Analyst", "Writer"),
        ("Writer", "Editor"),
        ("Editor", "Publisher"),
        ("Conductor", "Scraper"),
        ("Conductor", "Writer"),
        ("Router", "Publisher"),
    ];

    let name_map: Vec<(Entity, String)> = cells
        .iter()
        .map(|(e, cell)| (e, cell.name.clone()))
        .collect();

    let find = |name: &str| name_map.iter().find(|(_, n)| n == name).map(|(e, _)| *e);

    for (src_name, tgt_name) in demo_connections {
        if let (Some(src), Some(tgt)) = (find(src_name), find(tgt_name)) {
            commands.spawn(WireConnection {
                source: src,
                target: tgt,
            });
        }
    }
}

// ── Wire view toggle ────────────────────────────────────────────────────────

/// `W` key toggles wire-view mode (all wires full opacity, spaces dim).
fn toggle_wire_view(
    keyboard: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    wire_mode: Res<WireModeState>,
    mut wire_view: ResMut<WireViewState>,
) {
    // Only toggle from Navigation layer, and not during wire mode.
    if focus.layer != InputLayer::Navigation || wire_mode.active {
        return;
    }

    if keyboard.just_pressed(KeyCode::KeyW) {
        wire_view.active = !wire_view.active;
    }
}

// ── Wire mode input ─────────────────────────────────────────────────────────

/// Handle wire-mode interaction (§5.6):
/// - `O` at Cell level enters wire mode with current cell as source.
/// - Arrow keys navigate to candidate target.
/// - `Enter` confirms (creates or removes wire).
/// - `Escape` cancels.
#[allow(clippy::too_many_arguments)]
fn wire_mode_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
    mut wire_mode: ResMut<WireModeState>,
    mut nav: ResMut<NavState>,
    focus: Res<InputFocus>,
    cells: Query<(Entity, &InSpace, &Transform), With<AipeCell>>,
    existing_wires: Query<(Entity, &WireConnection)>,
) {
    // Wire mode activation needs Navigation layer, active wire mode needs WireMode layer.
    if focus.layer != InputLayer::Navigation && focus.layer != InputLayer::WireMode {
        return;
    }

    // ── Enter wire mode with `O` at Cell level ──────────────────────────
    if !wire_mode.active && nav.level == NavLevel::Cell && keyboard.just_pressed(KeyCode::KeyO) {
        if let Some(cell_e) = nav.focused_cell {
            wire_mode.active = true;
            wire_mode.source = Some(cell_e);
            wire_mode.candidate = None;
        }
        return;
    }

    if !wire_mode.active {
        return;
    }

    // ── Escape: cancel wire mode ────────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Escape) {
        wire_mode.active = false;
        wire_mode.source = None;
        wire_mode.candidate = None;
        return;
    }

    // ── Directional navigation across ALL cells (not just current space) ─
    if let Some(direction) = hex::nav_direction(&keyboard, false) {
        let source = wire_mode.source.unwrap_or(Entity::PLACEHOLDER);

        let all_cells: Vec<(Entity, Vec2)> = cells
            .iter()
            .map(|(e, _, tf)| (e, tf.translation.truncate()))
            .collect();

        let current = wire_mode
            .candidate
            .or(wire_mode.source)
            .unwrap_or(Entity::PLACEHOLDER);

        let current_pos = all_cells
            .iter()
            .find(|(e, _)| *e == current)
            .map(|(_, p)| *p);

        if let Some(origin) = current_pos {
            // Build candidates excluding the source cell.
            let non_source: Vec<(Entity, Vec2)> = all_cells
                .iter()
                .filter(|(e, _)| *e != source)
                .copied()
                .collect();

            if let Some(next) =
                hex::find_nearest_in_direction(origin, direction, &non_source, current)
            {
                wire_mode.candidate = Some(next);
                nav.focused_cell = Some(next);
                if let Ok((_, in_space, _)) = cells.get(next) {
                    nav.focused_space = Some(in_space.0);
                }
            }
        } else if !all_cells.is_empty() {
            // No current position — pick first cell that isn't the source.
            if let Some((e, _)) = all_cells.iter().find(|(e, _)| *e != source) {
                wire_mode.candidate = Some(*e);
                nav.focused_cell = Some(*e);
            }
        }
    }

    // ── Tab: cycle through all cells ────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Tab) {
        let source = wire_mode.source.unwrap_or(Entity::PLACEHOLDER);
        let all_cells: Vec<Entity> = cells
            .iter()
            .map(|(e, _, _)| e)
            .filter(|e| *e != source)
            .collect();

        if !all_cells.is_empty() {
            let current_idx = wire_mode
                .candidate
                .and_then(|c| all_cells.iter().position(|e| *e == c));

            let next_idx = current_idx.map_or(0, |i| (i + 1) % all_cells.len());
            let next = all_cells[next_idx];

            wire_mode.candidate = Some(next);
            nav.focused_cell = Some(next);
            if let Ok((_, in_space, _)) = cells.get(next) {
                nav.focused_space = Some(in_space.0);
            }
        }
    }

    // ── Enter: confirm connection ───────────────────────────────────────
    if keyboard.just_pressed(KeyCode::Enter) {
        if let (Some(src), Some(tgt)) = (wire_mode.source, wire_mode.candidate) {
            let existing = existing_wires
                .iter()
                .find(|(_, w)| w.source == src && w.target == tgt);

            if let Some((wire_entity, _)) = existing {
                commands.entity(wire_entity).despawn();
                info!("Removed wire");
            } else {
                commands.spawn(WireConnection {
                    source: src,
                    target: tgt,
                });
                info!("Created wire");
            }
        }

        wire_mode.active = false;
        wire_mode.source = None;
        wire_mode.candidate = None;
    }
}

// ── Wire rendering ──────────────────────────────────────────────────────────

/// Render all wires using gizmos — dashed bezier curves with arrowheads.
#[allow(clippy::too_many_arguments)]
fn render_wires(
    mut gizmos: Gizmos,
    wires: Query<&WireConnection>,
    cell_q: Query<&Transform, With<AipeCell>>,
    nav: Res<NavState>,
    wire_mode: Res<WireModeState>,
    wire_view: Res<WireViewState>,
    time: Res<Time>,
) {
    let focused_cell = nav.focused_cell;
    let cell_focused = matches!(nav.level, NavLevel::Cell | NavLevel::Panel);

    // Wire Z: float above space/cell surfaces so wires are clearly visible.
    let wire_z_boost = theme::SPACE_BORDER_HEIGHT
        + theme::SPACE_FILL_HEIGHT
        + theme::CELL_ELEVATION
        + theme::CELL_RING_HEIGHT
        + theme::CELL_FILL_HEIGHT
        + 2.0;

    // ── Render existing wires ───────────────────────────────────────────
    for wire in wires.iter() {
        let (Ok(src_tf), Ok(tgt_tf)) = (cell_q.get(wire.source), cell_q.get(wire.target)) else {
            continue;
        };

        let src_pos = src_tf.translation.truncate();
        let tgt_pos = tgt_tf.translation.truncate();

        // Determine wire alpha based on visibility mode.
        let alpha = if wire_view.active {
            WIRE_ALPHA_FULL
        } else if wire_mode.active {
            let is_source_wire = wire_mode
                .source
                .is_some_and(|s| wire.source == s || wire.target == s);
            if is_source_wire {
                WIRE_ALPHA_HIGHLIGHT
            } else {
                WIRE_ALPHA_DIM
            }
        } else if cell_focused {
            let is_connected =
                focused_cell.is_some_and(|fc| wire.source == fc || wire.target == fc);
            if is_connected {
                WIRE_ALPHA_HIGHLIGHT
            } else {
                WIRE_ALPHA_DIM
            }
        } else {
            WIRE_ALPHA_DEFAULT
        };

        let is_highlighted = alpha > WIRE_ALPHA_DEFAULT;
        let base_color = if is_highlighted {
            theme::FOCUS_RING
        } else {
            theme::WIRE_COLOR
        };

        draw_wire(
            &mut gizmos,
            src_pos,
            tgt_pos,
            theme::with_alpha(base_color, alpha),
            wire.source,
            wire.target,
            wire_z_boost,
        );
    }

    // ── Render live preview wire in wire mode ───────────────────────────
    if wire_mode.active {
        if let (Some(src), Some(tgt)) = (wire_mode.source, wire_mode.candidate)
            && let (Ok(src_tf), Ok(tgt_tf)) = (cell_q.get(src), cell_q.get(tgt))
        {
            let t = time.elapsed_secs();
            let pulse = 0.6 + 0.4 * (t * 4.0).sin().abs();
            draw_wire(
                &mut gizmos,
                src_tf.translation.truncate(),
                tgt_tf.translation.truncate(),
                theme::with_alpha(theme::FOCUS_RING, WIRE_ALPHA_PREVIEW * pulse),
                src,
                tgt,
                wire_z_boost,
            );
        }

        // Draw a dashed hex ring around the source cell.
        if let Some(src) = wire_mode.source
            && let Ok(src_tf) = cell_q.get(src)
        {
            let center = src_tf.translation.truncate();
            let z = src_tf.translation.z + theme::CELL_FILL_HEIGHT + 2.0;
            let radius = theme::HEX_CELL_RADIUS + theme::CELL_RING_THICKNESS + 6.0;
            let pulse = 0.7 + 0.3 * (time.elapsed_secs() * 3.0).sin();
            draw_dashed_hex_3d(
                &mut gizmos,
                center,
                z,
                radius,
                theme::with_alpha(theme::FOCUS_RING, pulse),
            );
        }
    }
}

// ── Drawing helpers ─────────────────────────────────────────────────────────

/// Draw a complete wire between two positions: dashed bezier curve + arrowhead.
fn draw_wire(
    gizmos: &mut Gizmos,
    src: Vec2,
    tgt: Vec2,
    color: Color,
    src_entity: Entity,
    tgt_entity: Entity,
    z_boost: f32,
) {
    let diff = tgt - src;
    let dist = diff.length();
    if dist < 1.0 {
        return;
    }

    // Compute bezier control point: offset perpendicular to the direct line.
    let mid = (src + tgt) * 0.5;
    let dir_norm = diff.normalize();
    let perp = Vec2::new(-dir_norm.y, dir_norm.x);

    // Offset direction is deterministic based on entity indices so
    // overlapping wires fan out.
    let hash_val = (src_entity.index() as f32 * 7.3 + tgt_entity.index() as f32 * 13.7).sin();
    let offset_sign = if hash_val > 0.0 { 1.0 } else { -1.0 };
    let offset_mag = dist * CURVE_OFFSET_FRACTION * (0.8 + hash_val.abs() * 0.4);

    let control = mid + perp * offset_sign * offset_mag;

    // Sample the quadratic bezier in 2D, then lift each point to 3D.
    let points_2d = sample_quadratic_bezier(src, control, tgt, CURVE_SAMPLES);

    // Shorten the wire at both ends so it doesn't overlap the hex cells.
    let cell_edge = theme::HEX_CELL_RADIUS + theme::CELL_RING_THICKNESS + 2.0;
    let trimmed = trim_curve_ends(&points_2d, cell_edge);

    if trimmed.len() < 2 {
        return;
    }

    // Lift 2D points to 3D on the globe surface.
    let points_3d: Vec<Vec3> = trimmed
        .iter()
        .map(|p| {
            let z = hex_mesh::globe_z(p.x, p.y, theme::GLOBE_RADIUS) + z_boost;
            Vec3::new(p.x, p.y, z)
        })
        .collect();

    draw_dashed_polyline_3d(gizmos, &points_3d, color);

    // Draw arrowhead at the target end.
    let n = points_3d.len();
    let tip = points_3d[n - 1];
    let prev = points_3d[n.saturating_sub(3)];
    let tangent = (tip - prev).normalize_or_zero();

    if tangent.length_squared() > 0.5 {
        draw_arrowhead_3d(gizmos, tip, tangent, color);
    }
}

/// Sample a quadratic bezier curve: B(t) = (1-t)²·P0 + 2(1-t)t·P1 + t²·P2
fn sample_quadratic_bezier(p0: Vec2, p1: Vec2, p2: Vec2, samples: usize) -> Vec<Vec2> {
    (0..=samples)
        .map(|i| {
            let t = i as f32 / samples as f32;
            let u = 1.0 - t;
            p0 * (u * u) + p1 * (2.0 * u * t) + p2 * (t * t)
        })
        .collect()
}

/// Trim a polyline by removing points that are within `margin` of either endpoint.
fn trim_curve_ends(points: &[Vec2], margin: f32) -> Vec<Vec2> {
    if points.len() < 2 {
        return points.to_vec();
    }

    let start = points[0];
    let end = points[points.len() - 1];
    let margin_sq = margin * margin;

    points
        .iter()
        .copied()
        .filter(|p| {
            (*p - start).length_squared() > margin_sq && (*p - end).length_squared() > margin_sq
        })
        .collect()
}

/// Draw a dashed polyline through 3D points.
fn draw_dashed_polyline_3d(gizmos: &mut Gizmos, points: &[Vec3], color: Color) {
    if points.len() < 2 {
        return;
    }

    let total_length: f32 = points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    if total_length < 1.0 {
        return;
    }

    let dash_cycle = DASH_LENGTH + GAP_LENGTH;
    let mut accumulated = 0.0_f32;

    for window in points.windows(2) {
        let a = window[0];
        let b = window[1];
        let seg_len = (b - a).length();
        if seg_len < 0.001 {
            continue;
        }

        let seg_start_acc = accumulated;
        let seg_end_acc = accumulated + seg_len;

        let mut cursor = seg_start_acc;
        while cursor < seg_end_acc {
            let cycle_pos = cursor % dash_cycle;
            if cycle_pos < DASH_LENGTH {
                let draw_len = (DASH_LENGTH - cycle_pos).min(seg_end_acc - cursor);

                let t_start = (cursor - seg_start_acc) / seg_len;
                let t_end = ((cursor + draw_len) - seg_start_acc) / seg_len;

                gizmos.line(
                    a.lerp(b, t_start.clamp(0.0, 1.0)),
                    a.lerp(b, t_end.clamp(0.0, 1.0)),
                    color,
                );

                cursor += draw_len;
            } else {
                cursor += dash_cycle - cycle_pos;
            }
        }

        accumulated = seg_end_acc;
    }
}

/// Draw a small arrowhead (two lines forming a V) at `tip` pointing in `direction` — 3D.
fn draw_arrowhead_3d(gizmos: &mut Gizmos, tip: Vec3, direction: Vec3, color: Color) {
    let back_2d = Vec2::new(-direction.x, -direction.y).normalize_or_zero();

    let wing_left = tip + (Mat2::from_angle(ARROW_ANGLE) * back_2d * ARROW_SIZE).extend(0.0);
    let wing_right = tip + (Mat2::from_angle(-ARROW_ANGLE) * back_2d * ARROW_SIZE).extend(0.0);

    gizmos.line(tip, wing_left, color);
    gizmos.line(tip, wing_right, color);
}

/// Draw a dashed hexagon outline in 3D (used for wire-mode source indicator).
fn draw_dashed_hex_3d(gizmos: &mut Gizmos, center: Vec2, z: f32, radius: f32, color: Color) {
    let verts = hex::hex_vertices(radius);
    for i in 0..6 {
        let a = center + verts[i];
        let b = center + verts[(i + 1) % 6];
        draw_dashed_polyline_3d(
            gizmos,
            &[Vec3::new(a.x, a.y, z), Vec3::new(b.x, b.y, z)],
            color,
        );
    }
}

// ── Public helpers for command bar integration ──────────────────────────────

/// Create a wire between two cells by entity.
pub fn create_wire(commands: &mut Commands, source: Entity, target: Entity) {
    commands.spawn(WireConnection { source, target });
}

/// Remove a wire between two cells, if it exists.  Returns true if a wire was removed.
pub fn remove_wire(
    commands: &mut Commands,
    wires: &Query<(Entity, &WireConnection)>,
    source: Entity,
    target: Entity,
) -> bool {
    if let Some((wire_e, _)) = wires
        .iter()
        .find(|(_, w)| w.source == source && w.target == target)
    {
        commands.entity(wire_e).despawn();
        return true;
    }
    false
}

// ── Space dimming for wire view / wire mode ──────────────────────────────────

/// When wire-view mode or wire-mode is active, dim space fills, borders, and
/// shadows so the wires stand out clearly against a muted canvas.
fn dim_spaces_for_wire_view(
    wire_mode: Res<WireModeState>,
    wire_view: Res<WireViewState>,
    space_fills: Query<&MeshMaterial3d<StandardMaterial>, With<Space>>,
    space_borders: Query<&MeshMaterial3d<StandardMaterial>, With<SpaceBorder>>,
    space_shadows: Query<&MeshMaterial3d<StandardMaterial>, With<SpaceShadow>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !wire_mode.is_changed() && !wire_view.is_changed() {
        return;
    }

    let dimming = wire_view.active || wire_mode.active;
    let fill_alpha = if dimming { 0.35 } else { 1.0 };
    let border_alpha = if dimming { 0.25 } else { 1.0 };
    let shadow_alpha = if dimming { 0.06 } else { 0.15 };

    let set_alpha = |mat: &mut StandardMaterial, alpha: f32| {
        let srgba = mat.base_color.to_srgba();
        mat.base_color = Color::srgba(srgba.red, srgba.green, srgba.blue, alpha);
    };

    for mat_handle in space_fills.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, fill_alpha);
        }
    }

    for mat_handle in space_borders.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, border_alpha);
        }
    }

    for mat_handle in space_shadows.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, shadow_alpha);
        }
    }
}

/// Find a cell entity by name (case-insensitive).
pub fn find_cell_by_name(name: &str, cells: &Query<(Entity, &AipeCell)>) -> Option<Entity> {
    let lower = name.to_lowercase();
    cells
        .iter()
        .find(|(_, cell)| cell.name.to_lowercase() == lower)
        .map(|(e, _)| e)
}
