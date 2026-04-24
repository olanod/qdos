use std::time::Duration;

use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle, AnimationNodeIndex};
use bevy::animation::transition::AnimationTransitions;
use bevy::prelude::*;

use h3o::CellIndex;

use crate::core::h3_grid;
use crate::rendering::hex_mesh;
use crate::rendering::textures::PaperTextures;
use crate::rendering::theme;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct SpacePlugin;

impl Plugin for SpacePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Placement::default())
            .insert_resource(WorldOrigin::default())
            .add_systems(Startup, load_aipe_models)
            .add_systems(
                Update,
                (
                    animate_active_cells,
                    animate_pop,
                    auto_play_aipe_animation,
                    paperify_aipe_materials,
                    materialize_labels,
                    scale_labels_to_camera,
                ),
            );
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

// ── Placement ───────────────────────────────────────────────────────────────

/// What kind of entity is being placed.
#[derive(Debug, Clone)]
pub enum PlacementKind {
    /// Placing a new space on the res12 grid.
    Space,
    /// Placing a new aipe on a res14 sub-cell within a space.
    Aipe { space_cell: CellIndex },
}

/// Interactive cell picker for placing spaces or aipes.
///
/// Activated by the command bar's `CreateSpace` / `CreateAipe` actions.
/// While active the user navigates H3 cells with arrow keys.
/// Enter confirms, Escape cancels.
#[derive(Resource, Default)]
pub struct Placement {
    pub kind: Option<PlacementKind>,
    pub name: String,
    /// The H3 cell the placement cursor is on.
    pub cursor_cell: Option<CellIndex>,
    /// When set, the resolve system will auto-focus the next entity spawned
    /// at this cell.  Written on confirm, cleared once matched.
    pub pending_focus: Option<CellIndex>,
}

impl Placement {
    pub fn active(&self) -> bool {
        self.kind.is_some()
    }

    pub fn cancel(&mut self) {
        self.kind = None;
        self.cursor_cell = None;
    }
}

// ── Aipe 3D models ─────────────────────────────────────────────────────────

/// All available aipe GLB model files, ordered smallest-first for fast default.
pub const AIPE_MODEL_FILES: &[&str] = &[
    "monkey1.glb",
    "monkey2.glb",
    "monkey3.glb",
    "monkey4.glb",
    "monkey5.glb",
];

/// A single loaded model variant.
pub struct AipeModelVariant {
    pub scene: Handle<Scene>,
    pub idle_node: AnimationNodeIndex,
    pub graph: Handle<AnimationGraph>,
}

/// Pre-loaded 3D model assets for aipe characters.
#[derive(Resource)]
pub struct AipeModels {
    pub variants: Vec<AipeModelVariant>,
    /// Counter for round-robin assignment.
    pub next: usize,
}

/// Marker on the SceneRoot entity spawned for an aipe's 3D model.
/// Stores the variant index so the animation system can find the right graph.
#[derive(Component)]
pub struct AipeModel(pub usize);

fn load_aipe_models(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
) {
    let variants: Vec<AipeModelVariant> = AIPE_MODEL_FILES
        .iter()
        .map(|file| {
            let clip = asset_server.load(format!("{file}#Animation0"));
            let (graph, idle_node) = AnimationGraph::from_clip(clip);
            let graph_handle = graphs.add(graph);
            AipeModelVariant {
                scene: asset_server.load(format!("{file}#Scene0")),
                idle_node,
                graph: graph_handle,
            }
        })
        .collect();

    commands.insert_resource(AipeModels { variants, next: 0 });
}

/// Override materials on newly-spawned GLTF meshes to match the papercraft
/// aesthetic — high roughness, no metallic, no specular reflections.
fn paperify_aipe_materials(
    mut materials: ResMut<Assets<StandardMaterial>>,
    new_meshes: Query<
        (Entity, &MeshMaterial3d<StandardMaterial>),
        Added<MeshMaterial3d<StandardMaterial>>,
    >,
    aipe_models: Query<(), With<AipeModel>>,
    child_of: Query<&ChildOf>,
) {
    for (entity, mat_handle) in &new_meshes {
        // Walk up the hierarchy — only touch materials under an AipeModel.
        if !has_ancestor(&child_of, &aipe_models, entity) {
            continue;
        }
        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            mat.perceptual_roughness = 0.95;
            mat.metallic = 0.0;
            mat.reflectance = 0.1;
        }
    }
}

/// Walk up the `ChildOf` hierarchy to check if any ancestor has `AipeModel`.
fn has_ancestor(
    child_of: &Query<&ChildOf>,
    markers: &Query<(), With<AipeModel>>,
    mut entity: Entity,
) -> bool {
    for _ in 0..16 {
        if markers.contains(entity) {
            return true;
        }
        if let Ok(parent) = child_of.get(entity) {
            entity = parent.0;
        } else {
            return false;
        }
    }
    false
}

/// Detect newly-spawned AnimationPlayers (from GLTF scenes) and start the
/// idle animation loop automatically.  Walks up to the `AipeModel` ancestor
/// to find which variant's animation graph to use.
fn auto_play_aipe_animation(
    mut commands: Commands,
    models: Option<Res<AipeModels>>,
    mut q: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    aipe_model_q: Query<&AipeModel>,
    child_of: Query<&ChildOf>,
) {
    let Some(models) = models else { return };
    for (entity, mut player) in &mut q {
        // Find the AipeModel ancestor to get the variant index.
        let variant_idx = find_ancestor_variant(&child_of, &aipe_model_q, entity).unwrap_or(0);
        let variant = &models.variants[variant_idx % models.variants.len()];

        let mut transitions = AnimationTransitions::new();
        transitions
            .play(&mut player, variant.idle_node, Duration::ZERO)
            .repeat();
        commands
            .entity(entity)
            .insert((AnimationGraphHandle(variant.graph.clone()), transitions));
    }
}

/// Walk up the hierarchy to find an `AipeModel` and return its variant index.
fn find_ancestor_variant(
    child_of: &Query<&ChildOf>,
    aipe_models: &Query<&AipeModel>,
    mut entity: Entity,
) -> Option<usize> {
    for _ in 0..16 {
        if let Ok(model) = aipe_models.get(entity) {
            return Some(model.0);
        }
        if let Ok(parent) = child_of.get(entity) {
            entity = parent.0;
        } else {
            return None;
        }
    }
    None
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

/// Return the H3 cells currently occupied by spaces.
pub fn occupied_h3_cells(spaces: &Query<&Space>) -> Vec<CellIndex> {
    spaces.iter().map(|z| z.h3_cell).collect()
}

// ── 3D text labels ──────────────────────────────────────────────────────────

/// Pending 3D label — replaced by a textured quad on the next frame.
#[derive(Component)]
pub struct Label3d {
    pub text: String,
    pub font_size: f32,
}

/// Marker on materialized label quads for dynamic scaling.
#[derive(Component)]
struct Label3dQuad;

/// Scale factor for label rasterization (higher = sharper).
const LABEL_RENDER_SCALE: f32 = 8.0;

/// Rasterize white text to an RGBA image.
/// Returns `(Image, logical_width, logical_height)`.
fn rasterize_label(
    font_system: &mut cosmic_text::FontSystem,
    swash_cache: &mut cosmic_text::SwashCache,
    text: &str,
    font_size: f32,
) -> (Image, f32, f32) {
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
    use cosmic_text::{Attrs, Buffer, Metrics, Shaping};

    let scaled_size = font_size * LABEL_RENDER_SCALE;
    let metrics = Metrics::new(scaled_size, scaled_size * 1.2);
    let mut buffer = Buffer::new(font_system, metrics);
    buffer.set_size(font_system, Some(2048.0), None);
    buffer.set_text(font_system, text, &Attrs::new(), Shaping::Advanced);
    buffer.shape_until_scroll(font_system, false);

    // Measure bounds (with small padding for anti-aliasing).
    let pad = 4u32;
    let (w, h) = {
        let mut max_x = 0.0_f32;
        let mut max_y = 0.0_f32;
        for run in buffer.layout_runs() {
            for glyph in run.glyphs.iter() {
                let right = glyph.x + glyph.w;
                if right > max_x {
                    max_x = right;
                }
            }
            let bottom = run.line_y + metrics.line_height;
            if bottom > max_y {
                max_y = bottom;
            }
        }
        (
            (max_x.ceil() as u32 + pad * 2).max(1),
            (max_y.ceil() as u32 + pad * 2).max(1),
        )
    };

    let center = pad as i32;

    // Just white text, no shadow/glow.
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let raster_color = cosmic_text::Color::rgba(255, 255, 255, 255);
    buffer.draw(font_system, swash_cache, raster_color, |x: i32, y: i32, _w: u32, _h: u32, gc: cosmic_text::Color| {
        let px = (x + center) as u32;
        let py = (y + center) as u32;
        if px < w && py < h {
            let idx = ((py * w + px) * 4) as usize;
            let a = gc.a();
            if a > 0 {
                pixels[idx] = 255;
                pixels[idx + 1] = 255;
                pixels[idx + 2] = 255;
                pixels[idx + 3] = a;
            }
        }
    });

    let mut img = Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        default(),
    );
    img.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    let logical_w = w as f32 / LABEL_RENDER_SCALE;
    let logical_h = h as f32 / LABEL_RENDER_SCALE;
    (img, logical_w, logical_h)
}

/// Shared cosmic-text resources for label rasterization (loaded once).
struct LabelFontSystem {
    font_system: cosmic_text::FontSystem,
    swash_cache: cosmic_text::SwashCache,
}

impl Default for LabelFontSystem {
    fn default() -> Self {
        let mut font_system = cosmic_text::FontSystem::new();
        if let Ok(data) = std::fs::read(crate::asset_path("fonts/jetbrains_mono.ttf")) {
            font_system.db_mut().load_font_data(data);
        }
        Self {
            font_system,
            swash_cache: cosmic_text::SwashCache::new(),
        }
    }
}

/// Convert pending `Label3d` entities into textured 3D quads.
fn materialize_labels(
    mut commands: Commands,
    labels: Query<(Entity, &Label3d)>,
    mut label_fonts: Local<Option<LabelFontSystem>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if labels.is_empty() {
        return;
    }
    let fonts = label_fonts.get_or_insert_with(LabelFontSystem::default);
    for (entity, label) in &labels {
        let (img, lw, lh) = rasterize_label(
            &mut fonts.font_system,
            &mut fonts.swash_cache,
            &label.text,
            label.font_size,
        );
        let tex = images.add(img);
        let mat = materials.add(StandardMaterial {
            base_color_texture: Some(tex.clone()),
            // High emissive overcomes TonyMcMapface tonemapping.
            emissive: LinearRgba::new(5.0, 5.0, 5.0, 1.0),
            emissive_texture: Some(tex),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        });
        let half = Vec2::new(lw * 0.5, lh * 0.5);
        let quad = meshes.add(Plane3d::new(Vec3::Z, half));

        commands.entity(entity).remove::<Label3d>().insert((
            Mesh3d(quad),
            MeshMaterial3d(mat),
            Label3dQuad,
        ));
    }
}

/// Scale label quads inversely with camera distance so they appear constant
/// size, and rotate them to face the camera as the user zooms in.
fn scale_labels_to_camera(
    camera_q: Query<&Transform, With<crate::rendering::canvas::MainCamera>>,
    mut labels: Query<(Entity, &mut Transform, &GlobalTransform), (With<Label3dQuad>, Without<crate::rendering::canvas::MainCamera>)>,
    parent_globals: Query<&GlobalTransform, Without<Label3dQuad>>,
    child_of: Query<&ChildOf>,
) {
    let Ok(cam_tf) = camera_q.single() else {
        return;
    };
    let ref_dist = theme::CAMERA_DISTANCE;

    for (entity, mut tf, global_tf) in &mut labels {
        let label_pos = global_tf.translation();
        let cam_dist = (cam_tf.translation - label_pos).length();
        let scale_factor = (cam_dist / ref_dist).max(0.1);
        tf.scale = Vec3::new(scale_factor, scale_factor, 1.0);

        // How much to billboard: 0 at reference distance (top-down), 1 when close.
        let billboard_t = (1.0 - cam_dist / ref_dist).clamp(0.0, 1.0);

        if billboard_t > 0.01 {
            let to_cam = (cam_tf.translation - label_pos).normalize_or_zero();
            if to_cam.length_squared() > 0.5 {
                let world_rot = Quat::from_rotation_arc(Vec3::Z, to_cam);
                // Get parent's world rotation to convert to local space.
                let parent_rot = child_of
                    .get(entity)
                    .ok()
                    .and_then(|c| parent_globals.get(c.0).ok())
                    .map(|g| g.to_isometry().rotation)
                    .unwrap_or(Quat::IDENTITY);
                let local_billboard = parent_rot.inverse() * world_rot;
                tf.rotation = Quat::IDENTITY.slerp(local_billboard, billboard_t);
            }
        } else {
            tf.rotation = Quat::IDENTITY;
        }
    }
}

// ── Shared space-building config ─────────────────────────────────────────────

/// All the data needed to spawn a space.  Replaces the 8–10 positional
/// arguments that `spawn_placed_space` / `spawn_space` / `spawn_empty_space`
/// used to take individually.
pub struct SpaceConfig<'a> {
    pub name: &'a str,
    pub tint_index: usize,
    pub rotation_deg: f32,
    pub h3_cell: CellIndex,
    /// The world origin cell for equirectangular projection.
    pub origin: CellIndex,
    /// Scale factor (world units per radian).
    pub scale: f32,
    pub index: usize,
    pub cells: &'a [CellConfig<'a>],
    pub with_pop: bool,
    /// Font for 3D text labels. Uses default when `None`.
    pub label_font: Option<Handle<Font>>,
    /// Override tint color from backend metadata (`ui.space.color`).
    /// When set, used instead of the tint_index palette.
    pub color_override: Option<Color>,
}

/// Per-cell config (matches the old `DemoCell`).
pub struct CellConfig<'a> {
    pub name: &'a str,
    pub glyph: &'a str,
    pub status: AipeStatus,
    pub queue_depth: u32,
}

/// Core space builder — shared by backend sync, placement flow, and any future
/// spawn paths.  Returns the space root entity.
pub fn build_space_core(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    paper: &PaperTextures,
    cfg: &SpaceConfig,
    mut models: Option<&mut AipeModels>,
) -> Entity {
    // H3 cell boundary projected to canvas — this is the space's actual shape.
    let boundary = h3_grid::cell_boundary_canvas(cfg.h3_cell, cfg.origin, cfg.scale);
    let space_radius = h3_grid::cell_circumradius_canvas(cfg.h3_cell, cfg.origin, cfg.scale);

    let tint = cfg.color_override.unwrap_or_else(|| theme::space_tint(cfg.tint_index));
    let border_color = theme::space_border_color(cfg.tint_index);
    let pos = h3_grid::cell_to_canvas_pos(cfg.h3_cell, cfg.origin, cfg.scale);
    let gz = hex_mesh::globe_z(pos.x, pos.y, theme::GLOBE_RADIUS);
    // H3 cells have their own natural orientation — no extra tilt.
    let tilt_rad = 0.0_f32;

    let initial_scale = if cfg.with_pop {
        Vec3::splat(0.01)
    } else {
        Vec3::ONE
    };

    // Center-relative boundary vertices for mesh generation.
    // Negate Y because face_camera rotation (X by π/2) maps mesh Z → world -Y,
    // so we pre-negate to get the correct canvas orientation.
    let local_verts: Vec<Vec2> = boundary
        .iter()
        .map(|v| {
            let d = *v - pos;
            Vec2::new(d.x, -d.y)
        })
        .collect();

    // ── Space fill ───────────────────────────────────────────────────────
    let fill_mesh = meshes.add(hex_mesh::polygon_prism_uv(
        &local_verts,
        theme::SPACE_FILL_HEIGHT,
        theme::SPACE_UV_TILE,
    ));
    let fill_mat = materials.add(StandardMaterial {
        base_color: tint,
        base_color_texture: Some(paper.cardboard_grain.clone()),
        normal_map_texture: Some(paper.cardboard_normal.clone()),
        metallic_roughness_texture: Some(paper.cardboard_metallic_roughness.clone()),
        metallic: 0.0,
        perceptual_roughness: theme::MAT_SPACE_ROUGHNESS,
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
    let outer_verts = hex_mesh::scale_polygon(&local_verts, theme::SPACE_BORDER_THICKNESS);
    let border_mesh = meshes.add(hex_mesh::polygon_ring_prism_uv(
        &outer_verts,
        &local_verts,
        theme::SPACE_BORDER_HEIGHT,
        theme::SPACE_UV_TILE,
    ));
    let border_mat = materials.add(StandardMaterial {
        base_color: border_color,
        base_color_texture: Some(paper.cardboard_grain.clone()),
        normal_map_texture: Some(paper.cardboard_normal.clone()),
        metallic_roughness_texture: Some(paper.cardboard_metallic_roughness.clone()),
        emissive: {
            let bc = border_color.to_srgba();
            let s = theme::SPACE_BORDER_EMISSIVE;
            LinearRgba::new(bc.red * s, bc.green * s, bc.blue * s, 1.0)
        },
        metallic: 0.0,
        perceptual_roughness: theme::MAT_SPACE_ROUGHNESS * 0.85,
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

    // ── Aipe cells — positioned at H3 res14 child cell centers ──────────
    let agent_h3_cells = h3_grid::children(cfg.h3_cell, h3_grid::AGENT_RESOLUTION);

    for (i, cell_cfg) in cfg.cells.iter().enumerate() {
        let agent_h3 = agent_h3_cells.get(i).copied();
        let cell_world = agent_h3
            .map(|c| h3_grid::cell_to_canvas_pos(c, cfg.origin, cfg.scale))
            .unwrap_or(pos);

        spawn_aipe_cell(
            commands,
            meshes,
            materials,
            paper,
            cfg,
            cell_cfg,
            cell_world,
            tint,
            space_entity,
            cfg.with_pop,
            agent_h3,
            models.as_deref_mut(),
            None,
        );
    }

    space_entity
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

    /// Status label, text color, and background color for panel card headers.
    pub fn status_info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            AipeStatus::Idle => ("idle", "#6B6560", "rgba(107, 101, 96, 0.08)"),
            AipeStatus::Active => ("active", "#4A8", "rgba(68, 170, 136, 0.12)"),
            AipeStatus::Waiting => ("waiting", "#C87C2A", "rgba(200, 124, 42, 0.12)"),
            AipeStatus::Error => ("error", "#C44", "rgba(204, 68, 68, 0.12)"),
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

/// Links an aipe cell to its backend API id, enabling backend commands
/// (read log, list skills, etc.) for the selected cell.
#[derive(Component)]
pub struct ApiAipeId(pub u32);

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Build a `Transform` for a space-level entity on the globe surface.
fn space_transform(pos: Vec2, gz: f32, z_offset: f32, tilt_rad: f32) -> Transform {
    let face_camera = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let tilt = Quat::from_rotation_z(tilt_rad);
    Transform::from_xyz(pos.x, pos.y, gz + z_offset).with_rotation(tilt * face_camera)
}

// ── Spawn systems ───────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn spawn_aipe_cell(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    paper: &PaperTextures,
    space_cfg: &SpaceConfig,
    cfg: &CellConfig,
    position: Vec2,
    space_tint: Color,
    space_entity: Entity,
    with_pop: bool,
    h3_cell: Option<CellIndex>,
    models: Option<&mut AipeModels>,
    model_index: Option<usize>,
) -> Entity {
    // Use H3 cell boundary for shape if available, else fall back to regular hex.
    let (local_verts, r) = if let Some(cell) = h3_cell {
        let boundary = h3_grid::cell_boundary_canvas(cell, space_cfg.origin, space_cfg.scale);
        let r = h3_grid::cell_circumradius_canvas(cell, space_cfg.origin, space_cfg.scale);
        let verts: Vec<Vec2> = boundary
            .iter()
            .map(|v| {
                let d = *v - position;
                Vec2::new(d.x, -d.y)
            })
            .collect();
        (verts, r)
    } else {
        // Fallback: regular hexagon.
        let r = theme::HEX_CELL_RADIUS;
        let verts: Vec<Vec2> = (0..6)
            .map(|i| {
                let angle = std::f32::consts::TAU / 6.0 * i as f32;
                Vec2::new(r * angle.cos(), r * angle.sin())
            })
            .collect();
        (verts, r)
    };

    let ring_color = cfg.status.ring_color();
    let gz = hex_mesh::globe_z(position.x, position.y, theme::GLOBE_RADIUS);

    // World-space Z for the cell root.
    let cell_base_z =
        gz + theme::SPACE_BORDER_HEIGHT + theme::SPACE_FILL_HEIGHT + theme::CELL_ELEVATION;

    let face_camera = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);

    // ── Prepare meshes & materials ──────────────────────────────────────

    // Status ring — polygon ring from cell boundary
    let inner_verts = local_verts.clone();
    let outer_verts = hex_mesh::scale_polygon(&local_verts, theme::CELL_RING_THICKNESS);
    let ring_mesh = meshes.add(hex_mesh::polygon_ring_prism(
        &outer_verts,
        &inner_verts,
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

    // Cell fill — H3-shaped polygon prism
    let cardboard = theme::CELL_CARDBOARD.to_srgba();
    let zt = space_tint.to_srgba();
    let mix = theme::CELL_TINT_MIX;
    let fill_color = Color::srgb(
        cardboard.red * (1.0 - mix) + zt.red * mix,
        cardboard.green * (1.0 - mix) + zt.green * mix,
        cardboard.blue * (1.0 - mix) + zt.blue * mix,
    );
    let fill_mesh = meshes.add(hex_mesh::polygon_prism(
        &local_verts,
        theme::CELL_FILL_HEIGHT,
    ));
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

    let cell_entity = root.id();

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

        // ── 3D character model (replaces magnet + glyph) ────────────
        if let Some(models) = models {
            let variant_idx = if let Some(idx) = model_index {
                idx % models.variants.len()
            } else {
                let idx = models.next % models.variants.len();
                models.next += 1;
                idx
            };
            let variant = &models.variants[variant_idx];
            parent.spawn((
                SceneRoot(variant.scene.clone()),
                Transform::from_xyz(0.0, 0.0, magnet_local_z)
                    .with_rotation(face_camera)
                    .with_scale(Vec3::splat(theme::AIPE_MODEL_SCALE)),
                AipeModel(variant_idx),
            ));
        } else {
            // Fallback: magnet + glyph when models aren't loaded (headless).
            parent.spawn((
                Mesh3d(magnet_mesh),
                MeshMaterial3d(magnet_mat),
                Transform::from_xyz(0.0, 0.0, magnet_local_z).with_rotation(face_camera),
                AipeMagnet,
            ));

            parent.spawn((
                Text2d::new(cfg.glyph),
                TextFont {
                    font_size: 18.0,
                    ..default()
                },
                TextColor(theme::TEXT_PRIMARY),
                Transform::from_xyz(0.0, 5.0, glyph_local_z),
            ));
        }

        // ── Name label (below the cell hex) ──────────────────────
        parent.spawn((
            Label3d {
                text: cfg.name.to_string(),
                font_size: 11.0,
            },
            Transform::from_xyz(0.0, -r - 8.0, glyph_local_z),
            Visibility::default(),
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

    cell_entity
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
