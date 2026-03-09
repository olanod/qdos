use bevy::prelude::*;

use h3o::CellIndex;

use crate::core::hex;
use crate::core::h3_grid;
use crate::rendering::hex_mesh;
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct SpacePlugin;

impl Plugin for SpacePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(SpacePlacement::default())
            .insert_resource(WorldOrigin::default())
            .add_systems(Startup, spawn_demo_spaces.after(crate::rendering::canvas::setup_camera))
            .add_systems(Update, (animate_active_cells, animate_pop));
    }
}

// ── World origin ───────────────────────────────────────────────────────────

/// The H3 cell used as the canvas coordinate origin.
///
/// All space positions are computed relative to this cell using
/// equirectangular projection.  This is set once during demo space
/// spawning and updated if the user navigates to a different space.
#[derive(Resource)]
pub struct WorldOrigin {
    pub cell: Option<CellIndex>,
    /// Scale factor: world units per radian of longitude.
    pub scale: f32,
}

impl Default for WorldOrigin {
    fn default() -> Self {
        Self {
            cell: None,
            // At res12, cells are ~9m across.  We want them rendered at
            // roughly GRID_HEX_RADIUS apart on screen.  The angular
            // spacing between adjacent res12 cells at the equator is
            // ~1.4e-6 rad (9m / 6.371e6m).
            // scale = GRID_HEX_RADIUS / angular_spacing ≈ 200 / 1.4e-6
            // ≈ 1.4e8.
            scale: 1.4e8,
        }
    }
}

// ── Space placement ──────────────────────────────────────────────────────────

/// State for the interactive "new space" grid-cell picker.
///
/// Activated by the command bar's `CreateSpace` action.  While active the user
/// navigates canvas grid cells with mnei / arrow keys.  Enter confirms, Escape
/// cancels.
#[derive(Resource, Default)]
pub struct SpacePlacement {
    pub active: bool,
    /// Set to `true` by the focus input system when the user presses Enter.
    pub confirmed: bool,
    pub name: String,
    /// Axial grid coordinate of the placement cursor (legacy, used for rendering).
    pub cursor_q: i32,
    pub cursor_r: i32,
    /// The H3 cell the placement cursor is on (if available).
    pub cursor_cell: Option<CellIndex>,
}

// ── Pop animation ───────────────────────────────────────────────────────────

/// Attached to newly-spawned space / cell entities.  The `animate_pop` system
/// scales the entity from near-zero to full size over `duration` seconds
/// using an ease-out-back curve for a satisfying "pop" feel.
#[derive(Component)]
pub struct PopAnimation {
    pub timer: f32,
    pub duration: f32,
}

impl PopAnimation {
    pub fn new() -> Self {
        Self {
            timer: 0.0,
            duration: 0.25,
        }
    }
}

/// Ease-out-back: overshoots to ~1.07 then settles at 1.0.
fn ease_out_back(t: f32) -> f32 {
    let c1: f32 = 1.70158;
    let c3 = c1 + 1.0;
    let t1 = t - 1.0;
    1.0 + c3 * t1 * t1 * t1 + c1 * t1 * t1
}

fn animate_pop(
    mut commands: Commands,
    time: Res<Time>,
    mut query: Query<(Entity, &mut Transform, &mut PopAnimation)>,
) {
    let dt = time.delta_secs();
    for (entity, mut tf, mut pop) in query.iter_mut() {
        pop.timer += dt;
        let t = (pop.timer / pop.duration).clamp(0.0, 1.0);
        let s = ease_out_back(t);
        tf.scale = Vec3::splat(s);
        if t >= 1.0 {
            tf.scale = Vec3::ONE;
            commands.entity(entity).remove::<PopAnimation>();
        }
    }
}

/// Return the set of grid cells currently occupied by spaces.
pub fn occupied_grid_cells(spaces: &Query<&Transform, With<Space>>) -> Vec<(i32, i32)> {
    spaces
        .iter()
        .map(|tf| {
            let pos = tf.translation.truncate();
            let (qf, rf) = hex::pixel_to_axial(pos, theme::GRID_HEX_RADIUS);
            hex::axial_round(qf, rf)
        })
        .collect()
}

/// Return the H3 cells currently occupied by spaces.
pub fn occupied_h3_cells(spaces: &Query<&Space>) -> Vec<CellIndex> {
    spaces.iter().map(|z| z.h3_cell).collect()
}

// ── Shared space-building config ─────────────────────────────────────────────

/// All the data needed to spawn a space.  Replaces the 8–10 positional
/// arguments that `spawn_placed_space` / `spawn_space` / `spawn_empty_space`
/// used to take individually.
pub struct SpaceConfig<'a> {
    pub name: &'a str,
    pub tint_index: usize,
    pub rotation_deg: f32,
    pub grid_q: i32,
    pub grid_r: i32,
    pub h3_cell: CellIndex,
    pub index: usize,
    pub cells: &'a [CellConfig<'a>],
    pub with_pop: bool,
}

/// Per-cell config (matches the old `DemoCell`).
pub struct CellConfig<'a> {
    pub name: &'a str,
    pub glyph: &'a str,
    pub status: AipeStatus,
    pub queue_depth: u32,
}

/// Core space builder — shared by demo spaces, placement flow, and any future
/// spawn paths.  Returns the space root entity.
fn build_space_core(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    paper: &PaperTextures,
    cfg: &SpaceConfig,
) -> Entity {
    let n_cells = cfg.cells.len().max(1);
    let space_radius = hex::space_radius_for_cells(
        n_cells,
        theme::HEX_CELL_RADIUS,
        theme::HEX_CELL_GAP,
        theme::SPACE_PADDING,
    );

    let tint = theme::space_tint(cfg.tint_index);
    let border_color = theme::space_border_color(cfg.tint_index);
    let pos = hex::axial_to_pixel(cfg.grid_q, cfg.grid_r, theme::GRID_HEX_RADIUS);
    let gz = hex_mesh::globe_z(pos.x, pos.y, theme::GLOBE_RADIUS);
    let tilt_rad = cfg.rotation_deg.to_radians();

    let initial_scale = if cfg.with_pop {
        Vec3::splat(0.01)
    } else {
        Vec3::ONE
    };

    // ── Space fill ───────────────────────────────────────────────────────
    let fill_mesh = meshes.add(hex_mesh::hex_prism(space_radius, theme::SPACE_FILL_HEIGHT));
    let fill_mat = materials.add(StandardMaterial {
        base_color: tint,
        base_color_texture: Some(paper.paper_diffuse.clone()),
        normal_map_texture: Some(paper.paper_normal.clone()),
        perceptual_roughness: theme::MAT_SPACE_ROUGHNESS,
        metallic: 0.0,
        reflectance: 0.2,
        ..default()
    });

    let mut space_cmd = commands.spawn((
        Mesh3d(fill_mesh),
        MeshMaterial3d(fill_mat),
        space_transform(pos, gz, theme::SPACE_BORDER_HEIGHT * 0.5, tilt_rad)
            .with_scale(initial_scale),
        Space {
            name: cfg.name.to_string(),
            rotation_deg: cfg.rotation_deg,
            h3_cell: cfg.h3_cell,
        },
        SpaceIndex(cfg.index),
        SpaceRadius(space_radius),
    ));
    if cfg.with_pop {
        space_cmd.insert(PopAnimation::new());
    }
    let space_entity = space_cmd.id();

    // ── Space border ─────────────────────────────────────────────────────
    let border_mesh = meshes.add(hex_mesh::hex_prism(
        space_radius + theme::SPACE_BORDER_THICKNESS,
        theme::SPACE_BORDER_HEIGHT,
    ));
    let border_mat = materials.add(StandardMaterial {
        base_color: border_color,
        base_color_texture: Some(paper.paper_diffuse.clone()),
        normal_map_texture: Some(paper.paper_normal.clone()),
        // Self-luminous border — the emissive multiplier is high enough
        // that the saturated colour reads clearly regardless of how
        // bright the ambient / directional light is.
        emissive: {
            let bc = border_color.to_srgba();
            let s = theme::SPACE_BORDER_EMISSIVE;
            LinearRgba::new(bc.red * s, bc.green * s, bc.blue * s, 1.0)
        },
        perceptual_roughness: theme::MAT_SPACE_ROUGHNESS * 0.85,
        metallic: 0.0,
        reflectance: 0.25,
        ..default()
    });
    let mut border_cmd = commands.spawn((
        Mesh3d(border_mesh),
        MeshMaterial3d(border_mat),
        space_transform(pos, gz, 0.0, tilt_rad).with_scale(initial_scale),
        SpaceBorder,
        SpaceBorderOf(space_entity),
    ));
    if cfg.with_pop {
        border_cmd.insert(PopAnimation::new());
    }

    // ── Space name label ─────────────────────────────────────────────────
    let label_offset_y = space_radius * 0.62;
    let label_z = gz + theme::SPACE_BORDER_HEIGHT + theme::SPACE_FILL_HEIGHT + 1.0;
    let mut label_cmd = commands.spawn((
        Text2d::new(cfg.name.to_uppercase()),
        TextFont {
            font_size: 15.0,
            ..default()
        },
        TextColor(theme::darken(border_color, 0.25)),
        Transform::from_xyz(pos.x, pos.y + label_offset_y, label_z).with_scale(initial_scale),
    ));
    if cfg.with_pop {
        label_cmd.insert(PopAnimation::new());
    }

    // ── Aipe cells ──────────────────────────────────────────────────────
    let cell_positions = hex::hex_spiral(0, 0, hex::rings_needed(n_cells));
    let agent_h3_cells = h3_grid::children(cfg.h3_cell, h3_grid::AGENT_RESOLUTION);

    for (i, cell_cfg) in cfg.cells.iter().enumerate() {
        let (cq, cr) = cell_positions[i];
        let cell_offset =
            hex::axial_to_pixel(cq, cr, theme::HEX_CELL_RADIUS * 2.0 + theme::HEX_CELL_GAP);
        let cell_world = pos + cell_offset;
        let agent_h3 = agent_h3_cells.get(i).copied();

        spawn_aipe_cell(
            commands,
            meshes,
            materials,
            paper,
            cell_cfg,
            cell_world,
            tint,
            space_entity,
            cfg.with_pop,
            agent_h3,
        );
    }

    space_entity
}

// ── Public spawn helpers ────────────────────────────────────────────────────

/// Spawn a fully-textured space with one default aipe cell.
///
/// Used by the placement flow.  Every entity gets a `PopAnimation` so the
/// space "pops" onto the board.
#[allow(clippy::too_many_arguments)]
pub fn spawn_placed_space(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    paper: &PaperTextures,
    name: &str,
    grid_q: i32,
    grid_r: i32,
    h3_cell: CellIndex,
    tint_index: usize,
    rotation_deg: f32,
    index: usize,
) -> Entity {
    let default_cell = CellConfig {
        name: "Agent",
        glyph: "AG",
        status: AipeStatus::Idle,
        queue_depth: 0,
    };

    build_space_core(
        commands,
        meshes,
        materials,
        paper,
        &SpaceConfig {
            name,
            tint_index,
            rotation_deg,
            grid_q,
            grid_r,
            h3_cell,
            index,
            cells: &[default_cell],
            with_pop: true,
        },
    )
}

// ── Components ──────────────────────────────────────────────────────────────

/// A space — a spatial cluster of aipe cells on the canvas.
#[derive(Component)]
pub struct Space {
    pub name: String,
    pub rotation_deg: f32,
    /// The H3 res12 cell this space occupies.
    pub h3_cell: CellIndex,
}

/// Tab-order index assigned at creation time, used for `Tab` / `1`–`9` navigation.
#[derive(Component)]
pub struct SpaceIndex(pub usize);

/// Cached space circumradius so the focus ring can size itself without
/// recomputing from cell count every frame.
#[derive(Component)]
pub struct SpaceRadius(pub f32);

/// Marker for a space's shadow hex — kept for API compatibility but no longer
/// spawned (real 3D shadows replace the manual shadow meshes).
#[derive(Component)]
pub struct SpaceShadow;

/// Marker for a space's border hex.
#[derive(Component)]
pub struct SpaceBorder;

/// Links a space border entity back to its owning space, so the focus system
/// can make the correct border glow when a space is focused.
#[derive(Component)]
pub struct SpaceBorderOf(pub Entity);

/// Links an aipe cell (or any sub-entity) back to its owning space entity.
#[derive(Component)]
pub struct InSpace(pub Entity);

/// The state an aipe can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AipeStatus {
    Idle,
    Active,
    Waiting,
    Error,
}

impl AipeStatus {
    /// The ring color for this status.
    pub fn ring_color(self) -> Color {
        match self {
            AipeStatus::Idle => theme::AIPE_IDLE,
            AipeStatus::Active => theme::AIPE_ACTIVE,
            AipeStatus::Waiting => theme::AIPE_WAITING,
            AipeStatus::Error => theme::AIPE_ERROR,
        }
    }
}

/// An individual aipe cell that lives inside a space.
#[derive(Component)]
pub struct AipeCell {
    pub name: String,
    pub glyph: String,
    pub status: AipeStatus,
    pub queue_depth: u32,
    /// The H3 res14 cell this agent occupies within the parent space.
    pub h3_cell: Option<CellIndex>,
}

/// Marker for the status ring mesh so we can animate it.
#[derive(Component)]
pub struct AipeCellRing {
    pub status: AipeStatus,
}

/// Marker for the magnet token mesh sitting on top of a cell.
#[derive(Component)]
pub struct AipeMagnet;

/// Stores the resting Z position of an aipe cell so the focus system can
/// smoothly raise / lower it without recalculating from scratch each frame.
#[derive(Component)]
pub struct CellBaseZ(pub f32);

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Build a `Transform` for a space-level entity on the globe surface.
fn space_transform(pos: Vec2, gz: f32, z_offset: f32, tilt_rad: f32) -> Transform {
    let face_camera = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let tilt = Quat::from_rotation_z(tilt_rad);
    Transform::from_xyz(pos.x, pos.y, gz + z_offset).with_rotation(tilt * face_camera)
}

// ── Demo data ───────────────────────────────────────────────────────────────

type DemoSpaceEntry<'a> = (&'a str, usize, i32, i32, f32, &'a [CellConfig<'a>]);

const DEMO_SPACES: &[DemoSpaceEntry] = &[
    (
        "Research",
        2, // Dusty blue
        1,
        0,
        0.0,
        &[
            CellConfig {
                name: "Scraper",
                glyph: "SR",
                status: AipeStatus::Active,
                queue_depth: 3,
            },
            CellConfig {
                name: "Summarizer",
                glyph: "SM",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
            CellConfig {
                name: "Analyst",
                glyph: "AN",
                status: AipeStatus::Waiting,
                queue_depth: 1,
            },
        ],
    ),
    (
        "Writing",
        0, // Cream
        -1,
        1,
        0.0,
        &[
            CellConfig {
                name: "Writer",
                glyph: "WR",
                status: AipeStatus::Active,
                queue_depth: 2,
            },
            CellConfig {
                name: "Editor",
                glyph: "ED",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
        ],
    ),
    (
        "Output",
        4, // Peach
        1,
        -1,
        0.0,
        &[CellConfig {
            name: "Publisher",
            glyph: "PB",
            status: AipeStatus::Error,
            queue_depth: 0,
        }],
    ),
    (
        "Orchestration",
        5, // Lavender
        0,
        0,
        0.0,
        &[
            CellConfig {
                name: "Conductor",
                glyph: "OR",
                status: AipeStatus::Active,
                queue_depth: 5,
            },
            CellConfig {
                name: "Router",
                glyph: "RT",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
            CellConfig {
                name: "Monitor",
                glyph: "MO",
                status: AipeStatus::Waiting,
                queue_depth: 0,
            },
            CellConfig {
                name: "Retry",
                glyph: "RY",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
        ],
    ),
];

// ── Spawn systems ───────────────────────────────────────────────────────────

pub fn spawn_demo_spaces(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    paper: Res<PaperTextures>,
    mut world_origin: ResMut<WorldOrigin>,
) {
    // Pick random H3 res12 cells on land for demo spaces.
    let h3_cells = h3_grid::random_land_cells(
        h3_grid::SPACE_RESOLUTION,
        DEMO_SPACES.len(),
        42,
    );

    // Use the first space's cell as the world origin.
    if let Some(&origin) = h3_cells.first() {
        world_origin.cell = Some(origin);
    }

    for (idx, &(name, tint_index, _legacy_q, _legacy_r, rotation_deg, cells)) in
        DEMO_SPACES.iter().enumerate()
    {
        let h3_cell = h3_cells[idx];

        // Compute canvas position relative to the world origin.
        let pos = if let Some(origin) = world_origin.cell {
            h3_grid::cell_to_canvas_pos(h3_cell, origin, world_origin.scale)
        } else {
            Vec2::ZERO
        };

        // Convert canvas position back to axial grid coords for legacy rendering.
        let (qf, rf) = hex::pixel_to_axial(pos, theme::GRID_HEX_RADIUS);
        let (grid_q, grid_r) = hex::axial_round(qf, rf);

        build_space_core(
            &mut commands,
            &mut meshes,
            &mut materials,
            &paper,
            &SpaceConfig {
                name,
                tint_index,
                rotation_deg,
                grid_q,
                grid_r,
                h3_cell,
                index: idx,
                cells,
                with_pop: false,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_aipe_cell(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    paper: &PaperTextures,
    cfg: &CellConfig,
    position: Vec2,
    space_tint: Color,
    space_entity: Entity,
    with_pop: bool,
    h3_cell: Option<CellIndex>,
) {
    let r = theme::HEX_CELL_RADIUS;
    let ring_r = r + theme::CELL_RING_THICKNESS;
    let ring_color = cfg.status.ring_color();
    let gz = hex_mesh::globe_z(position.x, position.y, theme::GLOBE_RADIUS);

    // World-space Z for the cell root.
    let cell_base_z =
        gz + theme::SPACE_BORDER_HEIGHT + theme::SPACE_FILL_HEIGHT + theme::CELL_ELEVATION;

    let face_camera = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);

    // ── Prepare meshes & materials ──────────────────────────────────────

    // Status ring
    let ring_mesh = meshes.add(hex_mesh::hex_ring_prism(
        r + 0.5,
        ring_r,
        theme::CELL_RING_HEIGHT,
    ));
    let ring_emissive_strength = if cfg.status == AipeStatus::Active {
        theme::RING_EMISSIVE_ACTIVE
    } else {
        theme::RING_EMISSIVE_IDLE
    };
    let ring_srgba = ring_color.to_srgba();
    let ring_mat = materials.add(StandardMaterial {
        base_color: ring_color,
        emissive: LinearRgba::new(
            ring_srgba.red * ring_emissive_strength,
            ring_srgba.green * ring_emissive_strength,
            ring_srgba.blue * ring_emissive_strength,
            1.0,
        ),
        perceptual_roughness: theme::MAT_RING_ROUGHNESS,
        metallic: 0.05,
        reflectance: 0.4,
        ..default()
    });

    // Cell fill — warm cardboard with a hint of the space tint.
    let cardboard = theme::CELL_CARDBOARD.to_srgba();
    let zt = space_tint.to_srgba();
    let mix = theme::CELL_TINT_MIX;
    let fill_color = Color::srgb(
        cardboard.red * (1.0 - mix) + zt.red * mix,
        cardboard.green * (1.0 - mix) + zt.green * mix,
        cardboard.blue * (1.0 - mix) + zt.blue * mix,
    );
    let fill_mesh = meshes.add(hex_mesh::hex_prism(r, theme::CELL_FILL_HEIGHT));
    let fill_mat = materials.add(StandardMaterial {
        base_color: fill_color,
        base_color_texture: Some(paper.paper_diffuse.clone()),
        normal_map_texture: Some(paper.paper_normal.clone()),
        perceptual_roughness: theme::MAT_CELL_ROUGHNESS,
        metallic: 0.0,
        reflectance: 0.25,
        ..default()
    });

    // Magnet
    let magnet_mesh = meshes.add(hex_mesh::magnet_cylinder(
        theme::MAGNET_RADIUS,
        theme::MAGNET_HEIGHT,
        theme::MAGNET_SEGMENTS,
        theme::MAGNET_BEVEL,
    ));
    let magnet_color = theme::darken(ring_color, 0.1);
    let magnet_srgba = magnet_color.to_srgba();
    let magnet_emissive_strength = if cfg.status == AipeStatus::Active {
        theme::MAGNET_EMISSIVE_ACTIVE
    } else {
        theme::MAGNET_EMISSIVE_IDLE
    };
    let magnet_mat = materials.add(StandardMaterial {
        base_color: magnet_color,
        emissive: LinearRgba::new(
            magnet_srgba.red * magnet_emissive_strength,
            magnet_srgba.green * magnet_emissive_strength,
            magnet_srgba.blue * magnet_emissive_strength,
            1.0,
        ),
        perceptual_roughness: theme::MAT_MAGNET_ROUGHNESS,
        metallic: 0.1,
        reflectance: 0.5,
        ..default()
    });

    // ── Local Z offsets ─────────────────────────────────────────────────
    let ring_local_z = 0.0;
    let fill_local_z = theme::CELL_RING_HEIGHT * 0.25;
    let magnet_local_z = theme::CELL_RING_HEIGHT + theme::CELL_FILL_HEIGHT + 0.5;
    let glyph_local_z = magnet_local_z + theme::MAGNET_HEIGHT + 2.0;

    let root_transform = if with_pop {
        Transform::from_xyz(position.x, position.y, cell_base_z).with_scale(Vec3::splat(0.01))
    } else {
        Transform::from_xyz(position.x, position.y, cell_base_z)
    };

    let mut root = commands.spawn((
        root_transform,
        Visibility::default(),
        AipeCell {
            name: cfg.name.to_string(),
            glyph: cfg.glyph.to_string(),
            status: cfg.status,
            queue_depth: cfg.queue_depth,
            h3_cell,
        },
        InSpace(space_entity),
        CellBaseZ(cell_base_z),
    ));

    if with_pop {
        root.insert(PopAnimation::new());
    }

    root.with_children(|parent| {
        // ── Status ring ─────────────────────────────────────────────
        parent.spawn((
            Mesh3d(ring_mesh),
            MeshMaterial3d(ring_mat),
            Transform::from_xyz(0.0, 0.0, ring_local_z).with_rotation(face_camera),
            AipeCellRing { status: cfg.status },
        ));

        // ── Cell fill ───────────────────────────────────────────────
        parent.spawn((
            Mesh3d(fill_mesh),
            MeshMaterial3d(fill_mat),
            Transform::from_xyz(0.0, 0.0, fill_local_z).with_rotation(face_camera),
        ));

        // ── Magnet token ────────────────────────────────────────────
        parent.spawn((
            Mesh3d(magnet_mesh),
            MeshMaterial3d(magnet_mat),
            Transform::from_xyz(0.0, 0.0, magnet_local_z).with_rotation(face_camera),
            AipeMagnet,
        ));

        // ── Role glyph ──────────────────────────────────────────────
        parent.spawn((
            Text2d::new(cfg.glyph),
            TextFont {
                font_size: 18.0,
                ..default()
            },
            TextColor(theme::TEXT_PRIMARY),
            Transform::from_xyz(0.0, 5.0, glyph_local_z),
        ));

        // ── Name label ──────────────────────────────────────────────
        parent.spawn((
            Text2d::new(cfg.name),
            TextFont {
                font_size: 10.0,
                ..default()
            },
            TextColor(theme::TEXT_SECONDARY),
            Transform::from_xyz(0.0, -12.0, glyph_local_z),
        ));

        // ── Queue badge ─────────────────────────────────────────────
        if cfg.queue_depth > 0 {
            let badge_local_y = -r - 10.0;

            let badge_mesh = meshes.add(hex_mesh::hex_prism(8.0, 2.0));
            let badge_mat = materials.add(StandardMaterial {
                base_color: ring_color,
                perceptual_roughness: 0.5,
                metallic: 0.0,
                ..default()
            });
            parent.spawn((
                Mesh3d(badge_mesh),
                MeshMaterial3d(badge_mat),
                Transform::from_xyz(0.0, badge_local_y, glyph_local_z).with_rotation(face_camera),
            ));

            parent.spawn((
                Text2d::new(cfg.queue_depth.to_string()),
                TextFont {
                    font_size: 10.0,
                    ..default()
                },
                TextColor(Color::WHITE),
                Transform::from_xyz(0.0, badge_local_y, glyph_local_z + 3.0),
            ));
        }

        // ── Error dog-ear ───────────────────────────────────────────
        if cfg.status == AipeStatus::Error {
            let ear_mesh = meshes.add(Triangle3d::new(
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(-14.0, 0.0, 0.0),
                Vec3::new(0.0, -14.0, 0.0),
            ));
            let ear_mat = materials.add(StandardMaterial {
                base_color: theme::AIPE_ERROR,
                perceptual_roughness: 0.6,
                metallic: 0.0,
                ..default()
            });
            let ear_offset = Vec2::new(r * 0.55, r * 0.65);
            parent.spawn((
                Mesh3d(ear_mesh),
                MeshMaterial3d(ear_mat),
                Transform::from_xyz(ear_offset.x, ear_offset.y, glyph_local_z + 1.0),
            ));
        }
    });
}

// ── Animation systems ───────────────────────────────────────────────────────

/// Pulse the status ring emissive brightness and the magnet glow for active cells.
fn animate_active_cells(
    time: Res<Time>,
    ring_query: Query<(&AipeCellRing, &MeshMaterial3d<StandardMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let t = time.elapsed_secs();
    let pulse = 0.5 + 0.5 * (t * 2.5).sin();

    for (ring, mat_handle) in &ring_query {
        if ring.status != AipeStatus::Active {
            continue;
        }

        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            let base = theme::AIPE_ACTIVE.to_srgba();
            let bright = theme::lighten(theme::AIPE_ACTIVE, 0.45).to_srgba();
            mat.base_color = Color::srgb(
                base.red + (bright.red - base.red) * pulse,
                base.green + (bright.green - base.green) * pulse,
                base.blue + (bright.blue - base.blue) * pulse,
            );

            let emissive_strength = theme::RING_EMISSIVE_ACTIVE * (0.5 + 0.5 * pulse);
            mat.emissive = LinearRgba::new(
                base.red * emissive_strength,
                base.green * emissive_strength,
                base.blue * emissive_strength,
                1.0,
            );
        }
    }
}
