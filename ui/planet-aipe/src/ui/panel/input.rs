//! Panel input handling — nav-level tab switching, aipe cycling, and close.

use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::{AipeCell, InSpace};

use super::state::*;

// ── Panel nav input (PanelNav layer) ────────────────────────────────────────

pub fn panel_nav_input(
    focus: Res<InputFocus>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<PanelState>,
    mut nav: ResMut<NavState>,
    cells: Query<(Entity, &InSpace), With<AipeCell>>,
) {
    if focus.layer != InputLayer::PanelNav {
        return;
    }

    // N / E (Colemak-DH: physical J/K) cycle tabs. Tab / Shift+Tab also works.
    let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);
    let tab_pressed = keyboard.just_pressed(KeyCode::Tab);
    let cycle_tab = if keyboard.just_pressed(KeyCode::KeyJ) || (tab_pressed && !shift) {
        Some(false) // forward
    } else if keyboard.just_pressed(KeyCode::KeyK) || (tab_pressed && shift) {
        Some(true) // backward
    } else {
        None
    };

    if let Some(reverse) = cycle_tab {
        let old = panel.active_tab;
        panel.active_tab = if reverse {
            panel.active_tab.prev()
        } else {
            panel.active_tab.next()
        };
        if let Some(idx) = old.index() {
            panel.dirty_tabs[idx] = true;
        }
        if let Some(idx) = panel.active_tab.index() {
            panel.dirty_tabs[idx] = true;
        }
        panel.dirty_pills = true;
    }

    // M / I (Colemak-DH: physical H/L): cycle to prev/next aipe.
    if keyboard.just_pressed(KeyCode::KeyH) || keyboard.just_pressed(KeyCode::KeyL) {
        let reverse = keyboard.just_pressed(KeyCode::KeyH);
        if let Some(space_e) = nav.focused_space {
            let mut siblings: Vec<Entity> = cells
                .iter()
                .filter(|(_, in_s)| in_s.0 == space_e)
                .map(|(e, _)| e)
                .collect();
            siblings.sort();
            if siblings.len() > 1 {
                let cur_pos = nav
                    .focused_cell
                    .and_then(|c| siblings.iter().position(|e| *e == c));
                let next = match (cur_pos, reverse) {
                    (Some(pos), false) => (pos + 1) % siblings.len(),
                    (Some(0), true) | (None, true) => siblings.len() - 1,
                    (Some(pos), true) => pos - 1,
                    (None, false) => 0,
                };
                nav.focused_cell = Some(siblings[next]);
                panel.mark_all_dirty();
            }
        }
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
