use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::ui::command_bar::CommandBarState;
use crate::ui::panel::PanelState;
use crate::world::space::SpacePlacement;
use crate::world::wire::WireModeState;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct InputFocusPlugin;

impl Plugin for InputFocusPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(InputFocus::default())
            .add_systems(First, compute_input_focus);
    }
}

// ── Resource ────────────────────────────────────────────────────────────────

/// Determines which UI layer currently owns keyboard input.
///
/// Computed once per frame in `First` so all input systems in `Update`
/// can cheaply check which layer is active instead of doing ad-hoc
/// cross-resource guards.
#[derive(Resource, Default)]
pub struct InputFocus {
    pub layer: InputLayer,
}

/// Active input layer — only one is active at a time.
///
/// Priority from highest to lowest:
///   CommandBar > Placement > WireMode > PanelInput > PanelNav > Navigation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputLayer {
    /// Normal navigation: globe, home, space, cell levels.
    #[default]
    Navigation,
    /// Panel is open, text input not focused.
    /// Tab/Shift+Tab/numbers switch tabs, Enter focuses input, Esc closes panel.
    PanelNav,
    /// Panel text input is focused — captures all keys.
    /// Esc unfocuses back to PanelNav.
    PanelInput,
    /// Wire mode is active.
    WireMode,
    /// Space placement mode is active.
    Placement,
    /// Command bar is open — top-level text input.
    CommandBar,
}

// ── Compute system ──────────────────────────────────────────────────────────

fn compute_input_focus(
    nav: Res<NavState>,
    command_bar: Res<CommandBarState>,
    wire_mode: Res<WireModeState>,
    placement: Res<SpacePlacement>,
    panel: Res<PanelState>,
    mut focus: ResMut<InputFocus>,
) {
    focus.layer = if command_bar.open {
        InputLayer::CommandBar
    } else if placement.active {
        InputLayer::Placement
    } else if wire_mode.active {
        InputLayer::WireMode
    } else if nav.level == NavLevel::Panel {
        if panel.input_focused {
            InputLayer::PanelInput
        } else {
            InputLayer::PanelNav
        }
    } else {
        InputLayer::Navigation
    };
}
