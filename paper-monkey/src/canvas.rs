use bevy::prelude::*;

use crate::hex;
use crate::theme;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct CanvasPlugin;

impl Plugin for CanvasPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_camera)
            .add_systems(Update, draw_hex_grid);
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// Marker for the primary 2-D camera that views the canvas.
#[derive(Component)]
pub struct MainCamera;

// ── Systems ─────────────────────────────────────────────────────────────────

pub fn setup_camera(mut commands: Commands) {
    commands.spawn((Camera2d, MainCamera));
}

/// Draw a faint hexagonal grid behind everything using gizmos.
///
/// The grid follows the camera so only the visible region is drawn, keeping
/// the per-frame cost constant regardless of how far the user has panned.
fn draw_hex_grid(mut gizmos: Gizmos, camera_q: Query<(&Transform, &Camera), With<MainCamera>>) {
    let Ok((cam_tf, camera)) = camera_q.single() else {
        return;
    };
    let cam_pos = cam_tf.translation.truncate();

    let size = theme::GRID_HEX_RADIUS;
    let color = theme::GRID_COLOR;

    // Visible half-extents from the camera's logical viewport.
    let viewport = camera
        .logical_viewport_size()
        .unwrap_or(Vec2::new(1280.0, 800.0));
    let half_w = viewport.x * 0.5;
    let half_h = viewport.y * 0.5;

    // Hex grid spacing (flat-top):
    //   col spacing = 3/2 * size
    //   row spacing = √3 * size
    let col_step = 1.5 * size;
    let row_step = 3.0_f32.sqrt() * size;

    // Range of columns / rows that cover the viewport, with a 1-cell margin.
    let min_q = ((cam_pos.x - half_w) / col_step).floor() as i32 - 1;
    let max_q = ((cam_pos.x + half_w) / col_step).ceil() as i32 + 1;
    let min_r = ((cam_pos.y - half_h) / row_step).floor() as i32 - 1;
    let max_r = ((cam_pos.y + half_h) / row_step).ceil() as i32 + 1;

    let verts = hex::hex_vertices(size * 0.98); // slight inset so edges don't overlap

    for q in min_q..=max_q {
        for r in min_r..=max_r {
            let center = hex::axial_to_pixel(q, r, size);

            // Skip hexes that are clearly off-screen even with margin.
            if (center.x - cam_pos.x).abs() > half_w + size * 2.0
                || (center.y - cam_pos.y).abs() > half_h + size * 2.0
            {
                continue;
            }

            for i in 0..6 {
                let a = center + verts[i];
                let b = center + verts[(i + 1) % 6];
                gizmos.line_2d(a, b, color);
            }
        }
    }
}
