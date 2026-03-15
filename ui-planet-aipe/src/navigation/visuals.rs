use bevy::prelude::*;

use crate::core::hex;
use crate::rendering::theme;
use crate::world::space::{
    AipeCell, CellBaseZ, InSpace, Space, SpaceBorder, SpaceBorderOf, SpacePlacement, SpaceRadius,
};
use crate::world::wire::{WireModeState, WireViewState};

use super::state::{NavLevel, NavState, PlanetTransition};

// ── Components ──────────────────────────────────────────────────────────────

/// Fullscreen fade overlay used during planet <-> canvas transitions.
#[derive(Component)]
pub(super) struct TransitionFade;

/// Marker on the small HUD text that shows current nav level.
#[derive(Component)]
pub(super) struct LevelHint;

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
            parent.spawn((
                Text::new("HOME"),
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
    mut gizmos: Gizmos,
    time: Res<Time>,
    space_q: Query<(&Transform, &SpaceRadius, &Space), With<Space>>,
    cell_q: Query<&Transform, With<AipeCell>>,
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
                && let Ok((tf, zr, space)) = space_q.get(space_e)
            {
                let center = tf.translation.truncate();
                let z = tf.translation.z + theme::SPACE_FILL_HEIGHT + 1.0;
                let radius = zr.0 + theme::SPACE_BORDER_THICKNESS + 4.0;
                let tilt = space.rotation_deg.to_radians();
                draw_hex_ring_3d(&mut gizmos, center, z, radius, tilt, color);
                draw_hex_ring_3d(&mut gizmos, center, z, radius + 1.5, tilt, color);
            }
        }
        NavLevel::Space | NavLevel::Cell | NavLevel::Panel => {
            if let Some(space_e) = nav.focused_space
                && let Ok((tf, zr, space)) = space_q.get(space_e)
            {
                let center = tf.translation.truncate();
                let z = tf.translation.z + theme::SPACE_FILL_HEIGHT + 1.0;
                let radius = zr.0 + theme::SPACE_BORDER_THICKNESS + 4.0;
                let tilt = space.rotation_deg.to_radians();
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

pub(super) fn draw_hex_ring_3d(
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

// ── Placement cursor ────────────────────────────────────────────────────────

pub(crate) fn draw_placement_cursor(
    placement: Res<SpacePlacement>,
    mut gizmos: Gizmos,
    time: Res<Time>,
) {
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
    placement: Res<SpacePlacement>,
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
                "PLACE SPACE · \"{}\"  ↑↓←→ move · Enter place · Esc cancel",
                placement.name
            );
            return;
        }

        let base = match nav.level {
            NavLevel::Home => nav.level.label().to_string(),
            _ => {
                let idx = nav.focused_space.map(|_| "").unwrap_or("");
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
