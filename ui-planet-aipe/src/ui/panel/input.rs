//! Panel input handling — nav-level and text-level.

use bevy::input::ButtonState;
use bevy::input::keyboard::Key;
use bevy::prelude::*;

use crate::backend::{Backend, Cmd};
use crate::navigation::{NavLevel, NavState};
use crate::ui::input_focus::{InputFocus, InputLayer};
use crate::world::space::ApiAipeId;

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
        panel.active_tab = if shift {
            panel.active_tab.prev()
        } else {
            panel.active_tab.next()
        };
        panel.dirty = true;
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
                panel.active_tab = tab;
                panel.dirty = true;
            }
        }
    }

    // Enter: focus the text input (Conversation tab only).
    if keyboard.just_pressed(KeyCode::Enter) && panel.active_tab == PanelTab::Conversation {
        panel.input_focused = true;
        panel.dirty = true;
    }

    // Escape: close panel (drop to Space level).
    if keyboard.just_pressed(KeyCode::Escape) {
        nav.level = NavLevel::Space;
    }
}

// ── Panel text input (PanelInput layer) ─────────────────────────────────────

pub fn panel_text_input(
    focus: Res<InputFocus>,
    mut events: MessageReader<bevy::input::keyboard::KeyboardInput>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut panel: ResMut<PanelState>,
    backend: Option<Res<Backend>>,
    aipe_ids: Query<&ApiAipeId>,
) {
    if focus.layer != InputLayer::PanelInput {
        events.clear();
        return;
    }

    // Resolve the focused aipe's API ID for exec commands.
    let aipe_id = panel
        .showing
        .and_then(|e| aipe_ids.get(e).ok())
        .map(|id| qdos_system_api::AipeId(id.0));

    for event in events.read() {
        if event.state != ButtonState::Pressed {
            continue;
        }

        let shift = keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight);

        match &event.logical_key {
            // Escape: unfocus text input -> back to PanelNav.
            Key::Escape => {
                panel.input_focused = false;
                panel.dirty = true;
            }

            // Shift+Enter: always submit (auto-closing quotes if needed).
            Key::Enter if shift => {
                submit_input(&mut panel, &backend, aipe_id);
            }

            // Enter: submit if input is "complete" (no open quotes),
            // otherwise add a newline for multiline editing.
            Key::Enter => {
                if has_open_quote(&panel.input) {
                    panel.input.push('\n');
                    panel.dirty = true;
                } else {
                    submit_input(&mut panel, &backend, aipe_id);
                }
            }

            Key::Character(c) => {
                panel.input.push_str(c.as_str());
                panel.dirty = true;
            }
            Key::Space => {
                panel.input.push(' ');
                panel.dirty = true;
            }
            Key::Backspace => {
                if !panel.input.is_empty() {
                    panel.input.pop();
                    panel.dirty = true;
                }
            }

            _ => {}
        }
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn submit_input(
    panel: &mut PanelState,
    backend: &Option<Res<Backend>>,
    aipe_id: Option<qdos_system_api::AipeId>,
) {
    let trimmed = panel.input.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    let script = auto_close_quotes(&trimmed);

    panel.log_entries.push(LogEntry {
        source: "usr".into(),
        text: script.clone(),
        kind: LogKind::Normal,
    });

    if let Some(backend) = backend {
        if let Some(aipe) = aipe_id {
            backend.send(Cmd::Exec {
                aipe,
                script: script.clone(),
            });
            panel.log_entries.push(LogEntry {
                source: "sys".into(),
                text: "queued".into(),
                kind: LogKind::System,
            });
            panel.refresh_backend = true;
        }
    } else {
        panel.log_entries.push(LogEntry {
            source: "sys".into(),
            text: "no backend connected".into(),
            kind: LogKind::Error,
        });
    }

    panel.input = DEFAULT_INPUT.to_string();
    panel.dirty = true;
}

/// If the input has an unclosed quote, append the matching close token.
fn auto_close_quotes(input: &str) -> String {
    let mut result = input.to_string();
    // Keep closing until balanced (handles nested-ish cases).
    for _ in 0..8 {
        match find_open_quote(&result) {
            None => break,
            Some(OpenQuote::RawString) => result.push_str("'#"),
            Some(OpenQuote::Single) => result.push('\''),
            Some(OpenQuote::Double) => result.push('"'),
            Some(OpenQuote::Backtick) => result.push('`'),
        }
    }
    result
}
