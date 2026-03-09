use bevy::camera::Exposure;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::view::Hdr;

use h3o::CellIndex;

use crate::focus::NavLevel;
use crate::h3_grid;
use crate::land_mask;
use crate::zone::Zone;
use crate::{hex, textures::PaperTextures, theme};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct CanvasPlugin;

impl Plugin for CanvasPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            (setup_camera, setup_lighting, setup_background_plane, setup_globe),
        )
        .add_systems(
            Update,
            (
                draw_hex_grid,
                globe_visibility,
                rotate_globe,
                draw_planet_grid,
                sync_zone_highlights,
            ),
        );
    }
}

// ── Components ──────────────────────────────────────────────────────────────

/// Marker for the primary 3-D camera that views the canvas.
#[derive(Component)]
pub struct MainCamera;

/// Marker for the planet globe mesh.
#[derive(Component)]
pub struct PlanetGlobe;

/// Marker for the canvas background plane.
#[derive(Component)]
struct CanvasBackground;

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
        // Bloom — soft glow on emissive status rings and focused zone borders.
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
/// zones and cells (which start at Z ≥ 0) render on top.  The paper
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

    // Position at Z = −1 so it sits just below all zone/cell geometry.
    commands.spawn((
        Mesh3d(plane_handle),
        MeshMaterial3d(plane_mat),
        Transform::from_xyz(0.0, 0.0, -1.0),
        CanvasBackground,
    ));
}

/// Draw a faint hexagonal grid on the canvas surface using gizmos.
///
/// The grid follows the camera so only the visible region is drawn, keeping
/// the per-frame cost constant regardless of how far the user has panned.
fn draw_hex_grid(
    nav: Res<crate::focus::NavState>,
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

// ── Planet globe ───────────────────────────────────────────────────────────

/// Cached H3 res1 cell geometry for the planet view.
///
/// Computed once at startup so the per-frame render only reads pre-built
/// vertex data instead of calling into h3o.
#[derive(Resource)]
struct PlanetGrid {
    /// For each res1 cell: (cell_index, center on sphere, boundary vertices on sphere).
    cells: Vec<PlanetCellData>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Terrain {
    Ocean,
    Land,
    Polar,
}

struct PlanetCellData {
    index: CellIndex,
    center: Vec3,
    boundary: Vec<Vec3>,
    terrain: Terrain,
}

/// Marker for zone-highlight meshes that are children of the globe.
#[derive(Component)]
struct ZoneHighlightCell(CellIndex);

/// Spawn the globe mesh, compute and cache the planet grid.
fn setup_globe(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
) {
    let globe_mesh = meshes.add(Sphere::new(theme::PLANET_GLOBE_RADIUS).mesh().ico(4).unwrap());

    let globe_mat = materials.add(StandardMaterial {
        base_color: theme::CANVAS_BG,
        base_color_texture: Some(paper.canvas_diffuse.clone()),
        normal_map_texture: Some(paper.paper_normal.clone()),
        perceptual_roughness: 0.95,
        metallic: 0.0,
        reflectance: 0.1,
        ..default()
    });

    // Pre-compute all res1 cell geometry + land/ocean classification.
    let planet_cells: Vec<PlanetCellData> = h3_grid::all_planet_cells()
        .into_iter()
        .map(|cell| {
            let center = h3_grid::cell_to_globe_pos(cell, theme::PLANET_GLOBE_RADIUS);
            let boundary = h3_grid::cell_boundary_globe(cell, theme::PLANET_GLOBE_RADIUS);
            let ll = h3o::LatLng::from(cell);
            let lat = ll.lat_radians().to_degrees();
            let lng = ll.lng_radians().to_degrees();
            let terrain = if land_mask::is_polar(lat, lng) {
                Terrain::Polar
            } else if land_mask::is_land(lat, lng) {
                Terrain::Land
            } else {
                Terrain::Ocean
            };
            PlanetCellData {
                index: cell,
                center,
                boundary,
                terrain,
            }
        })
        .collect();

    // Spawn colored fill meshes for each cell as children of the globe.
    let land_mat = materials.add(StandardMaterial {
        base_color: theme::PLANET_LAND_COLOR,
        emissive: {
            let s = theme::PLANET_LAND_COLOR.to_srgba();
            LinearRgba::new(s.red * 0.5, s.green * 0.5, s.blue * 0.5, 1.0)
        },
        perceptual_roughness: 0.92,
        metallic: 0.0,
        double_sided: true,
        cull_mode: None,
        ..default()
    });

    let ocean_mat = materials.add(StandardMaterial {
        base_color: theme::PLANET_OCEAN_COLOR,
        emissive: {
            let s = theme::PLANET_OCEAN_COLOR.to_srgba();
            LinearRgba::new(s.red * 0.4, s.green * 0.4, s.blue * 0.4, 1.0)
        },
        perceptual_roughness: 0.92,
        metallic: 0.0,
        double_sided: true,
        cull_mode: None,
        ..default()
    });

    let polar_mat = materials.add(StandardMaterial {
        base_color: theme::PLANET_POLAR_COLOR,
        emissive: {
            let s = theme::PLANET_POLAR_COLOR.to_srgba();
            LinearRgba::new(s.red * 0.6, s.green * 0.6, s.blue * 0.6, 1.0)
        },
        perceptual_roughness: 0.85,
        metallic: 0.0,
        double_sided: true,
        cull_mode: None,
        ..default()
    });

    let globe_entity = commands
        .spawn((
            Mesh3d(globe_mesh),
            MeshMaterial3d(globe_mat),
            Transform::from_xyz(0.0, 0.0, 0.0),
            Visibility::Hidden,
            PlanetGlobe,
        ))
        .id();

    for cell_data in &planet_cells {
        if cell_data.boundary.len() < 3 {
            continue;
        }

        let mesh_handle = meshes.add(build_cell_fan_mesh(&cell_data.center, &cell_data.boundary));
        let mat = match cell_data.terrain {
            Terrain::Land => land_mat.clone(),
            Terrain::Ocean => ocean_mat.clone(),
            Terrain::Polar => polar_mat.clone(),
        };

        commands.entity(globe_entity).with_children(|parent| {
            parent.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(mat),
                Transform::IDENTITY,
            ));
        });
    }

    commands.insert_resource(PlanetGrid { cells: planet_cells });
}

/// Show/hide the globe and canvas background based on nav level.
///
/// The swap happens at the peak of the fade overlay so the user never sees
/// both scenes simultaneously — they're hidden behind the fade.
fn globe_visibility(
    nav: Res<crate::focus::NavState>,
    mut globe_q: Query<&mut Visibility, (With<PlanetGlobe>, Without<CanvasBackground>)>,
    mut bg_q: Query<&mut Visibility, (With<CanvasBackground>, Without<PlanetGlobe>)>,
) {
    if !nav.is_changed() {
        return;
    }

    let on_planet = nav.level == NavLevel::Planet;

    for mut vis in globe_q.iter_mut() {
        *vis = if on_planet {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    // Canvas background stays visible in all views — it provides the
    // consistent paper-textured backdrop behind both the globe and zones.
    for mut vis in bg_q.iter_mut() {
        *vis = Visibility::Visible;
    }
}

/// Slowly rotate the globe when visible.
fn rotate_globe(
    nav: Res<crate::focus::NavState>,
    transition: Res<crate::focus::PlanetTransition>,
    time: Res<Time>,
    mut globe_q: Query<&mut Transform, With<PlanetGlobe>>,
) {
    // Don't auto-rotate during a transition — the transition drives rotation.
    if nav.level != NavLevel::Planet
        || transition.phase != crate::focus::TransitionPhase::Idle
    {
        return;
    }

    let dt = time.delta_secs();
    for mut tf in globe_q.iter_mut() {
        tf.rotate(Quat::from_rotation_y(theme::PLANET_ROTATION_SPEED * dt));
    }
}

/// Draw H3 res1 cell boundaries on the globe surface using gizmos.
///
/// Uses the cached `PlanetGrid` — no h3o calls per frame.
/// Only draws front-facing cells (facing the camera) for performance.
fn draw_planet_grid(
    nav: Res<crate::focus::NavState>,
    mut gizmos: Gizmos,
    camera_q: Query<&Transform, With<MainCamera>>,
    globe_q: Query<&Transform, With<PlanetGlobe>>,
    grid: Res<PlanetGrid>,
) {
    if nav.level != NavLevel::Planet {
        return;
    }

    let Ok(cam_tf) = camera_q.single() else {
        return;
    };
    let Ok(globe_tf) = globe_q.single() else {
        return;
    };

    let rot = globe_tf.rotation;
    let cam_pos = cam_tf.translation;

    for cell_data in &grid.cells {
        let rotated_center = rot * cell_data.center;
        if !h3_grid::is_front_facing(rotated_center, cam_pos) {
            continue;
        }

        let n = cell_data.boundary.len();
        for i in 0..n {
            let a = rot * cell_data.boundary[i];
            let b = rot * cell_data.boundary[(i + 1) % n];
            gizmos.line(a, b, theme::PLANET_GRID_COLOR);
        }
    }
}

/// Spawn / despawn highlight meshes for res1 cells that contain zones.
///
/// Each highlighted cell gets a filled hex polygon mesh (triangle fan)
/// parented to the globe so it rotates with it.  Uses a warm golden
/// emissive material so it glows softly.
#[allow(clippy::too_many_arguments)]
fn sync_zone_highlights(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    zones: Query<&Zone>,
    grid: Res<PlanetGrid>,
    existing: Query<(Entity, &ZoneHighlightCell)>,
    globe_q: Query<Entity, With<PlanetGlobe>>,
    nav: Res<crate::focus::NavState>,
) {
    // Only update when nav state changes (e.g. entering planet view
    // after a zone was added).
    if !nav.is_changed() {
        return;
    }

    let Ok(globe_entity) = globe_q.single() else {
        return;
    };

    // Determine which res1 cells should be highlighted.
    let needed: Vec<CellIndex> = zones
        .iter()
        .filter_map(|z| h3_grid::planet_cell(z.h3_cell))
        .collect();

    // Remove highlights that are no longer needed.
    for (entity, highlight) in existing.iter() {
        if !needed.contains(&highlight.0) {
            commands.entity(entity).despawn();
        }
    }

    // Spawn highlights that don't exist yet.
    let already: Vec<CellIndex> = existing.iter().map(|(_, h)| h.0).collect();

    for cell_idx in &needed {
        if already.contains(cell_idx) {
            continue;
        }

        // Find the cached boundary.
        let Some(cell_data) = grid.cells.iter().find(|c| c.index == *cell_idx) else {
            continue;
        };

        let boundary = &cell_data.boundary;
        if boundary.len() < 3 {
            continue;
        }

        let mesh_handle = meshes.add(build_cell_fan_mesh_lifted(
            &cell_data.center,
            boundary,
            1.008,
        ));

        let highlight_srgba = theme::PLANET_HIGHLIGHT_COLOR.to_srgba();
        let mat = materials.add(StandardMaterial {
            base_color: Color::srgb(highlight_srgba.red, highlight_srgba.green, highlight_srgba.blue),
            emissive: LinearRgba::new(
                highlight_srgba.red * 3.0,
                highlight_srgba.green * 3.0,
                highlight_srgba.blue * 3.0,
                1.0,
            ),
            perceptual_roughness: 0.5,
            metallic: 0.0,
            double_sided: true,
            cull_mode: None,
            ..default()
        });

        // Spawn as child of globe so it inherits the rotation.
        commands.entity(globe_entity).with_children(|parent| {
            parent.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(mat),
                Transform::IDENTITY,
                ZoneHighlightCell(*cell_idx),
            ));
        });
    }
}

// ── Helpers ────────────────────────────────────────────────────────────────

/// Build a triangle-fan mesh from a center + boundary polygon on the sphere.
///
/// `lift` scales vertices outward from the origin so the mesh sits above
/// the globe surface (e.g. 1.001 for land fills, 1.004 for highlights).
fn build_cell_fan_mesh(center: &Vec3, boundary: &[Vec3]) -> Mesh {
    build_cell_fan_mesh_lifted(center, boundary, 1.002)
}

fn build_cell_fan_mesh_lifted(center: &Vec3, boundary: &[Vec3], lift: f32) -> Mesh {
    let n = boundary.len();
    let lifted_center = *center * lift;

    let mut positions = Vec::with_capacity(n + 1);
    let mut normals = Vec::with_capacity(n + 1);
    let mut indices = Vec::with_capacity(n * 3);

    positions.push(lifted_center.to_array());
    normals.push(lifted_center.normalize().to_array());

    for v in boundary {
        let lifted = *v * lift;
        positions.push(lifted.to_array());
        normals.push(lifted.normalize().to_array());
    }

    for i in 0..n as u32 {
        indices.push(0);
        indices.push(1 + i);
        indices.push(1 + (i + 1) % n as u32);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(indices))
}
