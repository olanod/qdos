//! Compile-time land/ocean/polar classification.
//!
//! The build script generates a 720×360 binary land mask (0.5° per cell)
//! from Natural Earth 110m polygons.  Values: 0 = ocean, 1 = land, 2 = polar.
//!
//! All lookup functions are `const fn` — the binary blob is embedded via
//! `include_bytes!` and never allocates at runtime.

const MASK: &[u8; W * H] = include_bytes!(concat!(env!("OUT_DIR"), "/land_mask.bin"));

const W: usize = 720;
const H: usize = 360;
const STEP: f64 = 0.5;

const fn classify(lat: f64, lng: f64) -> u8 {
    let mut row = ((90.0 - lat) / STEP) as usize;
    let mut col = ((lng + 180.0) / STEP) as usize;
    if row >= H {
        row = H - 1;
    }
    if col >= W {
        col = W - 1;
    }
    MASK[row * W + col]
}

/// Returns true if the given lat/lng (degrees) falls on land.
pub const fn is_land(lat: f64, lng: f64) -> bool {
    classify(lat, lng) == 1
}

/// Returns true if the given lat/lng (degrees) falls in a polar region.
pub const fn is_polar(lat: f64, lng: f64) -> bool {
    classify(lat, lng) == 2
}
