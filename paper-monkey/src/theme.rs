use bevy::prelude::*;

// ── Canvas ──────────────────────────────────────────────────────────────────
pub const CANVAS_BG: Color = Color::srgb(0.961, 0.945, 0.925); // #F5F1EC

// ── Text ────────────────────────────────────────────────────────────────────
pub const TEXT_PRIMARY: Color = Color::srgb(0.102, 0.090, 0.078); // #1A1714
pub const TEXT_SECONDARY: Color = Color::srgb(0.420, 0.396, 0.376); // #6B6560

// ── Focus & interaction ─────────────────────────────────────────────────────
pub const FOCUS_RING: Color = Color::srgb(0.784, 0.486, 0.165); // #C87C2A

// ── Shadows ─────────────────────────────────────────────────────────────────
pub const SHADOW_WARM: Color = Color::srgba(0.235, 0.157, 0.078, 0.15);

// ── Aipe status ring colors ─────────────────────────────────────────────────
pub const AIPE_IDLE: Color = Color::srgb(0.541, 0.620, 0.545); // #8A9E8B sage
pub const AIPE_ACTIVE: Color = Color::srgb(0.784, 0.486, 0.165); // #C87C2A amber
pub const AIPE_WAITING: Color = Color::srgb(0.478, 0.608, 0.710); // #7A9BB5 dusty blue
pub const AIPE_ERROR: Color = Color::srgb(0.710, 0.353, 0.290); // #B55A4A muted red

// ── Wires ───────────────────────────────────────────────────────────────────
pub const WIRE_COLOR: Color = Color::srgb(0.608, 0.580, 0.557); // #9B948E

// ── Zone tints (8 preset muted card-stock colors) ───────────────────────────
pub const ZONE_TINTS: [Color; 8] = [
    Color::srgb(0.953, 0.933, 0.882), // 0 Cream
    Color::srgb(0.878, 0.867, 0.851), // 1 Warm gray
    Color::srgb(0.847, 0.898, 0.929), // 2 Dusty blue
    Color::srgb(0.871, 0.918, 0.878), // 3 Sage
    Color::srgb(0.933, 0.890, 0.871), // 4 Peach
    Color::srgb(0.910, 0.878, 0.929), // 5 Lavender
    Color::srgb(0.933, 0.918, 0.847), // 6 Straw
    Color::srgb(0.878, 0.902, 0.871), // 7 Mint
];

/// Return a zone tint by index (wraps around).
pub fn zone_tint(index: usize) -> Color {
    ZONE_TINTS[index % ZONE_TINTS.len()]
}

/// Darken a color by mixing it toward black. `amount` in 0.0..1.0.
pub fn darken(color: Color, amount: f32) -> Color {
    let Srgba {
        red,
        green,
        blue,
        alpha,
    } = color.to_srgba();
    Color::srgba(
        red * (1.0 - amount),
        green * (1.0 - amount),
        blue * (1.0 - amount),
        alpha,
    )
}

/// Lighten a color by mixing it toward white. `amount` in 0.0..1.0.
pub fn lighten(color: Color, amount: f32) -> Color {
    let Srgba {
        red,
        green,
        blue,
        alpha,
    } = color.to_srgba();
    Color::srgba(
        red + (1.0 - red) * amount,
        green + (1.0 - green) * amount,
        blue + (1.0 - blue) * amount,
        alpha,
    )
}

// ── Geometry constants ──────────────────────────────────────────────────────

/// Radius (circumradius) of an individual aipe hex cell.
pub const HEX_CELL_RADIUS: f32 = 36.0;

/// Gap between aipe cells inside a zone.
pub const HEX_CELL_GAP: f32 = 6.0;

/// Extra padding between the outermost cells and the zone border.
pub const ZONE_PADDING: f32 = 40.0;

/// Thickness of the zone border ring (visual only — rendered as two overlapping hexagons).
pub const ZONE_BORDER_THICKNESS: f32 = 3.0;

/// Thickness of the aipe cell status ring.
pub const CELL_RING_THICKNESS: f32 = 3.0;

/// Shadow offset (x, y) for the papercraft depth effect.
pub const SHADOW_OFFSET: Vec2 = Vec2::new(5.0, -5.0);

/// Background hex grid cell radius.
pub const GRID_HEX_RADIUS: f32 = 90.0;

/// Very faint grid line color.
pub const GRID_COLOR: Color = Color::srgba(0.0, 0.0, 0.0, 0.045);

// ── Camera ──────────────────────────────────────────────────────────────────

/// Canvas pan speed in pixels per second.
pub const PAN_SPEED: f32 = 600.0;

/// Rotation to apply to Bevy's default pointy-top `RegularPolygon` meshes
/// to make them flat-top (30° = π/6).
pub const FLAT_TOP_ROTATION: f32 = std::f32::consts::FRAC_PI_6;

// ── Z-layers (back → front) ────────────────────────────────────────────────
pub const Z_GRID: f32 = 0.0;
pub const Z_ZONE_SHADOW: f32 = 1.0;
pub const Z_ZONE_BORDER: f32 = 2.0;
pub const Z_ZONE_FILL: f32 = 3.0;
pub const Z_ZONE_LABEL: f32 = 4.0;
pub const Z_CELL_SHADOW: f32 = 5.0;
pub const Z_CELL_RING: f32 = 6.0;
pub const Z_CELL_FILL: f32 = 7.0;
pub const Z_CELL_LABEL: f32 = 8.0;
pub const Z_FOCUS_RING: f32 = 9.0;
pub const Z_OVERLAY: f32 = 50.0;
pub const Z_COMMAND_BAR: f32 = 100.0;
