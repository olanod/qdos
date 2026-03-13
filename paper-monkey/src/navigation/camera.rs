use bevy::prelude::*;

use crate::core::hex;
use crate::rendering::canvas::MainCamera;
use crate::rendering::theme;
use crate::world::space::{Space, SpacePlacement, SpaceRadius};

use super::state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

// ── Camera target tracking ──────────────────────────────────────────────────

pub(crate) fn update_camera_target(
    nav: Res<NavState>,
    placement: Res<SpacePlacement>,
    mut target: ResMut<CameraTarget>,
    spaces: Query<(&Transform, &SpaceRadius), With<Space>>,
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
