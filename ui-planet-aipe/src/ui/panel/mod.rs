mod input;
mod render;
mod state;

use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};

pub use input::panel_nav_input;
pub use state::*;

use render::{ActiveCardHeight, CardRenderState, card_stack_animation, spawn_card_stack, sync_card_renders};

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct PanelPlugin;

impl Plugin for PanelPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PanelState::default())
            .insert_resource(CardRenderState::default())
            .insert_resource(ActiveCardHeight(260))
            .add_systems(Startup, spawn_card_stack)
            .add_systems(
                Update,
                (
                    panel_lifecycle,
                    panel_nav_input,
                    card_stack_animation,
                    sync_card_renders,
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
                panel.open_target = 1.0;
                panel.active_tab = PanelTab::Conversation;
                panel.mark_all_dirty();

                panel.log_entries.clear();
                panel.skills.clear();
                panel.tasks.clear();
                // Data populated by sync systems (handle_log_data, etc.)
            }
        }
        _ => {
            if panel.showing.is_some() && panel.open_target != 0.0 {
                panel.open_target = 0.0;
            }
            if panel.open_t <= 0.001 {
                panel.showing = None;
            }
        }
    }
}
