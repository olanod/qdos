//! Font loading and shared font handles.

use bevy::prelude::*;

// ── Plugin ──────────────────────────────────────────────────────────────────

pub struct FontsPlugin;

impl Plugin for FontsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreStartup, load_fonts);
    }
}

// ── Resource ────────────────────────────────────────────────────────────────

/// Shared font handles available to all systems that spawn text.
#[derive(Resource)]
pub struct AppFonts {
    /// Handwritten/sketch style for 3D labels (Architects Daughter).
    pub label: Handle<Font>,
    /// Monospace for UI elements (JetBrains Mono).
    pub mono: Handle<Font>,
    /// Icon font (Phosphor Icons).
    pub icons: Handle<Font>,
}

// ── System ──────────────────────────────────────────────────────────────────

fn load_fonts(mut commands: Commands, asset_server: Res<AssetServer>) {
    commands.insert_resource(AppFonts {
        label: asset_server.load("fonts/architects_daughter.ttf"),
        mono: asset_server.load("fonts/jetbrains_mono.ttf"),
        icons: asset_server.load("fonts/phosphor.ttf"),
    });
}
