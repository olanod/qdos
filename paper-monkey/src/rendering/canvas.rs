use bevy::camera::Exposure;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::view::Hdr;

use crate::core::hex;
use crate::navigation::{NavLevel, NavState};
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct CanvasPlugin;

impl Plugin for CanvasPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            (setup_camera, setup_lighting, setup_background_plane),
        )
        .add_systems(Update, draw_hex_grid);
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// Marker for the primary 3-D camera that views the canvas.
#[derive(Component)]
pub struct MainCamera;

/// Marker for the canvas background plane.
#[derive(Component)]
pub(crate) struct CanvasBackground;

// ── Systems ─────────────────────────────────────────────────────────────────

/// Spawn a perspective camera tilted toward the canvas like sitting at a table.
///
/// The camera is positioned above and behind the board centre, angled
/// downward by `CAMERA_TILT_DEG`.  This lets you see hex-prism side faces
/// and gives the scene real board-game depth.
pub fn setup_camera(mut commands: Commands) {
    let tilt = theme::CAMERA_TILT_DEG.to_radians();
    let cam_y = -theme::CAMERA_DISTANCE * tilt.sin();
    let cam_z = theme::CAMERA_DISTANCE * tilt.cos();

    commands.spawn((
        Camera3d::default(),
        Projection::from(PerspectiveProjection {
            fov: theme::CAMERA_FOV,
            near: 0.1,
            far: 10_000.0,
            ..default()
        }),
        Transform::from_xyz(0.0, cam_y, cam_z).looking_at(Vec3::ZERO, Vec3::Y),
        MainCamera,
        // ── Post-processing ─────────────────────────────────────────────
        Hdr,
        Msaa::Off,
        // TonyMcMapface preserves colour saturation across luminance levels,
        // so saturated borders / status rings keep their hue instead of
        // washing to white.  Reinhard's per-channel curve was crushing all
        // bright colours toward (1,1,1).
        Tonemapping::TonyMcMapface,
        // Bloom — soft glow on emissive status rings and focused space borders.
        Exposure {
            ev100: theme::CAMERA_EV100,
        },
        Bloom {
            intensity: 0.06,
            low_frequency_boost: 0.5,
            low_frequency_boost_curvature: 0.4,
            high_pass_frequency: 0.8,
            ..Bloom::NATURAL
        },
        // SSAO removed — it was darkening crevices and fighting the light,
        // airy paper aesthetic.  TAA also removed (it was only needed for
        // SSAO denoising).
    ));
}

/// Add a warm directional light (desk-lamp), ambient fill, and enable shadows.
fn setup_lighting(mut commands: Commands) {
    // Main directional light — angled to cast papercraft shadows.
    commands.spawn((
        DirectionalLight {
            color: theme::LIGHT_COLOR,
            illuminance: theme::LIGHT_INTENSITY,
            shadows_enabled: true,
            ..default()
        },
        Transform::from_xyz(200.0, 300.0, 500.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // Bright ambient fill — keeps the whole scene light and papery.
    commands.insert_resource(AmbientLight {
        color: Color::srgb(0.97, 0.95, 0.93),
        brightness: theme::AMBIENT_BRIGHTNESS,
        affects_lightmapped_meshes: false,
    });
}

/// Spawn a large flat plane as the canvas background.
///
/// Replaces the old globe-cap mesh.  The plane sits just below Z = 0 so
/// spaces and cells (which start at Z ≥ 0) render on top.  The paper
/// texture tiles across the surface via scaled UV coordinates.
fn setup_background_plane(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
) {
    let half = theme::CANVAS_PLANE_HALF_EXTENT;
    let uv = theme::CANVAS_UV_SCALE;

    // A simple quad in the XY plane with tiled UVs.
    let plane_mesh = Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![
                [-half, -half, 0.0],
                [half, -half, 0.0],
                [half, half, 0.0],
                [-half, half, 0.0],
            ],
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4])
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_UV_0,
            vec![[0.0, 0.0], [uv, 0.0], [uv, uv], [0.0, uv]],
        )
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));

    let plane_handle = meshes.add(plane_mesh);

    let plane_mat = materials.add(StandardMaterial {
        base_color: theme::CANVAS_BG,
        base_color_texture: Some(paper.canvas_diffuse.clone()),
        normal_map_texture: Some(paper.paper_normal.clone()),
        perceptual_roughness: theme::MAT_CANVAS_ROUGHNESS,
        metallic: 0.0,
        reflectance: 0.1,
        ..default()
    });

    // Position at Z = −1 so it sits just below all space/cell geometry.
    commands.spawn((
        Mesh3d(plane_handle),
        MeshMaterial3d(plane_mat),
        Transform::from_xyz(0.0, 0.0, -1.0),
        CanvasBackground,
    ));
}

/// Draw a faint hexagonal grid on the canvas surface using gizmos.
///
/// The grid follows the camera so only the visible space is drawn, keeping
/// the per-frame cost constant regardless of how far the user has panned.
fn draw_hex_grid(
    nav: Res<NavState>,
    mut gizmos: Gizmos,
    camera_q: Query<(&Transform, &Projection), With<MainCamera>>,
) {
    // Don't draw the canvas grid during planet view.
    if nav.level == NavLevel::Planet {
        return;
    }

    let Ok((cam_tf, _projection)) = camera_q.single() else {
        return;
    };

    // Project the camera's forward ray onto z = 0 to find the view centre.
    let fwd = *cam_tf.forward();
    let cam_center = if fwd.z.abs() > 1e-6 {
        let hit = cam_tf.translation + fwd * (-cam_tf.translation.z / fwd.z);
        Vec2::new(hit.x, hit.y)
    } else {
        cam_tf.translation.truncate()
    };

    let size = theme::GRID_HEX_RADIUS;
    let base_srgba = theme::GRID_COLOR.to_srgba();

    let half_extent = theme::CAMERA_DISTANCE * (theme::CAMERA_FOV * 0.5).tan();
    let draw_extent = half_extent * theme::GRID_OVERDRAW;
    let fade_start = half_extent * 0.8;
    let fade_end = draw_extent * 0.85;
    let fade_range = fade_end - fade_start;

    let col_step = 1.5 * size;
    let row_step = 3.0_f32.sqrt() * size;

    let min_q = ((cam_center.x - draw_extent) / col_step).floor() as i32 - 1;
    let max_q = ((cam_center.x + draw_extent) / col_step).ceil() as i32 + 1;
    let min_r = ((cam_center.y - draw_extent) / row_step).floor() as i32 - 1;
    let max_r = ((cam_center.y + draw_extent) / row_step).ceil() as i32 + 1;

    let verts_2d = hex::hex_vertices(size * 0.98);
    let grid_z = 0.1;
    let margin = draw_extent + size * 2.0;

    for q in min_q..=max_q {
        for r in min_r..=max_r {
            let center_2d = hex::axial_to_pixel(q, r, size);
            let delta = center_2d - cam_center;

            if delta.x.abs() > margin || delta.y.abs() > margin {
                continue;
            }

            let dist = delta.length();
            if dist > fade_end {
                continue;
            }

            let alpha = if dist < fade_start {
                base_srgba.alpha
            } else {
                base_srgba.alpha * (1.0 - ((dist - fade_start) / fade_range).clamp(0.0, 1.0))
            };
            let faded = Color::srgba(base_srgba.red, base_srgba.green, base_srgba.blue, alpha);

            for i in 0..6 {
                let a2 = center_2d + verts_2d[i];
                let b2 = center_2d + verts_2d[(i + 1) % 6];
                gizmos.line(a2.extend(grid_z), b2.extend(grid_z), faded);
            }
        }
    }
}
