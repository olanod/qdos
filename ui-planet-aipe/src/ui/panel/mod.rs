mod input;
mod render;
mod state;

use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};

pub use input::{panel_nav_input, panel_text_input};
pub use state::*;

use render::{PanelRenderState, panel_slide_animation, spawn_panel_ui, sync_panel_ui};
use state::DEFAULT_INPUT;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct PanelPlugin;

impl Plugin for PanelPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PanelState::default())
            .insert_resource(PanelRenderState::default())
            .add_systems(Startup, spawn_panel_ui)
            .add_systems(
                Update,
                (
                    panel_lifecycle,
                    panel_nav_input,
                    panel_text_input,
                    panel_slide_animation,
                    sync_panel_ui,
                )
                    .chain(),
            );
    }
}

// ── Lifecycle: open/close panel based on nav level ──────────────────────────

pub fn panel_lifecycle(nav: Res<NavState>, mut panel: ResMut<PanelState>) {
    match nav.level {
        NavLevel::Panel => {
            let cell_entity = nav.focused_cell;
            if panel.showing != cell_entity {
                panel.showing = cell_entity;
                panel.slide_target = 1.0;
                panel.active_tab = PanelTab::Conversation;
                panel.input = DEFAULT_INPUT.to_string();
                panel.input_focused = false;
                panel.dirty = true;

                panel.log_entries.clear();
                panel.skills.clear();
                panel.tasks.clear();
                // Data populated by sync systems (handle_log_data, etc.)
            }
        }
        _ => {
            if panel.showing.is_some() && panel.slide_target != 0.0 {
                panel.slide_target = 0.0;
                panel.input_focused = false;
            }
            if panel.slide_t <= 0.001 {
                panel.showing = None;
            }
        }
    }
}
