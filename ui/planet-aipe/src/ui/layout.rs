//! Centralized UI layout constants and per-frame layout resource.
//!
//! All UI elements (command bar, panel cards, tab pills) derive their
//! dimensions and positions from `UiLayout`, which is recomputed each
//! frame from the window size.

use bevy::prelude::*;

// ── Constants ───────────────────────────────────────────────────────────────

/// Maximum width for the command bar and panel cards.
pub const UI_MAX_WIDTH: u32 = 500;
/// Height of the command bar input row (excluding suggestions).
pub const BAR_HEIGHT: u32 = 44;
/// Vertical gap between bottom of window and command bar.
pub const BAR_BOTTOM_PAD: u32 = 16;
/// Gap between command bar top and tab pills bottom.
pub const BAR_PILLS_GAP: u32 = 4;
/// Height of the tab pills row.
pub const PILLS_HEIGHT: u32 = 28;
/// Height of a single suggestion row in the command bar.
pub const SUGGESTION_ROW_HEIGHT: u32 = 32;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct UiLayoutPlugin;

impl Plugin for UiLayoutPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(UiLayout::default())
            .add_systems(PreUpdate, update_ui_layout);
    }
}

// ── Resource ────────────────────────────────────────────────────────────────

/// Per-frame UI dimensions derived from window size.
#[derive(Resource)]
pub struct UiLayout {
    /// Effective width for bar and cards: min(UI_MAX_WIDTH, window_width - 32).
    pub width: u32,
    /// Card height: (window_height / 4).clamp(160, 420).
    pub card_height: u32,
    /// Window width in logical pixels.
    pub window_width: u32,
    /// Window height in logical pixels.
    pub window_height: u32,
    /// Display scale factor.
    pub scale_factor: f32,
    /// Left offset for centering the bar/cards.
    pub center_left: f32,
    /// Bottom edge of the tab pills row (above command bar).
    pub pills_bottom: f32,
    /// Bottom edge of the card stack (above pills).
    pub cards_bottom: f32,
}

impl Default for UiLayout {
    fn default() -> Self {
        Self::from_window(800, 600, 1.0)
    }
}

impl UiLayout {
    pub fn from_window(window_width: u32, window_height: u32, scale_factor: f32) -> Self {
        let width = UI_MAX_WIDTH.min(window_width.saturating_sub(32));
        let card_height = (window_height / 4).clamp(160, 420);
        let center_left = ((window_width.saturating_sub(width)) / 2) as f32;
        let pills_bottom = (BAR_HEIGHT + BAR_BOTTOM_PAD + BAR_PILLS_GAP) as f32;
        let cards_bottom = pills_bottom + PILLS_HEIGHT as f32;

        Self {
            width,
            card_height,
            window_width,
            window_height,
            scale_factor,
            center_left,
            pills_bottom,
            cards_bottom,
        }
    }
}

fn update_ui_layout(mut layout: ResMut<UiLayout>, windows: Query<&Window>) {
    let Ok(window) = windows.single() else {
        return;
    };
    let w = window.resolution.width() as u32;
    let h = window.resolution.height() as u32;
    let s = window.scale_factor();

    if layout.window_width != w || layout.window_height != h || layout.scale_factor != s {
        *layout = UiLayout::from_window(w, h, s);
    }
}
