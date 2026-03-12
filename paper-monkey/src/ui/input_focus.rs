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

pub fn compute_input_focus(
    nav: Res<NavState>,
    command_bar: Option<Res<CommandBarState>>,
    wire_mode: Option<Res<WireModeState>>,
    placement: Option<Res<SpacePlacement>>,
    panel: Option<Res<PanelState>>,
    mut focus: ResMut<InputFocus>,
) {
    let cb_open = command_bar.is_some_and(|cb| cb.open);
    let placement_active = placement.is_some_and(|p| p.active);
    let wire_active = wire_mode.is_some_and(|w| w.active);

    focus.layer = if cb_open {
        InputLayer::CommandBar
    } else if placement_active {
        InputLayer::Placement
    } else if wire_active {
        InputLayer::WireMode
    } else if nav.level == NavLevel::Panel {
        if panel.is_some_and(|p| p.input_focused) {
            InputLayer::PanelInput
        } else {
            InputLayer::PanelNav
        }
    } else {
        InputLayer::Navigation
    };
}
