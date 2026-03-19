//! Card stack rendering — 3D mesh quads with Blitz-rendered textures.

use askama::Template;
use bevy::camera::ClearColorConfig;
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::ecs::system::SystemParam;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::ui::blitz_render;
use crate::ui::command_bar::BAR_HEIGHT;
use crate::world::space::{AipeCell, AipeStatus, InSpace, Space};

use super::state::*;

// ── Card constants (orthographic: 1 world unit = 1 pixel) ───────────────────

/// Z gap between stacked cards.
const CARD_Z_STEP: f32 = 1.0;
/// Radians of backward tilt per depth level for inactive cards.
const CARD_TILT_STEP: f32 = 0.04;
/// Vertical peek offset per depth level (pixels, downward).
const CARD_PEEK_Y: f32 = 14.0;
/// Horizontal peek offset per depth level (pixels, rightward).
const CARD_PEEK_X: f32 = 7.0;
/// Per-depth opacity: [active, depth1, depth2, depth3].
const CARD_DEPTH_ALPHA: [f32; TAB_COUNT] = [1.0, 0.08, 0.04, 0.02];
/// Spring speed for card position/alpha interpolation.
const CARD_ANIM_SPEED: f32 = 8.0;

// ── Render state ────────────────────────────────────────────────────────────

#[derive(Resource, Default)]
pub(super) struct CardRenderState {
    card_handles: [Option<Handle<Image>>; TAB_COUNT],
    card_materials: [Option<Handle<StandardMaterial>>; TAB_COUNT],
    pills_handle: Option<Handle<Image>>,
}

// ── 3D card component ───────────────────────────────────────────────────────

#[derive(Component)]
pub(super) struct Card3d {
    pub tab_index: usize,
    /// Current camera-local offset (animated).
    pub offset: Vec3,
    /// Current opacity (animated).
    pub alpha: f32,
    /// Current tilt in radians (animated).
    pub tilt: f32,
    /// Target camera-local offset.
    pub target_offset: Vec3,
    /// Target opacity.
    pub target_alpha: f32,
    /// Target tilt.
    pub target_tilt: f32,
}

/// Render layer for card quads — separate from the main scene.
const CARD_RENDER_LAYER: usize = 1;

/// Marker for the overlay camera that renders cards without tonemapping.
#[derive(Component)]
pub(super) struct CardCamera;

// ── Tab pills (remain as 2D UI overlay) ─────────────────────────────────────

#[derive(Component)]
pub(super) struct TabPillsRoot;

#[derive(Component)]
pub(super) struct TabPillsImage;

// ── Tracks the rendered height of the active card for positioning ───────────

#[derive(Resource, Default)]
pub(super) struct ActiveCardHeight(pub u32);

// ── Spawn 3D card quads + UI pills ──────────────────────────────────────────

pub(super) fn spawn_card_stack(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut render_state: ResMut<CardRenderState>,
) {
    // Create a unit quad mesh (1x1 in XY plane, centered at origin).
    let quad = Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![
                [-0.5, -0.5, 0.0],
                [0.5, -0.5, 0.0],
                [0.5, 0.5, 0.0],
                [-0.5, 0.5, 0.0],
            ],
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4])
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_UV_0,
            // Y-flipped: image row 0 = top of quad (top-left origin convention).
            vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        )
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    let quad_handle = meshes.add(quad);

    // Spawn 4 card quads, initially hidden.
    for i in 0..TAB_COUNT {
        let mat = materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 1.0, 1.0, 0.0),
            base_color_texture: None,
            unlit: true,
            alpha_mode: AlphaMode::Premultiplied,
            ..default()
        });
        render_state.card_materials[i] = Some(mat.clone());

        commands.spawn((
            Mesh3d(quad_handle.clone()),
            MeshMaterial3d(mat),
            Transform::from_scale(Vec3::ZERO),
            Visibility::Hidden,
            RenderLayers::layer(CARD_RENDER_LAYER),
            Card3d {
                tab_index: i,
                offset: Vec3::ZERO,
                alpha: 0.0,
                tilt: 0.0,
                target_offset: Vec3::ZERO,
                target_alpha: 0.0,
                target_tilt: 0.0,
            },
        ));
    }

    // Overlay camera: orthographic (1 unit = 1 pixel), no tonemapping.
    // Origin at bottom-left, +X right, +Y up, looking down -Z.
    commands.spawn((
        Camera3d::default(),
        Camera {
            order: 1,
            clear_color: ClearColorConfig::Custom(Color::srgba(0.0, 0.0, 0.0, 0.0)),
            ..default()
        },
        Projection::from(OrthographicProjection {
            near: -100.0,
            far: 100.0,
            // WindowSize: 1 world unit = 1 pixel.
            scaling_mode: bevy::camera::ScalingMode::WindowSize,
            ..OrthographicProjection::default_3d()
        }),
        // Camera at Z=50 looking down -Z. Position set each frame.
        Transform::from_xyz(0.0, 0.0, 50.0).looking_at(Vec3::ZERO, Vec3::Y),
        Tonemapping::None,
        RenderLayers::layer(CARD_RENDER_LAYER),
        CardCamera,
    ));

    // Tab pills row — stays as 2D UI overlay.
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(0.0),
                left: Val::Px(0.0),
                width: Val::Px(CARD_MAX_WIDTH as f32),
                height: Val::Px(PILLS_HEIGHT as f32),
                ..default()
            },
            GlobalZIndex(860),
            Visibility::Hidden,
            TabPillsRoot,
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::default(),
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                TabPillsImage,
            ));
        });
}

// ── Card 3D animation ───────────────────────────────────────────────────────

pub(super) fn card_stack_animation(
    time: Res<Time>,
    mut panel: ResMut<PanelState>,
    _active_height: Res<ActiveCardHeight>,
    mut cards: Query<(&mut Card3d, &mut Transform, &mut Visibility), Without<CardCamera>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    render_state: Res<CardRenderState>,
    mut card_camera_q: Query<(&mut Transform, &mut Projection), (With<CardCamera>, Without<Card3d>)>,
    mut pills_root: Query<
        (&mut Node, &mut Visibility),
        (With<TabPillsRoot>, Without<Card3d>),
    >,
    windows: Query<&Window>,
) {
    let dt = time.delta_secs();

    // Open/close spring.
    let diff = panel.open_target - panel.open_t;
    if diff.abs() < 0.001 {
        panel.open_t = panel.open_target;
    } else {
        panel.open_t += diff * CARD_SPRING_SPEED * dt;
        panel.open_t = panel.open_t.clamp(0.0, 1.0);
    }

    let is_visible = panel.open_t > 0.001;
    let active_idx = panel.active_tab.index().unwrap_or(0);

    let window_w = windows
        .single()
        .map(|w| w.resolution.width())
        .unwrap_or(800.0);
    let window_h = windows
        .single()
        .map(|w| w.resolution.height())
        .unwrap_or(600.0);

    // Position orthographic camera: centered on the viewport.
    // With ScalingMode::WindowSize, the camera sees window_w x window_h world units.
    // Camera at center of viewport, looking down -Z.
    if let Ok((mut cam_tf, _)) = card_camera_q.single_mut() {
        cam_tf.translation = Vec3::new(window_w * 0.5, window_h * 0.5, 50.0);
        cam_tf.rotation = Quat::IDENTITY;
    }

    // Card pixel dimensions (dynamic based on viewport).
    let (dim_w, dim_h) = card_dimensions(window_w as u32, window_h as u32);
    let card_w = dim_w as f32;
    let card_h = dim_h as f32;

    // Card center position: centered horizontally, above command bar + pills.
    let base_x = window_w * 0.5;
    let base_y = (BAR_HEIGHT + 16 + 4 + PILLS_HEIGHT) as f32 + card_h * 0.5;

    // Compute targets for each card.
    for (mut card, mut tf, mut vis) in cards.iter_mut() {
        let depth = if card.tab_index == active_idx {
            0
        } else {
            let d = (card.tab_index as i32 - active_idx as i32).unsigned_abs() as usize;
            d.min(TAB_COUNT - d)
        };

        let depth_f = depth as f32;

        // Target position in pixel space (origin bottom-left).
        card.target_offset = Vec3::new(
            base_x + depth_f * CARD_PEEK_X,
            base_y - depth_f * CARD_PEEK_Y,
            -depth_f * CARD_Z_STEP,
        );
        card.target_alpha = CARD_DEPTH_ALPHA[depth.min(TAB_COUNT - 1)] * panel.open_t;
        card.target_tilt = depth_f * CARD_TILT_STEP;

        // Spring interpolation.
        let speed = CARD_ANIM_SPEED * dt;
        let offset_delta = (card.target_offset - card.offset) * speed;
        let alpha_delta = (card.target_alpha - card.alpha) * speed;
        let tilt_delta = (card.target_tilt - card.tilt) * speed;
        card.offset += offset_delta;
        card.alpha += alpha_delta;
        card.tilt += tilt_delta;

        // Slight backward tilt for inactive cards (rotation around X).
        let card_rot = Quat::from_rotation_x(-card.tilt);

        // Scale: 1 unit = 1 pixel (quad is 1x1, scale to card pixel size).
        let s = panel.open_t;
        tf.translation = card.offset;
        tf.rotation = card_rot;
        tf.scale = Vec3::new(card_w * s, card_h * s, 1.0);

        *vis = if card.alpha > 0.001 {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };

        // Update material: premultiplied alpha (scale RGB and A equally).
        if let Some(mat_handle) = &render_state.card_materials[card.tab_index] {
            if let Some(mat) = materials.get_mut(mat_handle) {
                let a = card.alpha;
                mat.base_color = Color::srgba(a, a, a, a);
            }
        }
    }

    // Position pills just above the command bar.
    let center_left = ((window_w as u32).saturating_sub(dim_w) / 2) as f32;
    let pills_bottom = (BAR_HEIGHT + 16 + 4) as f32;

    for (mut node, mut vis) in pills_root.iter_mut() {
        *vis = if is_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        node.left = Val::Px(center_left);
        node.bottom = Val::Px(pills_bottom);
    }
}

// ── HTML generation (Askama templates) ───────────────────────────────────────

// -- Shared view types --

struct LogEntryView<'a> {
    source: &'a str,
    text: &'a str,
    kind: LogKind,
}

struct SkillView<'a> {
    icon: &'a str,
    name: &'a str,
    desc: &'a str,
    active: bool,
}

struct TaskView<'a> {
    title: &'a str,
    meta: &'a str,
    priority: TaskPriority,
    priority_label: &'a str,
}

struct TabPillView {
    label: &'static str,
    active: bool,
}

// -- Per-tab templates --

#[derive(Template)]
#[template(path = "card_log.html")]
struct CardLogTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    log_entries: Vec<LogEntryView<'a>>,
}

#[derive(Template)]
#[template(path = "card_skills.html")]
struct CardSkillsTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    skills: Vec<SkillView<'a>>,
}

#[derive(Template)]
#[template(path = "card_tasks.html")]
struct CardTasksTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
    tasks: Vec<TaskView<'a>>,
}

#[derive(Template)]
#[template(path = "card_machine.html")]
struct CardMachineTemplate<'a> {
    width: u32,
    height: u32,
    glyph: &'a str,
    name: &'a str,
    status_label: &'a str,
    status_color: &'a str,
    status_bg: &'a str,
}

#[derive(Template)]
#[template(path = "tab_pills.html")]
struct TabPillsTemplate {
    tabs: Vec<TabPillView>,
}

fn status_info(status: AipeStatus) -> (&'static str, &'static str, &'static str) {
    match status {
        AipeStatus::Idle => ("idle", "#6B6560", "rgba(107, 101, 96, 0.08)"),
        AipeStatus::Active => ("active", "#4A8", "rgba(68, 170, 136, 0.12)"),
        AipeStatus::Waiting => ("waiting", "#C87C2A", "rgba(200, 124, 42, 0.12)"),
        AipeStatus::Error => ("error", "#C44", "rgba(204, 68, 68, 0.12)"),
    }
}

fn card_html(panel: &PanelState, cell: &AipeCell, tab: PanelTab, card_w: u32, card_h: u32) -> String {
    let (status_label, status_color, status_bg) = status_info(cell.status);
    let glyph = &cell.glyph;
    let name = &cell.name;
    let width = card_w;
    let height = card_h;

    match tab {
        PanelTab::Conversation => {
            let log_entries: Vec<LogEntryView> = panel
                .log_entries
                .iter()
                .map(|e| LogEntryView {
                    source: &e.source,
                    text: &e.text,
                    kind: e.kind,
                })
                .collect();
            CardLogTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                log_entries,
            }
            .render()
            .expect("card_log template render failed")
        }
        PanelTab::Skills => {
            let skills: Vec<SkillView> = panel
                .skills
                .iter()
                .map(|s| SkillView {
                    icon: &s.icon,
                    name: &s.name,
                    desc: &s.desc,
                    active: s.active,
                })
                .collect();
            CardSkillsTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                skills,
            }
            .render()
            .expect("card_skills template render failed")
        }
        PanelTab::Tasks => {
            let tasks: Vec<TaskView> = panel
                .tasks
                .iter()
                .map(|t| TaskView {
                    title: &t.title,
                    meta: &t.meta,
                    priority: t.priority,
                    priority_label: t.priority.label(),
                })
                .collect();
            CardTasksTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
                tasks,
            }
            .render()
            .expect("card_tasks template render failed")
        }
        PanelTab::Machine => {
            CardMachineTemplate {
                width,
                height,
                glyph,
                name,
                status_label,
                status_color,
                status_bg,
            }
            .render()
            .expect("card_machine template render failed")
        }
    }
}

fn pills_html(active: PanelTab) -> String {
    let tabs: Vec<TabPillView> = PanelTab::all()
        .iter()
        .map(|&tab| TabPillView {
            label: tab.label(),
            active: tab == active,
        })
        .collect();
    TabPillsTemplate { tabs }
        .render()
        .expect("tab_pills template render failed")
}

// ── Sync card textures (Blitz render) ───────────────────────────────────────

#[derive(SystemParam)]
pub(super) struct CardRenderer<'w, 's> {
    render_state: ResMut<'w, CardRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    pills_img: Query<'w, 's, &'static mut ImageNode, With<TabPillsImage>>,
    windows: Query<'w, 's, &'static Window>,
}

pub(super) fn sync_card_renders(
    mut panel: ResMut<PanelState>,
    mut active_height: ResMut<ActiveCardHeight>,
    cells: Query<(&AipeCell, &InSpace)>,
    _spaces: Query<&Space>,
    mut renderer: CardRenderer,
    time: Res<Time>,
) {
    let Some(cell_entity) = panel.showing else {
        return;
    };
    if panel.open_t < 0.001 {
        return;
    }

    // Tick the debounce cooldown.
    if panel.render_cooldown > 0.0 {
        panel.render_cooldown -= time.delta_secs();
    }

    // Check if anything needs rendering.
    let any_dirty = panel.dirty_tabs.iter().any(|&d| d) || panel.dirty_pills;
    if !any_dirty && !panel.is_changed() {
        return;
    }

    if panel.render_cooldown > 0.0 {
        return;
    }

    let Ok((cell, _)) = cells.get(cell_entity) else {
        return;
    };

    let (scale, win_w, win_h) = renderer
        .windows
        .single()
        .map(|w| (w.scale_factor(), w.resolution.width() as u32, w.resolution.height() as u32))
        .unwrap_or((1.0, 800, 600));
    let (card_w, card_h) = card_dimensions(win_w, win_h);

    active_height.0 = card_h;

    // Render dirty cards.
    for i in 0..TAB_COUNT {
        if !panel.dirty_tabs[i] {
            continue;
        }
        panel.dirty_tabs[i] = false;

        let tab = match PanelTab::from_index(i) {
            Some(t) => t,
            None => continue,
        };

        let html = card_html(&panel, cell, tab, card_w, card_h);
        let channel = CARD_CHANNEL_BASE + i as u8;

        let handle = renderer.blitz.request_render_ch(
            html,
            card_w,
            card_h,
            scale,
            &mut renderer.images,
            renderer.render_state.card_handles[i].as_ref(),
            channel,
        );
        renderer.render_state.card_handles[i] = Some(handle.clone());

        // Update the 3D card's material texture.
        if let Some(mat_handle) = &renderer.render_state.card_materials[i] {
            if let Some(mat) = renderer.materials.get_mut(mat_handle) {
                mat.base_color_texture = Some(handle.clone());
            }
        }
    }

    // Render pills if dirty.
    if panel.dirty_pills {
        panel.dirty_pills = false;

        let html = pills_html(panel.active_tab);
        let handle = renderer.blitz.request_render_ch(
            html,
            card_w,
            PILLS_HEIGHT,
            scale,
            &mut renderer.images,
            renderer.render_state.pills_handle.as_ref(),
            PILLS_CHANNEL,
        );
        renderer.render_state.pills_handle = Some(handle.clone());

        for mut img_node in renderer.pills_img.iter_mut() {
            img_node.image = handle.clone();
        }
    }

    panel.render_cooldown = RENDER_DEBOUNCE_SECS;
}
