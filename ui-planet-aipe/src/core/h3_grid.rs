//! H3 geospatial grid integration.
//!
//! Wraps `h3o` behind a clean interface so the rest of the codebase never
//! imports `h3o` directly.  Provides:
//!
//! - Random cell placement along the equator
//! - Cell-to-world-position projection (flat canvas + globe surface)
//! - Cell boundary vertices for globe rendering
//! - Parent/children hierarchy traversal

use bevy::prelude::*;
use h3o::{CellIndex, LatLng, Resolution};

// ── Constants ──────────────────────────────────────────────────────────────

/// H3 resolution for spaces.
pub const SPACE_RESOLUTION: Resolution = Resolution::Twelve;

/// H3 resolution for aipe agents (children of space cells).
pub const AGENT_RESOLUTION: Resolution = Resolution::Fourteen;

/// H3 resolution for the planet overview.
pub const PLANET_RESOLUTION: Resolution = Resolution::One;

// ── Random placement ───────────────────────────────────────────────────────

/// Pick `count` random H3 cells near the equator at the given resolution,
/// clustered around a single random longitude so they're close together
/// on the canvas.
///
/// The spread is controlled by `resolution` — higher resolutions produce
/// tighter clusters.  At res12, cells are ~9m apart, so a spread of a
/// few arc-seconds keeps them within a neighborhood.
pub fn random_equator_cells(resolution: Resolution, count: usize, seed: u32) -> Vec<CellIndex> {
    let mut cells = Vec::with_capacity(count);
    let mut seen = Vec::new();

    // Pick a base longitude for the cluster.
    let base_lng_hash = simple_hash(0, seed);
    let base_lng = (base_lng_hash as f64 / u32::MAX as f64) * 360.0 - 180.0;

    // Spread in degrees — at res12, a cell is ~9m wide (edge length ~3.2m),
    // and 0.01° ≈ 1.1km gives room for ~120 unique cells.
    let spread_deg = match resolution {
        Resolution::Twelve => 0.01,
        Resolution::Fourteen => 0.002,
        _ => 0.05,
    };

    for i in 0..count * 4 {
        // Stop once we have enough.
        if cells.len() >= count {
            break;
        }

        let lng_hash = simple_hash(i as u32 + 1, seed);
        let lng_offset = (lng_hash as f64 / u32::MAX as f64) * 2.0 * spread_deg - spread_deg;
        let lng = base_lng + lng_offset;

        let lat_hash = simple_hash(i as u32 + 1, seed.wrapping_add(7919));
        let lat = (lat_hash as f64 / u32::MAX as f64) * 2.0 * spread_deg - spread_deg;

        let ll = LatLng::new(lat, lng).expect("valid lat/lng");
        let cell = ll.to_cell(resolution);

        // Avoid duplicates.
        if !seen.contains(&cell) {
            seen.push(cell);
            cells.push(cell);
        }
    }

    cells
}

/// Pick `count` random H3 cells that fall on land, clustered together.
///
/// Samples random positions on known land masses until enough unique cells
/// are found.  The land mask is the compile-time dataset from Natural Earth.
pub fn random_land_cells(resolution: Resolution, count: usize, seed: u32) -> Vec<CellIndex> {
    use crate::core::land_mask;

    let mut cells = Vec::with_capacity(count);
    let mut seen = Vec::new();

    // Pick a random starting point on land by scanning from a seeded
    // position.  We try a grid of well-known land coordinates first,
    // then fall back to random sampling.
    let land_anchors: [(f64, f64); 12] = [
        (48.8, 2.3),    // Paris
        (40.7, -74.0),  // New York
        (35.7, 139.7),  // Tokyo
        (-33.9, 151.2), // Sydney
        (55.8, 37.6),   // Moscow
        (30.0, 31.2),   // Cairo
        (-23.5, -46.6), // São Paulo
        (39.9, 116.4),  // Beijing
        (19.4, -99.1),  // Mexico City
        (28.6, 77.2),   // Delhi
        (-1.3, 36.8),   // Nairobi
        (51.5, -0.1),   // London
    ];

    // Pick one anchor based on seed.
    let anchor_idx = simple_hash(0, seed) as usize % land_anchors.len();
    let (base_lat, base_lng) = land_anchors[anchor_idx];

    let spread_deg = match resolution {
        Resolution::Twelve => 0.01,
        Resolution::Fourteen => 0.002,
        _ => 0.05,
    };

    for i in 0..count * 10 {
        if cells.len() >= count {
            break;
        }

        let lng_hash = simple_hash(i as u32 + 1, seed);
        let lng_offset = (lng_hash as f64 / u32::MAX as f64) * 2.0 * spread_deg - spread_deg;
        let lng = base_lng + lng_offset;

        let lat_hash = simple_hash(i as u32 + 1, seed.wrapping_add(7919));
        let lat_offset = (lat_hash as f64 / u32::MAX as f64) * 2.0 * spread_deg - spread_deg;
        let lat = base_lat + lat_offset;

        if !land_mask::is_land(lat, lng) {
            continue;
        }

        let Ok(ll) = LatLng::new(lat, lng) else {
            continue;
        };
        let cell = ll.to_cell(resolution);

        if !seen.contains(&cell) {
            seen.push(cell);
            cells.push(cell);
        }
    }

    cells
}

// ── Coordinate projection ──────────────────────────────────────────────────

/// Project an H3 cell center to a flat 2D canvas position.
///
/// Uses an equirectangular-like projection centered on `origin_cell`:
/// the origin cell maps to (0, 0), other cells are offset by their
/// lat/lng difference scaled by `scale`.
pub fn cell_to_canvas_pos(cell: CellIndex, origin: CellIndex, scale: f32) -> Vec2 {
    let cell_ll = LatLng::from(cell);
    let origin_ll = LatLng::from(origin);

    let dlng = (cell_ll.lng_radians() - origin_ll.lng_radians()) as f32;
    let dlat = (cell_ll.lat_radians() - origin_ll.lat_radians()) as f32;

    // Equirectangular: x = dlng * cos(lat), y = dlat
    let cos_lat = (origin_ll.lat_radians() as f32).cos();
    Vec2::new(dlng * cos_lat * scale, dlat * scale)
}

/// Project an H3 cell center onto a 3D globe (sphere) surface.
///
/// Returns a `Vec3` on the sphere of the given `radius`, with the sphere
/// centered at the origin.  North pole = +Y, prime meridian = +Z.
pub fn cell_to_globe_pos(cell: CellIndex, radius: f32) -> Vec3 {
    let ll = LatLng::from(cell);
    lat_lng_to_globe(ll.lat_radians() as f32, ll.lng_radians() as f32, radius)
}

/// Convert lat/lng (radians) to a point on a sphere.
fn lat_lng_to_globe(lat: f32, lng: f32, radius: f32) -> Vec3 {
    let cos_lat = lat.cos();
    Vec3::new(
        radius * cos_lat * lng.sin(),
        radius * lat.sin(),
        radius * cos_lat * lng.cos(),
    )
}

/// Reverse of [`cell_to_canvas_pos`]: given a flat canvas position,
/// find the H3 cell at `resolution` that maps to that position.
///
/// Uses `f64` throughout to avoid losing the small angular offset when
/// added to the origin's absolute lat/lng (which can be large).
pub fn canvas_pos_to_cell(
    pos: Vec2,
    origin: CellIndex,
    scale: f32,
    resolution: Resolution,
) -> CellIndex {
    let origin_ll = LatLng::from(origin);
    let scale = scale as f64;
    let cos_lat = origin_ll.lat_radians().cos().max(1e-12);

    let dlng = pos.x as f64 / (cos_lat * scale);
    let dlat = pos.y as f64 / scale;

    let lng = origin_ll.lng_radians() + dlng;
    let lat = origin_ll.lat_radians() + dlat;

    let ll = LatLng::from_radians(lat, lng).expect("valid lat/lng from canvas pos");
    ll.to_cell(resolution)
}

// ── Cell boundaries ────────────────────────────────────────────────────────

/// Get the boundary vertices of an H3 cell projected onto a 3D globe.
///
/// Returns 5 or 6 points (pentagons have 5, hexagons have 6) on the sphere
/// surface.  Vertices are in order, suitable for drawing line loops.
pub fn cell_boundary_globe(cell: CellIndex, radius: f32) -> Vec<Vec3> {
    let boundary = cell.boundary();
    boundary
        .iter()
        .map(|ll| lat_lng_to_globe(ll.lat_radians() as f32, ll.lng_radians() as f32, radius))
        .collect()
}

/// Project an H3 cell's boundary vertices to flat 2D canvas coordinates.
///
/// Uses the same equirectangular projection as `cell_to_canvas_pos` but for
/// each boundary vertex instead of just the center.  Returns 5 or 6 points.
pub fn cell_boundary_canvas(cell: CellIndex, origin: CellIndex, scale: f32) -> Vec<Vec2> {
    let origin_ll = LatLng::from(origin);
    let cos_lat = (origin_ll.lat_radians() as f32).cos();
    let boundary = cell.boundary();
    boundary
        .iter()
        .map(|ll| {
            let dlng = (ll.lng_radians() - origin_ll.lng_radians()) as f32;
            let dlat = (ll.lat_radians() - origin_ll.lat_radians()) as f32;
            Vec2::new(dlng * cos_lat * scale, dlat * scale)
        })
        .collect()
}

/// Max distance from cell center to any boundary vertex in canvas coords.
pub fn cell_circumradius_canvas(cell: CellIndex, origin: CellIndex, scale: f32) -> f32 {
    let center = cell_to_canvas_pos(cell, origin, scale);
    let verts = cell_boundary_canvas(cell, origin, scale);
    verts
        .iter()
        .map(|v| (*v - center).length())
        .fold(0.0_f32, f32::max)
}

// ── Hierarchy ──────────────────────────────────────────────────────────────

/// Get the parent cell at the given resolution.
pub fn parent(cell: CellIndex, resolution: Resolution) -> Option<CellIndex> {
    cell.parent(resolution)
}

/// Get all children of a cell at the given resolution.
pub fn children(cell: CellIndex, resolution: Resolution) -> Vec<CellIndex> {
    cell.children(resolution).collect()
}

/// Get the center child of a cell at the given resolution.
pub fn center_child(cell: CellIndex, resolution: Resolution) -> Option<CellIndex> {
    cell.center_child(resolution)
}

/// Get the res1 cell that contains the given cell.
pub fn planet_cell(cell: CellIndex) -> Option<CellIndex> {
    parent(cell, PLANET_RESOLUTION)
}

// ── Visibility / culling ───────────────────────────────────────────────────

/// Check whether a point on the globe is facing the camera (front-hemisphere).
///
/// `globe_pos` is the point on the sphere surface, `camera_pos` is the
/// camera's world position.  Returns true if the point's surface normal
/// (which is just the normalized position for a sphere centered at origin)
/// faces toward the camera.
pub fn is_front_facing(globe_pos: Vec3, camera_pos: Vec3) -> bool {
    let normal = globe_pos.normalize_or_zero();
    let to_camera = (camera_pos - globe_pos).normalize_or_zero();
    normal.dot(to_camera) > -0.05 // small tolerance to include the horizon
}

// ── Res1 base cells ────────────────────────────────────────────────────────

/// Get all 122 res1 hexagonal + pentagonal cells for the planet view.
pub fn all_planet_cells() -> Vec<CellIndex> {
    // H3 has 122 res0 base cells. Their children at res1 give us the
    // planet-covering set.  Alternatively we can get res1 cells directly
    // from the 122 base cells.
    CellIndex::base_cells()
        .flat_map(|base| base.children(PLANET_RESOLUTION))
        .collect()
}

// ── Neighbor traversal ─────────────────────────────────────────────────────

/// Get the immediate neighbors (disk ring 1) of a cell.
pub fn neighbors(cell: CellIndex) -> Vec<CellIndex> {
    cell.grid_disk::<Vec<_>>(1)
        .into_iter()
        .filter(|c| *c != cell)
        .collect()
}

// ── Helpers ────────────────────────────────────────────────────────────────

fn simple_hash(mut x: u32, seed: u32) -> u32 {
    x = x.wrapping_add(seed);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9f3b);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9f3b);
    x ^ (x >> 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_equator_cells_unique() {
        let cells = random_equator_cells(SPACE_RESOLUTION, 10, 42);
        assert_eq!(cells.len(), 10);
        // All unique.
        for (i, a) in cells.iter().enumerate() {
            for b in &cells[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn equator_cells_near_equator() {
        let cells = random_equator_cells(SPACE_RESOLUTION, 5, 99);
        for cell in &cells {
            let ll = LatLng::from(*cell);
            let lat_deg = ll.lat_radians().to_degrees();
            assert!(
                lat_deg.abs() < 5.0,
                "cell lat {lat_deg}° is too far from equator"
            );
        }
    }

    #[test]
    fn cell_to_globe_on_sphere() {
        let cell = random_equator_cells(SPACE_RESOLUTION, 1, 1)[0];
        let pos = cell_to_globe_pos(cell, 100.0);
        let dist = pos.length();
        assert!(
            (dist - 100.0).abs() < 0.1,
            "point should be on sphere surface, got dist={dist}"
        );
    }

    #[test]
    fn planet_cells_count() {
        let cells = all_planet_cells();
        // H3 res1 should have 842 cells (7 children per base cell × 122 base cells,
        // minus pentagon adjustments).  The exact count is 842.
        assert!(
            cells.len() > 800,
            "expected ~842 res1 cells, got {}",
            cells.len()
        );
        assert!(cells.len() < 900);
    }

    #[test]
    fn boundary_has_vertices() {
        let cell = random_equator_cells(SPACE_RESOLUTION, 1, 7)[0];
        let verts = cell_boundary_globe(cell, 100.0);
        assert!(verts.len() == 5 || verts.len() == 6);
    }

    #[test]
    fn children_at_agent_res() {
        let space_cell = random_equator_cells(SPACE_RESOLUTION, 1, 13)[0];
        let agents = children(space_cell, AGENT_RESOLUTION);
        // res12 → res14 = 7^2 = 49 children.
        assert_eq!(agents.len(), 49);
    }

    #[test]
    fn front_facing_check() {
        let pos = Vec3::new(0.0, 0.0, 100.0); // front of sphere
        let camera = Vec3::new(0.0, 0.0, 300.0);
        assert!(is_front_facing(pos, camera));

        let back = Vec3::new(0.0, 0.0, -100.0); // back of sphere
        assert!(!is_front_facing(back, camera));
    }

    /// Verify that canvas_pos → H3 cell → canvas_pos round-trips within
    /// one grid hex radius, using the mock HOME_CELL as origin.
    #[test]
    fn canvas_pos_to_cell_round_trip() {
        use crate::rendering::theme;

        // Use the mock HOME_CELL as origin (same as the live app).
        let origin = CellIndex::try_from(0x8c2830828d4d3ff_u64).unwrap();
        let scale = 1.4e8_f32;

        // Test several grid positions adjacent to origin.
        let grid_positions = [(1, 0), (0, 1), (-1, 1), (-1, 0), (0, -1), (1, -1)];

        for (q, r) in grid_positions {
            let pos = crate::core::hex::axial_to_pixel(q, r, theme::GRID_HEX_RADIUS);
            let cell = canvas_pos_to_cell(pos, origin, scale, SPACE_RESOLUTION);

            // Cell must differ from origin (otherwise sync would skip it as duplicate).
            assert_ne!(
                cell, origin,
                "grid ({q},{r}) produced same H3 cell as origin"
            );

            // Round-trip: cell back to canvas position.
            let pos_back = cell_to_canvas_pos(cell, origin, scale);
            let error = (pos - pos_back).length();

            assert!(
                error < theme::GRID_HEX_RADIUS,
                "grid ({q},{r}): round-trip error {error:.1} exceeds grid radius {}",
                theme::GRID_HEX_RADIUS
            );

            // Verify it snaps to the same grid cell.
            let (qf, rf) = crate::core::hex::pixel_to_axial(pos_back, theme::GRID_HEX_RADIUS);
            let (q_back, r_back) = crate::core::hex::axial_round(qf, rf);
            assert_eq!(
                (q, r),
                (q_back, r_back),
                "grid ({q},{r}): round-tripped to ({q_back},{r_back})"
            );
        }
    }

    #[test]
    fn random_land_cells_returns_enough() {
        let cells = random_land_cells(SPACE_RESOLUTION, 5, 42);
        assert_eq!(cells.len(), 5, "should find 5 land cells");
        // All unique.
        for (i, a) in cells.iter().enumerate() {
            for b in &cells[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
