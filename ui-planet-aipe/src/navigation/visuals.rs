use bevy::prelude::*;

use crate::core::h3_grid;
use crate::rendering::theme;
use crate::world::space::{
    AipeCell, CellBaseZ, InSpace, Placement, PlacementKind, Space, SpaceBorder, SpaceBorderOf,
    SpaceRadius, WorldOrigin,
};

use super::state::{NavLevel, NavState, PlanetTransition};

// ── Components ──────────────────────────────────────────────────────────────

/// Fullscreen fade overlay used during planet <-> canvas transitions.
#[derive(Component)]
pub(super) struct TransitionFade;

/// Marker on the breadcrumb text.
#[derive(Component)]
pub(super) struct LevelHint;

/// Marker on the globe icon entity.
#[derive(Component)]
pub(super) struct LevelHintIcon;

/// Phosphor: globe (U+E288).
const ICON_GLOBE: &str = "\u{E288}";

// ── Startup ─────────────────────────────────────────────────────────────────

pub(crate) fn spawn_level_hint(mut commands: Commands) {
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
            // Globe icon — font handle is set later once AppFonts is ready.
            parent.spawn((
                Text::new(ICON_GLOBE),
                TextFont {
                    font_size: 14.0,
                    ..default()
                },
                TextColor(theme::TEXT_SECONDARY),
                LevelHintIcon,
            ));
            // Breadcrumb text.
            parent.spawn((
                Text::new(""),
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
pub(crate) fn spawn_transition_fade(mut commands: Commands) {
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
pub(crate) fn update_transition_fade(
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

// ── Focus ring drawing ──────────────────────────────────────────────────────

pub(crate) fn draw_focus_ring(
    nav: Res<NavState>,
    world_origin: Res<WorldOrigin>,
    mut gizmos: Gizmos,
    time: Res<Time>,
    space_q: Query<(&Transform, &SpaceRadius, &Space), With<Space>>,
    cell_q: Query<(&Transform, &AipeCell)>,
) {
    let t = time.elapsed_secs();
    let pulse = 0.85 + 0.15 * (t * 3.5).sin();
    let color = theme::with_alpha(theme::FOCUS_RING, pulse);

    match nav.level {
        NavLevel::Planet => {
            // No focus ring on the planet view.
        }
        NavLevel::Home => {
            if let Some(space_e) = nav.focused_space
                && let Ok((tf, _zr, space)) = space_q.get(space_e)
                && let Some(origin) = world_origin.cell
            {
                let z = tf.translation.z + theme::SPACE_FILL_HEIGHT + 1.0;
                draw_h3_cell_ring(
                    &mut gizmos,
                    space.h3_cell,
                    origin,
                    world_origin.scale,
                    z,
                    color,
                    4.0,
                );
                draw_h3_cell_ring(
                    &mut gizmos,
                    space.h3_cell,
                    origin,
                    world_origin.scale,
                    z,
                    color,
                    5.5,
                );
            }
        }
        NavLevel::Space | NavLevel::Cell | NavLevel::Panel => {
            if let Some(space_e) = nav.focused_space
                && let Ok((tf, _zr, space)) = space_q.get(space_e)
                && let Some(origin) = world_origin.cell
            {
                let z = tf.translation.z + theme::SPACE_FILL_HEIGHT + 1.0;
                let dim = theme::with_alpha(theme::FOCUS_RING, 0.3);
                draw_h3_cell_ring(
                    &mut gizmos,
                    space.h3_cell,
                    origin,
                    world_origin.scale,
                    z,
                    dim,
                    4.0,
                );

                // Draw the res14 sub-grid inside the focused space.
                let sub_grid_color = theme::with_alpha(theme::GRID_COLOR, 0.35);
                let children = h3_grid::children(space.h3_cell, h3_grid::AGENT_RESOLUTION);
                let grid_z = tf.translation.z + theme::SPACE_FILL_HEIGHT + 0.5;
                for child in &children {
                    let verts = h3_grid::cell_boundary_canvas(*child, origin, world_origin.scale);
                    let n = verts.len();
                    for i in 0..n {
                        let a = verts[i];
                        let b = verts[(i + 1) % n];
                        gizmos.line(a.extend(grid_z), b.extend(grid_z), sub_grid_color);
                    }
                }
            }
            if let Some(cell_e) = nav.focused_cell
                && let Ok((tf, aipe_cell)) = cell_q.get(cell_e)
                && let Some(h3_cell) = aipe_cell.h3_cell
                && let Some(origin) = world_origin.cell
            {
                let z = tf.translation.z + theme::CELL_FILL_HEIGHT + 1.0;
                draw_h3_cell_ring(
                    &mut gizmos,
                    h3_cell,
                    origin,
                    world_origin.scale,
                    z,
                    color,
                    4.0,
                );
                draw_h3_cell_ring(
                    &mut gizmos,
                    h3_cell,
                    origin,
                    world_origin.scale,
                    z,
                    color,
                    5.5,
                );
            }
        }
    }
}

/// Draw an H3 cell boundary outline as a gizmo ring, expanded outward by `expand`.
fn draw_h3_cell_ring(
    gizmos: &mut Gizmos,
    cell: h3o::CellIndex,
    origin: h3o::CellIndex,
    scale: f32,
    z: f32,
    color: Color,
    expand: f32,
) {
    let verts = h3_grid::cell_boundary_canvas(cell, origin, scale);
    let center = verts.iter().copied().sum::<Vec2>() / verts.len() as f32;
    let n = verts.len();
    for i in 0..n {
        let a = verts[i] + (verts[i] - center).normalize_or_zero() * expand;
        let b = verts[(i + 1) % n] + (verts[(i + 1) % n] - center).normalize_or_zero() * expand;
        gizmos.line(Vec3::new(a.x, a.y, z), Vec3::new(b.x, b.y, z), color);
    }
}

// ── Placement cursor ────────────────────────────────────────────────────────

pub(crate) fn draw_placement_cursor(
    placement: Res<Placement>,
    world_origin: Res<WorldOrigin>,
    mut gizmos: Gizmos,
    time: Res<Time>,
) {
    let Some(ref kind) = placement.kind else {
        return;
    };
    let Some(cursor_cell) = placement.cursor_cell else {
        return;
    };
    let Some(origin) = world_origin.cell else {
        return;
    };

    let t = time.elapsed_secs();
    let pulse = 0.45 + 0.55 * (t * 3.0).sin().abs();
    let color = theme::with_alpha(theme::FOCUS_RING, pulse);

    let z = match kind {
        PlacementKind::Space => 0.5,
        PlacementKind::Aipe { .. } => {
            theme::SPACE_BORDER_HEIGHT + theme::SPACE_FILL_HEIGHT + theme::CELL_ELEVATION + 1.0
        }
    };

    for offset in [-2.0_f32, 0.0, 2.0] {
        draw_h3_cell_ring(
            &mut gizmos,
            cursor_cell,
            origin,
            world_origin.scale,
            z,
            color,
            offset,
        );
    }
}

// ── Cell focus elevation ────────────────────────────────────────────────────

pub(crate) fn cell_focus_elevation(
    nav: Res<NavState>,
    time: Res<Time>,
    mut cells: Query<(Entity, &mut Transform, &CellBaseZ), With<AipeCell>>,
) {
    let blend = (6.0 * time.delta_secs()).min(1.0);
    let should_elevate = matches!(
        nav.level,
        NavLevel::Space | NavLevel::Cell | NavLevel::Panel
    );

    for (entity, mut tf, base) in cells.iter_mut() {
        let target_z = if should_elevate && Some(entity) == nav.focused_cell {
            base.0 + theme::CELL_FOCUS_ELEVATION
        } else {
            base.0
        };
        tf.translation.z += (target_z - tf.translation.z) * blend;
    }
}

// ── Space focus glow ─────────────────────────────────────────────────────────

pub(crate) fn space_focus_glow(
    nav: Res<NavState>,
    borders: Query<(&SpaceBorderOf, &MeshMaterial3d<StandardMaterial>), With<SpaceBorder>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    time: Res<Time>,
) {
    let pulse = 0.70 + 0.30 * (time.elapsed_secs() * 2.5).sin();

    for (border_of, mat_handle) in &borders {
        let is_focused = Some(border_of.0) == nav.focused_space;

        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            if is_focused {
                let amber = theme::FOCUS_RING.to_srgba();
                let strength = theme::SPACE_GLOW_STRENGTH * pulse;
                mat.emissive = LinearRgba::new(
                    amber.red * strength,
                    amber.green * strength,
                    amber.blue * strength,
                    1.0,
                );
            } else {
                let bc = mat.base_color.to_srgba();
                let s = theme::SPACE_BORDER_EMISSIVE;
                mat.emissive = LinearRgba::new(bc.red * s, bc.green * s, bc.blue * s, 1.0);
            }
        }
    }
}

// ── Dim inactive spaces ──────────────────────────────────────────────────────

pub(crate) fn dim_inactive_spaces(
    nav: Res<NavState>,
    space_fills: Query<(Entity, &MeshMaterial3d<StandardMaterial>), With<Space>>,
    borders: Query<(&SpaceBorderOf, &MeshMaterial3d<StandardMaterial>), With<SpaceBorder>>,
    mut cells: Query<(Entity, &InSpace, &mut Visibility), With<AipeCell>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !nav.is_changed() {
        return;
    }

    let on_planet = nav.level == NavLevel::Planet;
    let inside = matches!(
        nav.level,
        NavLevel::Space | NavLevel::Cell | NavLevel::Panel
    );

    let set_alpha = |mat: &mut StandardMaterial, active: bool| {
        let c = mat.base_color.to_srgba();
        if on_planet {
            mat.base_color = Color::srgba(c.red, c.green, c.blue, 0.0);
            mat.alpha_mode = AlphaMode::Blend;
        } else if inside && !active {
            mat.base_color = Color::srgba(c.red, c.green, c.blue, theme::SPACE_DIM_ALPHA);
            mat.alpha_mode = AlphaMode::Blend;
        } else {
            mat.base_color = Color::srgba(c.red, c.green, c.blue, 1.0);
            mat.alpha_mode = AlphaMode::Opaque;
        }
    };

    for (entity, mat_handle) in space_fills.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, Some(entity) == nav.focused_space);
        }
    }

    for (border_of, mat_handle) in borders.iter() {
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            set_alpha(mat, Some(border_of.0) == nav.focused_space);
        }
    }

    for (_entity, in_space, mut vis) in cells.iter_mut() {
        if on_planet {
            *vis = Visibility::Hidden;
        } else {
            let active = Some(in_space.0) == nav.focused_space;
            *vis = if inside && !active {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
        }
    }
}

// ── Level hint HUD ──────────────────────────────────────────────────────────

pub(crate) fn update_level_hint(
    nav: Res<NavState>,
    placement: Res<Placement>,
    mut query: Query<&mut Text, With<LevelHint>>,
    spaces: Query<&Space>,
    cells: Query<&AipeCell>,
) {
    if !nav.is_changed() && !placement.is_changed() {
        return;
    }

    for mut text in &mut query {
        if let Some(ref kind) = placement.kind {
            let label = match kind {
                PlacementKind::Space => "SPACE",
                PlacementKind::Aipe { .. } => "AIPE",
            };
            **text = format!(
                "PLACE {label} · \"{}\"  ↑↓←→ move · Enter place · Esc cancel",
                placement.name,
            );
            return;
        }

        let space_name = nav
            .focused_space
            .and_then(|e| spaces.get(e).ok())
            .map(|s| s.name.as_str());

        let cell_name = nav
            .focused_cell
            .and_then(|e| cells.get(e).ok())
            .map(|c| c.name.as_str());

        let mut parts = Vec::new();
        if let Some(name) = space_name {
            parts.push(name.to_string());
        }
        if let Some(cell) = cell_name {
            parts.push(cell.to_string());
        }
        **text = if parts.is_empty() {
            String::new()
        } else {
            format!("  {}", parts.join("  \u{203A}  "))
        };
    }
}

// ── Deferred font patching ──────────────────────────────────────────────────

/// Once AppFonts is available, patch the icon entity's font handle.
/// Runs every frame but exits early once the font is set.
pub(crate) fn patch_level_hint_fonts(
    fonts: Option<Res<crate::rendering::fonts::AppFonts>>,
    mut icon_q: Query<&mut TextFont, With<LevelHintIcon>>,
    mut hint_q: Query<&mut TextFont, (With<LevelHint>, Without<LevelHintIcon>)>,
    mut done: Local<bool>,
) {
    if *done {
        return;
    }
    let Some(fonts) = fonts else { return };
    for mut tf in &mut icon_q {
        tf.font = fonts.icons.clone();
    }
    for mut tf in &mut hint_q {
        tf.font = fonts.mono.clone();
    }
    *done = true;
}
