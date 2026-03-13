use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use h3o::CellIndex;

use super::canvas::{CanvasBackground, MainCamera};
use crate::core::h3_grid;
use crate::core::land_mask;
use crate::navigation::{NavLevel, NavState, PlanetTransition, TransitionPhase};
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;
use crate::world::space::Space;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct GlobePlugin;

impl Plugin for GlobePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_globe).add_systems(
            Update,
            (
                globe_visibility,
                rotate_globe,
                draw_planet_grid,
                sync_space_highlights,
            ),
        );
    }
}

// ── Components & Resources ──────────────────────────────────────────────────

/// Marker for the planet globe mesh.
#[derive(Component)]
pub struct PlanetGlobe;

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

/// Marker for space-highlight meshes that are children of the globe.
#[derive(Component)]
struct SpaceHighlightCell(CellIndex);

// ── Systems ─────────────────────────────────────────────────────────────────

/// Spawn the globe mesh, compute and cache the planet grid.
fn setup_globe(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
) {
    let globe_mesh = meshes.add(
        Sphere::new(theme::PLANET_GLOBE_RADIUS)
            .mesh()
            .ico(4)
            .unwrap(),
    );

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

    commands.insert_resource(PlanetGrid {
        cells: planet_cells,
    });
}

/// Show/hide the globe and canvas background based on nav level.
///
/// The swap happens at the peak of the fade overlay so the user never sees
/// both scenes simultaneously — they're hidden behind the fade.
fn globe_visibility(
    nav: Res<NavState>,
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
    // consistent paper-textured backdrop behind both the globe and spaces.
    for mut vis in bg_q.iter_mut() {
        *vis = Visibility::Visible;
    }
}

/// Slowly rotate the globe when visible.
fn rotate_globe(
    nav: Res<NavState>,
    transition: Res<PlanetTransition>,
    time: Res<Time>,
    mut globe_q: Query<&mut Transform, With<PlanetGlobe>>,
) {
    // Don't auto-rotate during a transition — the transition drives rotation.
    if nav.level != NavLevel::Planet || transition.phase != TransitionPhase::Idle {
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
    nav: Res<NavState>,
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

/// Spawn / despawn highlight meshes for res1 cells that contain spaces.
///
/// Each highlighted cell gets a filled hex polygon mesh (triangle fan)
/// parented to the globe so it rotates with it.  Uses a warm golden
/// emissive material so it glows softly.
#[allow(clippy::too_many_arguments)]
fn sync_space_highlights(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    spaces: Query<&Space>,
    grid: Res<PlanetGrid>,
    existing: Query<(Entity, &SpaceHighlightCell)>,
    globe_q: Query<Entity, With<PlanetGlobe>>,
    nav: Res<NavState>,
) {
    // Only update when nav state changes (e.g. entering planet view
    // after a space was added).
    if !nav.is_changed() {
        return;
    }

    let Ok(globe_entity) = globe_q.single() else {
        return;
    };

    // Determine which res1 cells should be highlighted.
    let needed: Vec<CellIndex> = spaces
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
            base_color: Color::srgb(
                highlight_srgba.red,
                highlight_srgba.green,
                highlight_srgba.blue,
            ),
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
                SpaceHighlightCell(*cell_idx),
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
