use bevy::prelude::*;

// ── Canvas ──────────────────────────────────────────────────────────────────
/// Warm off-white matching plan §2.3 — `#F5F1EC`.
pub const CANVAS_BG: Color = Color::srgb(0.961, 0.945, 0.925);

// ── Text ────────────────────────────────────────────────────────────────────
pub const TEXT_PRIMARY: Color = Color::srgb(0.102, 0.090, 0.078); // #1A1714
pub const TEXT_SECONDARY: Color = Color::srgb(0.420, 0.396, 0.376); // #6B6560

// ── Focus & interaction ─────────────────────────────────────────────────────
pub const FOCUS_RING: Color = Color::srgb(0.784, 0.486, 0.165); // #C87C2A

// ── Aipe status ring colors ─────────────────────────────────────────────────
pub const AIPE_IDLE: Color = Color::srgb(0.541, 0.620, 0.545); // #8A9E8B sage
pub const AIPE_ACTIVE: Color = Color::srgb(0.784, 0.486, 0.165); // #C87C2A amber
pub const AIPE_WAITING: Color = Color::srgb(0.478, 0.608, 0.710); // #7A9BB5 dusty blue
pub const AIPE_ERROR: Color = Color::srgb(0.710, 0.353, 0.290); // #B55A4A muted red

// ── Space tints (8 preset muted card-stock colors) ───────────────────────────
//
// Space fills should read as *almost white* — the faintest whisper of a
// tint, like high-quality stationery paper.  The border is darkened from
// these, providing the only real colour cue.
pub const SPACE_TINTS: [Color; 8] = [
    Color::srgb(0.994, 0.990, 0.980), // 0 Cream — near-white warm
    Color::srgb(0.985, 0.983, 0.978), // 1 Warm gray — barely warm
    Color::srgb(0.975, 0.985, 0.994), // 2 Dusty blue — ghost of blue
    Color::srgb(0.980, 0.992, 0.984), // 3 Sage — ghost of green
    Color::srgb(0.994, 0.984, 0.980), // 4 Peach — ghost of blush
    Color::srgb(0.988, 0.982, 0.994), // 5 Lavender — ghost of violet
    Color::srgb(0.994, 0.990, 0.975), // 6 Straw — ghost of ivory
    Color::srgb(0.982, 0.990, 0.980), // 7 Mint — ghost of green
];

/// Saturated border colours — coloured cardstock edges that pop against the
/// near-white space fills.  Muted enough for papercraft, vivid enough for
/// contrast even under bright indoor lighting.
pub const SPACE_BORDER_COLORS: [Color; 8] = [
    Color::srgb(0.76, 0.65, 0.50), // 0 Cream  → warm tan / sand
    Color::srgb(0.55, 0.51, 0.48), // 1 Gray   → warm charcoal
    Color::srgb(0.40, 0.56, 0.72), // 2 Blue   → soft denim blue
    Color::srgb(0.42, 0.62, 0.46), // 3 Sage   → leafy green
    Color::srgb(0.78, 0.48, 0.40), // 4 Peach  → terracotta / coral
    Color::srgb(0.58, 0.44, 0.68), // 5 Lav    → dusty purple
    Color::srgb(0.74, 0.64, 0.36), // 6 Straw  → golden ochre
    Color::srgb(0.38, 0.62, 0.54), // 7 Mint   → teal
];

/// Return a space tint by index (wraps around).
pub fn space_tint(index: usize) -> Color {
    SPACE_TINTS[index % SPACE_TINTS.len()]
}

/// Return a saturated border colour for the given space index (wraps around).
pub fn space_border_color(index: usize) -> Color {
    SPACE_BORDER_COLORS[index % SPACE_BORDER_COLORS.len()]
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

/// Gap between aipe cells inside a space.
pub const HEX_CELL_GAP: f32 = 6.0;

/// Extra padding between the outermost cells and the space border.
pub const SPACE_PADDING: f32 = 40.0;

/// Thickness of the space border ring (visual only — rendered as two overlapping hexagons).
pub const SPACE_BORDER_THICKNESS: f32 = 3.0;

/// Thickness of the aipe cell status ring.
pub const CELL_RING_THICKNESS: f32 = 3.0;

/// Background hex grid cell radius.
///
/// Sized so that the largest expected space (4-cell, radius ≈ 144) fits
/// inside a single grid cell with clearance.  Adjacent spaces placed on
/// neighbouring grid cells will never overlap because the minimum
/// cell-to-cell distance (√3 × radius ≈ 346) exceeds twice the maximum
/// space radius (2 × 144 = 288).
pub const GRID_HEX_RADIUS: f32 = 200.0;

/// Grid line color — with the low EV100 exposure, gizmo sRGB values
/// survive the tonemapping pipeline without any HDR boost.  The alpha
/// controls transparency; the warm brown reads clearly against white paper.
pub const GRID_COLOR: Color = Color::srgba(0.30, 0.22, 0.10, 0.60);

/// Custom camera EV100.  Lowered from the `INDOOR` preset (7) to 0 so
/// the tonemapper operates in a range where coloured surfaces keep their
/// saturation instead of being crushed toward white.  Light intensities
/// are scaled down proportionally.
pub const CAMERA_EV100: f32 = 0.0;

// ── Camera ──────────────────────────────────────────────────────────────────

/// Canvas pan speed in pixels per second.
pub const PAN_SPEED: f32 = 600.0;

// ── Board-game camera ───────────────────────────────────────────────────────
//
// The canvas is a flat surface (no globe curvature).  A perspective camera
// is positioned above and behind the board centre, tilted downward — like
// sitting at a table looking at a board game.  This lets you see the side
// faces of hex prisms, giving real depth to the papercraft pieces.

/// Globe radius — set extremely large so `globe_z` returns ≈ 0 everywhere,
/// giving a flat playing surface.  Existing call-sites still compile
/// unchanged; the curvature is simply negligible.
pub const GLOBE_RADIUS: f32 = 1_000_000.0;

/// Perspective camera field-of-view in radians (~45°).
/// Wide enough to see several spaces comfortably, narrow enough that the
/// center dominates — like looking down at a tabletop.
pub const CAMERA_FOV: f32 = 0.78;

/// Camera distance from the board centre (hypotenuse, not just Z).
pub const CAMERA_DISTANCE: f32 = 900.0;

/// Tilt angle in degrees measured from straight-down (vertical).
/// 0 = top-down, 90 = eye-level.  25° gives a comfortable board-game
/// viewpoint where you clearly see hex prism sides and depth.
pub const CAMERA_TILT_DEG: f32 = 25.0;

/// How far a focused aipe cell rises above its resting position.
pub const CELL_FOCUS_ELEVATION: f32 = 14.0;

/// Camera distance when viewing an aipe in panel mode (close-up).
pub const PANEL_CAMERA_DISTANCE: f32 = 200.0;

/// Camera tilt in panel mode — closer to eye-level to see the 3D model
/// from the front (0 = top-down, 90 = eye-level).
pub const PANEL_CAMERA_TILT_DEG: f32 = 55.0;

/// Emissive strength multiplier applied to a focused space's border material.
/// Combined with bloom this produces a soft amber glow.
pub const SPACE_GLOW_STRENGTH: f32 = 3.5;

/// Emissive multiplier for idle / waiting / error status rings.
/// With the low-EV exposure, modest values are enough to self-illuminate.
pub const RING_EMISSIVE_IDLE: f32 = 1.2;

/// Emissive multiplier for the *active* (pulsing) status ring.
pub const RING_EMISSIVE_ACTIVE: f32 = 4.0;

/// Emissive multiplier baked into space border materials at spawn time.
/// Makes the saturated border colour self-luminous so it pops against
/// the near-white space fill.
pub const SPACE_BORDER_EMISSIVE: f32 = 1.0;

/// Emissive multiplier for magnet tokens in non-active states.
/// A modest self-glow keeps the game-piece colour readable.
pub const MAGNET_EMISSIVE_IDLE: f32 = 0.6;

/// Emissive multiplier for magnet tokens on active cells.
pub const MAGNET_EMISSIVE_ACTIVE: f32 = 2.5;

// ── Camera animation ────────────────────────────────────────────────────────

/// Lerp speed for camera position / zoom transitions (higher = snappier).
pub const CAMERA_LERP_SPEED: f32 = 3.0;

/// When zooming into a space, the space should fill roughly this fraction
/// of the viewport width.
pub const SPACE_ZOOM_FRACTION: f32 = 0.65;

/// Floor on zoom distance so the camera never gets uncomfortably close.
pub const MIN_ZOOM_DISTANCE: f32 = 300.0;

/// Alpha applied to space fill / border materials of non-focused spaces
/// when the user has drilled into a space (NavLevel::Space and below).
pub const SPACE_DIM_ALPHA: f32 = 0.12;

// ── Planet / globe view ─────────────────────────────────────────────────

/// Visual radius of the planet globe mesh in world units.
pub const PLANET_GLOBE_RADIUS: f32 = 400.0;

/// Camera distance when viewing the planet globe.
pub const PLANET_CAMERA_DISTANCE: f32 = 1200.0;

/// Rotation speed of the planet globe in radians per second.
pub const PLANET_ROTATION_SPEED: f32 = 0.08;

/// Color for H3 res1 cell boundary lines on the globe.
pub const PLANET_GRID_COLOR: Color = Color::srgba(0.30, 0.22, 0.10, 0.25);

/// Color for highlighted res1 cells (containing spaces) — warm golden.
pub const PLANET_HIGHLIGHT_COLOR: Color = Color::srgba(0.784, 0.486, 0.165, 0.7);

/// Soft sage green for land cells on the globe.
pub const PLANET_LAND_COLOR: Color = Color::srgb(0.68, 0.76, 0.62);

/// Soft dusty blue for ocean cells on the globe.
pub const PLANET_OCEAN_COLOR: Color = Color::srgb(0.58, 0.70, 0.80);

/// Warm white for polar ice cap cells on the globe.
pub const PLANET_POLAR_COLOR: Color = Color::srgb(0.94, 0.94, 0.92);

// ── 3D Elevations (Y in mesh-local space, Z in world space) ────────────────

/// Space border prism thickness.
pub const SPACE_BORDER_HEIGHT: f32 = 2.0;
/// Space fill prism thickness (the main card body).
pub const SPACE_FILL_HEIGHT: f32 = 4.0;
/// Cell status-ring prism thickness.
pub const CELL_RING_HEIGHT: f32 = 1.5;
/// Cell fill prism thickness (the game card).
pub const CELL_FILL_HEIGHT: f32 = 4.0;
/// How far the cell sits above the space surface.
pub const CELL_ELEVATION: f32 = 3.0;

// ── Aipe magnet token ──────────────────────────────────────────────────────

/// Radius of the magnet cylinder that sits on top of each cell.
pub const MAGNET_RADIUS: f32 = 12.0;
/// Height of the magnet piece.
pub const MAGNET_HEIGHT: f32 = 8.0;
/// Number of radial segments for the magnet cylinder mesh.
pub const MAGNET_SEGMENTS: u32 = 20;
/// Fraction of height used for the top bevel (rounded edge feel).
pub const MAGNET_BEVEL: f32 = 0.3;

// ── Aipe 3D model ───────────────────────────────────────────────────────────

/// Uniform scale applied to the loaded aipe GLB model.
/// Tune this so the chibi character fits comfortably on the hex cell.
pub const AIPE_MODEL_SCALE: f32 = 15.0;

// ── 3D Lighting ────────────────────────────────────────────────────────────
//
// Tuned for a bright, airy, paper-on-a-desk aesthetic.  The ambient
// component is intentionally high so shadows stay very soft — harsh shadows
// would break the papercraft illusion.

/// Warm directional light color (desk-lamp feel).
pub const LIGHT_COLOR: Color = Color::srgb(1.0, 0.97, 0.92);
/// Directional light intensity (illuminance in lux).
/// Calibrated for EV100 = 0 so that white paper (sRGB ≈ 0.96) lands in
/// the tonemapper mid-tone sweet-spot while coloured surfaces keep their
/// saturation.  Much lower than the original 15 k because the exposure
/// compensation is ~128× larger at EV100 = 0 vs 7.
pub const LIGHT_INTENSITY: f32 = 20.0;
/// Ambient light brightness — proportionally low.  The directional /
/// ambient ratio is ≈ 10:1, low enough for normal maps to read as
/// corrugated depth while keeping the scene bright and papery.
pub const AMBIENT_BRIGHTNESS: f32 = 2.0;

// ── PBR material tuning ────────────────────────────────────────────────────

/// Space card roughness (matte cardstock — very high = flat paper).
pub const MAT_SPACE_ROUGHNESS: f32 = 0.92;
/// How many times the cardboard texture tiles across a space platform.
pub const SPACE_UV_TILE: f32 = 3.0;
/// Cell card roughness (slightly smoother game card).
pub const MAT_CELL_ROUGHNESS: f32 = 0.82;
/// Status ring roughness — lowered for a shinier, more vivid look that
/// catches the light and pops against matte card surfaces.
pub const MAT_RING_ROUGHNESS: f32 = 0.35;
/// Magnet roughness (smooth plastic game piece).
pub const MAT_MAGNET_ROUGHNESS: f32 = 0.38;
/// Canvas background roughness (matte canvas cloth).
pub const MAT_CANVAS_ROUGHNESS: f32 = 0.98;

/// How far outside the viewport to extend the hex grid (multiplier on half-extent).
pub const GRID_OVERDRAW: f32 = 3.0;

/// Set the alpha channel on a color, returning a new `Color`.
pub fn with_alpha(color: Color, alpha: f32) -> Color {
    let Srgba {
        red, green, blue, ..
    } = color.to_srgba();
    Color::srgba(red, green, blue, alpha)
}

// ── Canvas background plane ────────────────────────────────────────────────

/// Half-extent of the flat background plane (large enough to survive panning).
pub const CANVAS_PLANE_HALF_EXTENT: f32 = 8000.0;

/// UV repetition factor — controls how often the paper texture tiles across
/// the background plane.  Higher = finer grain.
pub const CANVAS_UV_SCALE: f32 = 40.0;

// ── Cell card-stock colour ─────────────────────────────────────────────────

/// Warm kraft / cardboard base colour for aipe cell fills.
/// This is mixed with a touch of the space tint so cells still "belong" to
/// their space but read as sturdy cardboard game tiles.
pub const CELL_CARDBOARD: Color = Color::srgb(0.86, 0.80, 0.72);

/// How much of the space tint to blend into the cardboard colour (0–1).
/// 0 = pure cardboard, 1 = pure space tint.
pub const CELL_TINT_MIX: f32 = 0.15;
