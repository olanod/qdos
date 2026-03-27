//! Blitz texture sync — submits dirty cards/pills to the Blitz render pipeline.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::ui::blitz_render;
use crate::ui::layout::{PILLS_HEIGHT, UiLayout};
use crate::world::space::{AipeCell, InSpace};

use super::animation::TabPillsImage;
use super::state::*;
use super::template::{card_html, pills_html};

// ── Render state ────────────────────────────────────────────────────────────

#[derive(Resource, Default)]
pub(super) struct CardRenderState {
    pub card_handles: [Option<Handle<Image>>; TAB_COUNT],
    pub card_materials: [Option<Handle<StandardMaterial>>; TAB_COUNT],
    pub pills_handle: Option<Handle<Image>>,
}

// ── System param ────────────────────────────────────────────────────────────

#[derive(SystemParam)]
pub(super) struct CardRenderer<'w, 's> {
    render_state: ResMut<'w, CardRenderState>,
    images: ResMut<'w, Assets<Image>>,
    blitz: ResMut<'w, blitz_render::BlitzAsync>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    pills_img: Query<'w, 's, &'static mut ImageNode, With<TabPillsImage>>,
}

// ── System ──────────────────────────────────────────────────────────────────

pub(super) fn sync_card_renders(
    mut panel: ResMut<PanelState>,
    layout: Res<UiLayout>,
    cells: Query<(&AipeCell, &InSpace)>,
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

    // Re-render all cards when the layout changes (e.g. window resize).
    if layout.is_changed() {
        panel.mark_all_dirty();
    }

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

    let card_w = layout.width;
    let card_h = layout.card_height;
    let scale = layout.scale_factor;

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

        if let Some(mat_handle) = &renderer.render_state.card_materials[i] {
            if let Some(mat) = renderer.materials.get_mut(mat_handle) {
                mat.base_color_texture = Some(handle.clone());
            }
        }
    }

    // Render pills if dirty.
    if panel.dirty_pills {
        panel.dirty_pills = false;

        let html = pills_html(panel.active_tab, card_w);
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
