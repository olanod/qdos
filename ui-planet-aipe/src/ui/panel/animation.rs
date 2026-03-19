//! 3D card stack animation — spawn, spring interpolation, camera positioning.

use bevy::camera::ClearColorConfig;
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::ui::layout::{PILLS_HEIGHT, UI_MAX_WIDTH, UiLayout};

use super::render::CardRenderState;
use super::state::*;

// ── Card animation constants ────────────────────────────────────────────────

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
/// Render layer for card quads — separate from the main scene.
pub(super) const CARD_RENDER_LAYER: usize = 1;

// ── Components ──────────────────────────────────────────────────────────────

#[derive(Component)]
pub(super) struct Card3d {
    pub tab_index: usize,
    pub offset: Vec3,
    pub alpha: f32,
    pub tilt: f32,
    pub target_offset: Vec3,
    pub target_alpha: f32,
    pub target_tilt: f32,
}

/// Marker for the overlay camera that renders cards without tonemapping.
#[derive(Component)]
pub(super) struct CardCamera;

/// Tab pills 2D overlay root.
#[derive(Component)]
pub(super) struct TabPillsRoot;

/// Tab pills image node.
#[derive(Component)]
pub(super) struct TabPillsImage;

// ── Spawn ───────────────────────────────────────────────────────────────────

pub(super) fn spawn_card_stack(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut render_state: ResMut<CardRenderState>,
) {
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
            vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        )
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    let quad_handle = meshes.add(quad);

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
            scaling_mode: bevy::camera::ScalingMode::WindowSize,
            ..OrthographicProjection::default_3d()
        }),
        Transform::from_xyz(0.0, 0.0, 50.0).looking_at(Vec3::ZERO, Vec3::Y),
        Tonemapping::None,
        RenderLayers::layer(CARD_RENDER_LAYER),
        CardCamera,
    ));

    // Tab pills row — 2D UI overlay.
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(0.0),
                left: Val::Px(0.0),
                width: Val::Px(UI_MAX_WIDTH as f32),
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

// ── Animation system ────────────────────────────────────────────────────────

pub(super) fn card_stack_animation(
    time: Res<Time>,
    mut panel: ResMut<PanelState>,
    layout: Res<UiLayout>,
    mut cards: Query<(&mut Card3d, &mut Transform, &mut Visibility), Without<CardCamera>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    render_state: Res<CardRenderState>,
    mut card_camera_q: Query<
        (&mut Transform, &mut Projection),
        (With<CardCamera>, Without<Card3d>),
    >,
    mut pills_root: Query<(&mut Node, &mut Visibility), (With<TabPillsRoot>, Without<Card3d>)>,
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

    let window_w = layout.window_width as f32;
    let window_h = layout.window_height as f32;
    let card_w = layout.width as f32;
    let card_h = layout.card_height as f32;

    // Position orthographic camera centered on viewport.
    if let Ok((mut cam_tf, _)) = card_camera_q.single_mut() {
        cam_tf.translation = Vec3::new(window_w * 0.5, window_h * 0.5, 50.0);
        cam_tf.rotation = Quat::IDENTITY;
    }

    // Card center position: centered horizontally, above command bar + pills.
    let base_x = window_w * 0.5;
    let base_y = layout.cards_bottom + card_h * 0.5;

    for (mut card, mut tf, mut vis) in cards.iter_mut() {
        let depth = if card.tab_index == active_idx {
            0
        } else {
            let d = (card.tab_index as i32 - active_idx as i32).unsigned_abs() as usize;
            d.min(TAB_COUNT - d)
        };

        let depth_f = depth as f32;

        card.target_offset = Vec3::new(
            base_x + depth_f * CARD_PEEK_X,
            base_y - depth_f * CARD_PEEK_Y,
            -depth_f * CARD_Z_STEP,
        );
        card.target_alpha = CARD_DEPTH_ALPHA[depth.min(TAB_COUNT - 1)] * panel.open_t;
        card.target_tilt = depth_f * CARD_TILT_STEP;

        let speed = CARD_ANIM_SPEED * dt;
        let offset_delta = (card.target_offset - card.offset) * speed;
        let alpha_delta = (card.target_alpha - card.alpha) * speed;
        let tilt_delta = (card.target_tilt - card.tilt) * speed;
        card.offset += offset_delta;
        card.alpha += alpha_delta;
        card.tilt += tilt_delta;

        let card_rot = Quat::from_rotation_x(-card.tilt);
        let s = panel.open_t;
        tf.translation = card.offset;
        tf.rotation = card_rot;
        tf.scale = Vec3::new(card_w * s, card_h * s, 1.0);

        *vis = if card.alpha > 0.001 {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };

        if let Some(mat_handle) = &render_state.card_materials[card.tab_index] {
            if let Some(mat) = materials.get_mut(mat_handle) {
                let a = card.alpha;
                mat.base_color = Color::srgba(a, a, a, a);
            }
        }
    }

    // Position pills just above the command bar.
    for (mut node, mut vis) in pills_root.iter_mut() {
        *vis = if is_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        node.left = Val::Px(layout.center_left);
        node.bottom = Val::Px(layout.pills_bottom);
        node.width = Val::Px(layout.width as f32);
    }
}
