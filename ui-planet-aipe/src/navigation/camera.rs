use bevy::prelude::*;

use crate::core::h3_grid;
use crate::rendering::canvas::MainCamera;
use crate::rendering::theme;
use crate::world::space::{AipeCell, Placement, Space, SpaceRadius, WorldOrigin};

use super::state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

// ── Camera target tracking ──────────────────────────────────────────────────

pub(crate) fn update_camera_target(
    nav: Res<NavState>,
    placement: Res<Placement>,
    world_origin: Res<WorldOrigin>,
    mut target: ResMut<CameraTarget>,
    spaces: Query<(&Transform, &SpaceRadius), With<Space>>,
    cells: Query<&Transform, (With<AipeCell>, Without<Space>)>,
) {
    // During placement, track the cursor.
    if placement.active() && placement.is_changed() {
        if let (Some(cursor_cell), Some(origin)) = (placement.cursor_cell, world_origin.cell) {
            let pos = h3_grid::cell_to_canvas_pos(cursor_cell, origin, world_origin.scale);
            target.center = pos;
            target.distance = theme::CAMERA_DISTANCE;
            target.tilt_deg = theme::CAMERA_TILT_DEG;
        }
        return;
    }

    if !nav.is_changed() {
        return;
    }

    // Planet view: center on origin, zoom way out.
    if nav.level == NavLevel::Planet {
        target.center = Vec2::ZERO;
        target.distance = theme::PLANET_CAMERA_DISTANCE;
        target.tilt_deg = theme::CAMERA_TILT_DEG;
        return;
    }

    // Panel view: zoom into the focused cell, lower camera for front view.
    if nav.level == NavLevel::Panel {
        if let Some(cell_e) = nav.focused_cell
            && let Ok(cell_tf) = cells.get(cell_e)
        {
            target.center = cell_tf.translation.truncate();
            target.distance = theme::PANEL_CAMERA_DISTANCE;
            target.tilt_deg = theme::PANEL_CAMERA_TILT_DEG;
            return;
        }
    }

    // Default tilt for all other levels.
    target.tilt_deg = theme::CAMERA_TILT_DEG;

    if let Some(space_e) = nav.focused_space
        && let Ok((tf, zr)) = spaces.get(space_e)
    {
        target.center = tf.translation.truncate();

        let inside = matches!(
            nav.level,
            NavLevel::Space | NavLevel::Cell | NavLevel::Panel
        );
        if inside {
            let half_tan = (theme::CAMERA_FOV * 0.5).tan();
            let d = zr.0 / (theme::SPACE_ZOOM_FRACTION * half_tan);
            target.distance = d.max(theme::MIN_ZOOM_DISTANCE);
        } else {
            target.distance = theme::CAMERA_DISTANCE;
        }
    }
}

/// Smoothly move the camera toward `CameraTarget`.
pub(crate) fn animate_camera(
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

    let tilt = target.tilt_deg.to_radians();
    let goal = Vec3::new(
        target.center.x,
        target.center.y - target.distance * tilt.sin(),
        target.distance * tilt.cos(),
    );

    let dt = time.delta_secs();
    let pos_blend = (theme::CAMERA_LERP_SPEED * dt).min(1.0);
    let pos = cam_tf.translation;
    cam_tf.translation = pos + (goal - pos) * pos_blend;

    // Rotation lerps slower than position to reduce tumbling.
    let rot_blend = (theme::CAMERA_LERP_SPEED * 0.6 * dt).min(1.0);
    let look_at = Vec3::new(target.center.x, target.center.y, 0.0);
    let goal_rot = Transform::from_translation(cam_tf.translation)
        .looking_at(look_at, Vec3::Y)
        .rotation;
    let rot = cam_tf.rotation;
    cam_tf.rotation = rot.slerp(goal_rot, rot_blend);
}
