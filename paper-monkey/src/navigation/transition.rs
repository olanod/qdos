use bevy::prelude::*;

use crate::rendering::canvas::MainCamera;
use crate::rendering::globe::PlanetGlobe;
use crate::rendering::theme;

use super::state::{CameraTarget, NavLevel, NavState, PlanetTransition, TransitionPhase};

/// Transition duration in seconds.
pub(super) const TRANSITION_DURATION: f32 = 1.1;

/// Progress at which the screen fade peaks (fully opaque) and the scene
/// swaps from globe to canvas (or vice-versa).  At 0.65 the globe has
/// had time to rotate and zoom in close before the fade begins.
pub(super) const SWAP_POINT: f32 = 0.65;

/// How wide the fade bell is: the fade is fully transparent outside
/// [SWAP_POINT - FADE_HALF, SWAP_POINT + FADE_HALF] and opaque at SWAP_POINT.
pub(super) const FADE_HALF: f32 = 0.15;

/// Drives the animated zoom-in / zoom-out between Planet and Canvas.
pub(crate) fn planet_transition(
    mut nav: ResMut<NavState>,
    mut transition: ResMut<PlanetTransition>,
    mut target: ResMut<CameraTarget>,
    mut camera_q: Query<&mut Transform, (With<MainCamera>, Without<PlanetGlobe>)>,
    mut globe_q: Query<
        &mut Transform,
        (
            With<PlanetGlobe>,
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

            // Camera: smooth zoom from planet distance -> canvas distance.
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

            // Camera: smooth zoom from canvas distance -> planet distance.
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

/// Bell-shaped fade: 0 -> 1 -> 0 centered on `SWAP_POINT`.
/// Returns the opacity of the fullscreen fade overlay.
pub(super) fn fade_bell(p: f32) -> f32 {
    let d = ((p - SWAP_POINT) / FADE_HALF).abs();
    (1.0 - d).max(0.0)
}

/// Smooth ease-in-out curve (cubic).
pub(super) fn ease_in_out(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}
