use bevy::prelude::*;

use crate::hex;
use crate::theme;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct ZonePlugin;

impl Plugin for ZonePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_demo_zones.after(crate::canvas::setup_camera))
            .add_systems(Update, animate_active_cells);
    }
}

/// Spawn a new empty zone at runtime (called from the command bar).
/// Returns the zone entity so the caller can focus it.
pub fn spawn_empty_zone(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<ColorMaterial>>,
    name: &str,
    position: Vec2,
    tint_index: usize,
    rotation_deg: f32,
    index: usize,
) -> Entity {
    let zone_radius = theme::ZONE_PADDING + theme::HEX_CELL_RADIUS;

    let tint = theme::zone_tint(tint_index);
    let border_color = theme::darken(tint, 0.18);
    let flat_top = Quat::from_rotation_z(theme::FLAT_TOP_ROTATION);
    let tilt = Quat::from_rotation_z(rotation_deg.to_radians());
    let rotation = tilt * flat_top;

    // Shadow
    let shadow_mesh = meshes.add(RegularPolygon::new(zone_radius * 1.02, 6));
    let shadow_mat = materials.add(ColorMaterial::from_color(theme::SHADOW_WARM));
    commands.spawn((
        Mesh2d(shadow_mesh),
        MeshMaterial2d(shadow_mat),
        Transform::from_xyz(
            position.x + theme::SHADOW_OFFSET.x,
            position.y + theme::SHADOW_OFFSET.y,
            theme::Z_ZONE_SHADOW,
        )
        .with_rotation(rotation),
        ZoneShadow,
    ));

    // Border
    let border_mesh = meshes.add(RegularPolygon::new(
        zone_radius + theme::ZONE_BORDER_THICKNESS,
        6,
    ));
    let border_mat = materials.add(ColorMaterial::from_color(border_color));
    commands.spawn((
        Mesh2d(border_mesh),
        MeshMaterial2d(border_mat),
        Transform::from_xyz(position.x, position.y, theme::Z_ZONE_BORDER).with_rotation(rotation),
        ZoneBorder,
    ));

    // Fill (primary Zone entity)
    let fill_mesh = meshes.add(RegularPolygon::new(zone_radius, 6));
    let fill_mat = materials.add(ColorMaterial::from_color(tint));
    let zone_entity = commands
        .spawn((
            Mesh2d(fill_mesh),
            MeshMaterial2d(fill_mat),
            Transform::from_xyz(position.x, position.y, theme::Z_ZONE_FILL).with_rotation(rotation),
            Zone {
                name: name.to_string(),
                tint_index,
                rotation_deg,
            },
            ZoneIndex(index),
            ZoneRadius(zone_radius),
        ))
        .id();

    // Name label
    let label_y = position.y + zone_radius * 0.62;
    commands.spawn((
        Text2d::new(name.to_uppercase()),
        TextFont {
            font_size: 15.0,
            ..default()
        },
        TextColor(theme::darken(tint, 0.45)),
        Transform::from_xyz(position.x, label_y, theme::Z_ZONE_LABEL),
    ));

    zone_entity
}

// ── Components ──────────────────────────────────────────────────────────────

/// A zone — a spatial cluster of aipe cells on the canvas.
#[derive(Component)]
pub struct Zone {
    pub name: String,
    pub tint_index: usize,
    pub rotation_deg: f32,
}

/// Tab-order index assigned at creation time, used for `Tab` / `1`–`9` navigation.
#[derive(Component)]
pub struct ZoneIndex(pub usize);

/// Cached zone circumradius so the focus ring can size itself without
/// recomputing from cell count every frame.
#[derive(Component)]
pub struct ZoneRadius(pub f32);

/// Marker for a zone's shadow hex.
#[derive(Component)]
pub struct ZoneShadow;

/// Marker for a zone's border hex.
#[derive(Component)]
pub struct ZoneBorder;

/// Links an aipe cell (or any sub-entity) back to its owning zone entity.
#[derive(Component)]
pub struct InZone(pub Entity);

/// The axial grid position of an aipe cell within its zone's local hex grid.
#[derive(Component, Clone, Copy)]
pub struct CellGridPos {
    pub q: i32,
    pub r: i32,
}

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

/// An individual aipe cell that lives inside a zone.
#[derive(Component)]
pub struct AipeCell {
    pub name: String,
    pub glyph: String,
    pub status: AipeStatus,
    pub queue_depth: u32,
}

/// Marker for the status ring mesh so we can animate it.
#[derive(Component)]
pub struct AipeCellRing {
    pub status: AipeStatus,
    pub base_alpha: f32,
}

// ── Demo data ───────────────────────────────────────────────────────────────

struct DemoZone {
    name: &'static str,
    tint_index: usize,
    position: Vec2,
    rotation_deg: f32,
    cells: &'static [DemoCell],
}

struct DemoCell {
    name: &'static str,
    glyph: &'static str,
    status: AipeStatus,
    queue_depth: u32,
}

const DEMO_ZONES: &[DemoZone] = &[
    DemoZone {
        name: "Research",
        tint_index: 2, // Dusty blue
        position: Vec2::new(-320.0, 140.0),
        rotation_deg: -1.8,
        cells: &[
            DemoCell {
                name: "Scraper",
                glyph: "SR",
                status: AipeStatus::Active,
                queue_depth: 3,
            },
            DemoCell {
                name: "Summarizer",
                glyph: "SM",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
            DemoCell {
                name: "Analyst",
                glyph: "AN",
                status: AipeStatus::Waiting,
                queue_depth: 1,
            },
        ],
    },
    DemoZone {
        name: "Writing",
        tint_index: 0, // Cream
        position: Vec2::new(180.0, 60.0),
        rotation_deg: 2.2,
        cells: &[
            DemoCell {
                name: "Writer",
                glyph: "WR",
                status: AipeStatus::Active,
                queue_depth: 2,
            },
            DemoCell {
                name: "Editor",
                glyph: "ED",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
        ],
    },
    DemoZone {
        name: "Output",
        tint_index: 4, // Peach
        position: Vec2::new(60.0, -260.0),
        rotation_deg: 1.5,
        cells: &[DemoCell {
            name: "Publisher",
            glyph: "PB",
            status: AipeStatus::Error,
            queue_depth: 0,
        }],
    },
    DemoZone {
        name: "Orchestration",
        tint_index: 5, // Lavender
        position: Vec2::new(-100.0, -70.0),
        rotation_deg: -2.4,
        cells: &[
            DemoCell {
                name: "Conductor",
                glyph: "OR",
                status: AipeStatus::Active,
                queue_depth: 5,
            },
            DemoCell {
                name: "Router",
                glyph: "RT",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
            DemoCell {
                name: "Monitor",
                glyph: "MO",
                status: AipeStatus::Waiting,
                queue_depth: 0,
            },
            DemoCell {
                name: "Retry",
                glyph: "RY",
                status: AipeStatus::Idle,
                queue_depth: 0,
            },
        ],
    },
];

// ── Spawn systems ───────────────────────────────────────────────────────────

pub fn spawn_demo_zones(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    for (idx, demo) in DEMO_ZONES.iter().enumerate() {
        spawn_zone(&mut commands, &mut meshes, &mut materials, demo, idx);
    }
}

fn spawn_zone(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<ColorMaterial>>,
    demo: &DemoZone,
    index: usize,
) {
    let n_cells = demo.cells.len();
    let zone_radius = hex::zone_radius_for_cells(
        n_cells,
        theme::HEX_CELL_RADIUS,
        theme::HEX_CELL_GAP,
        theme::ZONE_PADDING,
    );

    let tint = theme::zone_tint(demo.tint_index);
    let border_color = theme::darken(tint, 0.18);
    let flat_top = Quat::from_rotation_z(theme::FLAT_TOP_ROTATION);
    let tilt = Quat::from_rotation_z(demo.rotation_deg.to_radians());
    let rotation = tilt * flat_top;
    let pos = demo.position;

    // ── Zone shadow ─────────────────────────────────────────────────────
    let shadow_mesh = meshes.add(RegularPolygon::new(zone_radius * 1.02, 6));
    let shadow_mat = materials.add(ColorMaterial::from_color(theme::SHADOW_WARM));
    commands.spawn((
        Mesh2d(shadow_mesh),
        MeshMaterial2d(shadow_mat),
        Transform::from_xyz(
            pos.x + theme::SHADOW_OFFSET.x,
            pos.y + theme::SHADOW_OFFSET.y,
            theme::Z_ZONE_SHADOW,
        )
        .with_rotation(rotation),
        ZoneShadow,
    ));

    // ── Zone border ─────────────────────────────────────────────────────
    let border_mesh = meshes.add(RegularPolygon::new(
        zone_radius + theme::ZONE_BORDER_THICKNESS,
        6,
    ));
    let border_mat = materials.add(ColorMaterial::from_color(border_color));
    commands.spawn((
        Mesh2d(border_mesh),
        MeshMaterial2d(border_mat),
        Transform::from_xyz(pos.x, pos.y, theme::Z_ZONE_BORDER).with_rotation(rotation),
        ZoneBorder,
    ));

    // ── Zone fill (the primary Zone entity) ─────────────────────────────
    let fill_mesh = meshes.add(RegularPolygon::new(zone_radius, 6));
    let fill_mat = materials.add(ColorMaterial::from_color(tint));
    let zone_entity = commands
        .spawn((
            Mesh2d(fill_mesh),
            MeshMaterial2d(fill_mat),
            Transform::from_xyz(pos.x, pos.y, theme::Z_ZONE_FILL).with_rotation(rotation),
            Zone {
                name: demo.name.to_string(),
                tint_index: demo.tint_index,
                rotation_deg: demo.rotation_deg,
            },
            ZoneIndex(index),
            ZoneRadius(zone_radius),
        ))
        .id();

    // ── Zone name label ─────────────────────────────────────────────────
    let label_y = pos.y + zone_radius * 0.62;
    commands.spawn((
        Text2d::new(demo.name.to_uppercase()),
        TextFont {
            font_size: 15.0,
            ..default()
        },
        TextColor(theme::darken(tint, 0.45)),
        Transform::from_xyz(pos.x, label_y, theme::Z_ZONE_LABEL),
    ));

    // ── Aipe cells ──────────────────────────────────────────────────────
    let cell_positions = hex::hex_spiral(0, 0, hex::rings_needed(n_cells));

    for (i, demo_cell) in demo.cells.iter().enumerate() {
        let (cq, cr) = cell_positions[i];
        let cell_offset =
            hex::axial_to_pixel(cq, cr, theme::HEX_CELL_RADIUS * 2.0 + theme::HEX_CELL_GAP);
        let cell_world = pos + cell_offset;

        spawn_aipe_cell(
            commands,
            meshes,
            materials,
            demo_cell,
            cell_world,
            tint,
            zone_entity,
            cq,
            cr,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_aipe_cell(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<ColorMaterial>>,
    demo: &DemoCell,
    position: Vec2,
    zone_tint: Color,
    zone_entity: Entity,
    grid_q: i32,
    grid_r: i32,
) {
    let r = theme::HEX_CELL_RADIUS;
    let ring_r = r + theme::CELL_RING_THICKNESS;

    let ring_color = demo.status.ring_color();

    let flat_top = Quat::from_rotation_z(theme::FLAT_TOP_ROTATION);

    // ── Cell shadow ─────────────────────────────────────────────────────
    let shadow_mesh = meshes.add(RegularPolygon::new(ring_r * 1.03, 6));
    let shadow_mat = materials.add(ColorMaterial::from_color(theme::SHADOW_WARM));
    commands.spawn((
        Mesh2d(shadow_mesh),
        MeshMaterial2d(shadow_mat),
        Transform::from_xyz(
            position.x + theme::SHADOW_OFFSET.x * 0.5,
            position.y + theme::SHADOW_OFFSET.y * 0.5,
            theme::Z_CELL_SHADOW,
        )
        .with_rotation(flat_top),
    ));

    // ── Status ring (outer hex) ─────────────────────────────────────────
    let ring_mesh = meshes.add(RegularPolygon::new(ring_r, 6));
    let ring_mat = materials.add(ColorMaterial::from_color(ring_color));
    commands.spawn((
        Mesh2d(ring_mesh),
        MeshMaterial2d(ring_mat),
        Transform::from_xyz(position.x, position.y, theme::Z_CELL_RING).with_rotation(flat_top),
        AipeCellRing {
            status: demo.status,
            base_alpha: 1.0,
        },
    ));

    // ── Cell fill (inner hex) — this is the primary AipeCell entity ─────
    let fill_color = theme::lighten(zone_tint, 0.35);
    let fill_mesh = meshes.add(RegularPolygon::new(r, 6));
    let fill_mat = materials.add(ColorMaterial::from_color(fill_color));
    commands.spawn((
        Mesh2d(fill_mesh),
        MeshMaterial2d(fill_mat),
        Transform::from_xyz(position.x, position.y, theme::Z_CELL_FILL).with_rotation(flat_top),
        AipeCell {
            name: demo.name.to_string(),
            glyph: demo.glyph.to_string(),
            status: demo.status,
            queue_depth: demo.queue_depth,
        },
        InZone(zone_entity),
        CellGridPos {
            q: grid_q,
            r: grid_r,
        },
    ));

    // ── Role glyph ──────────────────────────────────────────────────────
    commands.spawn((
        Text2d::new(demo.glyph),
        TextFont {
            font_size: 18.0,
            ..default()
        },
        TextColor(theme::TEXT_PRIMARY),
        Transform::from_xyz(position.x, position.y + 5.0, theme::Z_CELL_LABEL),
    ));

    // ── Name label ──────────────────────────────────────────────────────
    commands.spawn((
        Text2d::new(demo.name),
        TextFont {
            font_size: 10.0,
            ..default()
        },
        TextColor(theme::TEXT_SECONDARY),
        Transform::from_xyz(position.x, position.y - 12.0, theme::Z_CELL_LABEL),
    ));

    // ── Queue badge (only if queue_depth > 0) ───────────────────────────
    if demo.queue_depth > 0 {
        let badge_y = position.y - r - 10.0;
        let badge_text = format!("{}", demo.queue_depth);

        let badge_bg_mesh = meshes.add(RegularPolygon::new(8.0, 6));
        let badge_bg_mat = materials.add(ColorMaterial::from_color(ring_color));
        commands.spawn((
            Mesh2d(badge_bg_mesh),
            MeshMaterial2d(badge_bg_mat),
            Transform::from_xyz(position.x, badge_y, theme::Z_CELL_LABEL).with_rotation(flat_top),
        ));

        commands.spawn((
            Text2d::new(badge_text),
            TextFont {
                font_size: 10.0,
                ..default()
            },
            TextColor(Color::WHITE),
            Transform::from_xyz(position.x, badge_y, theme::Z_CELL_LABEL + 0.1),
        ));
    }

    // ── Error dog-ear (folded corner) ───────────────────────────────────
    if demo.status == AipeStatus::Error {
        let ear_mesh = meshes.add(Triangle2d::new(
            Vec2::new(0.0, 0.0),
            Vec2::new(-14.0, 0.0),
            Vec2::new(0.0, -14.0),
        ));
        let ear_mat = materials.add(ColorMaterial::from_color(theme::AIPE_ERROR));
        let ear_offset = Vec2::new(r * 0.55, r * 0.65);
        commands.spawn((
            Mesh2d(ear_mesh),
            MeshMaterial2d(ear_mat),
            Transform::from_xyz(
                position.x + ear_offset.x,
                position.y + ear_offset.y,
                theme::Z_CELL_LABEL + 0.2,
            ),
        ));
    }
}

// ── Animation systems ───────────────────────────────────────────────────────

/// Pulse the status ring brightness for active aipe cells (slow breathe).
fn animate_active_cells(
    time: Res<Time>,
    ring_query: Query<(&AipeCellRing, &MeshMaterial2d<ColorMaterial>)>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    for (ring, mat_handle) in &ring_query {
        if ring.status != AipeStatus::Active {
            continue;
        }
        // Slow sinusoidal pulse: ~2.5 s period, lerp between base amber and
        // a noticeably lighter version so the breathing is clearly visible.
        let t = time.elapsed_secs();
        let pulse = 0.5 + 0.5 * (t * 2.5).sin();

        if let Some(mat) = materials.get_mut(mat_handle.id()) {
            let base = theme::AIPE_ACTIVE.to_srgba();
            let bright = theme::lighten(theme::AIPE_ACTIVE, 0.45).to_srgba();
            mat.color = Color::srgb(
                base.red + (bright.red - base.red) * pulse,
                base.green + (bright.green - base.green) * pulse,
                base.blue + (bright.blue - base.blue) * pulse,
            );
        }
    }
}
