//! Panel input handling — nav-level tab switching and close.

use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::ui::input_focus::{InputFocus, InputLayer};

use super::state::*;

// ── Panel nav input (PanelNav layer) ────────────────────────────────────────

pub fn panel_nav_input(
    focus: Res<InputFocus>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<PanelState>,
    mut nav: ResMut<NavState>,
) {
    if focus.layer != InputLayer::PanelNav {
        return;
    }

    // Tab / Shift+Tab: cycle tabs.
    if keyboard.just_pressed(KeyCode::Tab) {
        let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);
        let old = panel.active_tab;
        panel.active_tab = if shift {
            panel.active_tab.prev()
        } else {
            panel.active_tab.next()
        };
        // Mark both old and new tabs dirty, plus pills.
        if let Some(idx) = old.index() {
            panel.dirty_tabs[idx] = true;
        }
        if let Some(idx) = panel.active_tab.index() {
            panel.dirty_tabs[idx] = true;
        }
        panel.dirty_pills = true;
    }

    // Number keys 1-4: jump to tab.
    let tab_keys = [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit2, 1),
        (KeyCode::Digit3, 2),
        (KeyCode::Digit4, 3),
    ];
    for (key, idx) in tab_keys {
        if keyboard.just_pressed(key) {
            if let Some(tab) = PanelTab::from_index(idx) {
                if tab != panel.active_tab {
                    if let Some(old_idx) = panel.active_tab.index() {
                        panel.dirty_tabs[old_idx] = true;
                    }
                    panel.active_tab = tab;
                    panel.dirty_tabs[idx] = true;
                    panel.dirty_pills = true;
                }
            }
        }
    }

    // Escape: close panel (drop to Space level).
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Space;
    }
}
