use bevy::prelude::*;

// ── Flat-top hexagon math ───────────────────────────────────────────────────
//
//  Flat-top orientation means the top and bottom edges are horizontal and
//  the vertices point left / right.
//
//        ╱‾‾‾‾╲        vertices at 0°, 60°, 120°, 180°, 240°, 300°
//       ╱      ╲
//      │        │
//       ╲      ╱
//        ╲____╱
//
//  Width  = 2 * size
//  Height = √3 * size

/// Return the 6 vertices of a flat-top regular hexagon centered at the origin.
pub fn hex_vertices(size: f32) -> [Vec2; 6] {
    std::array::from_fn(|i| {
        let angle = std::f32::consts::TAU / 6.0 * i as f32;
        Vec2::new(size * angle.cos(), size * angle.sin())
    })
}

// ── Axial coordinate helpers ────────────────────────────────────────────────
//
//  We use axial coordinates (q, r) for hex grids.
//  Flat-top layout:
//      x = size * 3/2 * q
//      y = size * √3 * (r + q/2)

/// Convert axial hex coordinates to world-space pixel position (flat-top).
pub fn axial_to_pixel(q: i32, r: i32, size: f32) -> Vec2 {
    let x = size * 1.5 * q as f32;
    let y = size * 3.0_f32.sqrt() * (r as f32 + q as f32 * 0.5);
    Vec2::new(x, y)
}

/// Convert world-space pixel position back to fractional axial coordinates.
pub fn pixel_to_axial(pos: Vec2, size: f32) -> (f32, f32) {
    let q = pos.x * (2.0 / 3.0) / size;
    let r = (-pos.x / 3.0 + 3.0_f32.sqrt() / 3.0 * pos.y) / size;
    (q, r)
}

/// Round fractional axial coordinates to the nearest hex cell.
pub fn axial_round(q_frac: f32, r_frac: f32) -> (i32, i32) {
    let s_frac = -q_frac - r_frac;

    let mut q = q_frac.round();
    let mut r = r_frac.round();
    let s = s_frac.round();

    let q_diff = (q - q_frac).abs();
    let r_diff = (r - r_frac).abs();
    let s_diff = (s - s_frac).abs();

    if q_diff > r_diff && q_diff > s_diff {
        q = -r - s;
    } else if r_diff > s_diff {
        r = -q - s;
    }
    // else s would be corrected, but we don't need it

    (q as i32, r as i32)
}

// ── Hex ring / spiral helpers ───────────────────────────────────────────────

/// The six axial direction vectors for flat-top hexagons.
pub const AXIAL_DIRECTIONS: [(i32, i32); 6] = [(1, 0), (1, -1), (0, -1), (-1, 0), (-1, 1), (0, 1)];

/// Return axial coordinates of all cells in a hex ring of the given radius
/// centered at `(cq, cr)`.  Radius 0 yields just the center.
pub fn hex_ring(cq: i32, cr: i32, radius: u32) -> Vec<(i32, i32)> {
    if radius == 0 {
        return vec![(cq, cr)];
    }

    let mut results = Vec::with_capacity(6 * radius as usize);
    // Start at the cell `radius` steps in direction 4 (−q, +r) from center.
    let mut q = cq + AXIAL_DIRECTIONS[4].0 * radius as i32;
    let mut r = cr + AXIAL_DIRECTIONS[4].1 * radius as i32;

    for (dq, dr) in &AXIAL_DIRECTIONS {
        for _ in 0..radius {
            results.push((q, r));
            q += dq;
            r += dr;
        }
    }
    results
}

/// Return axial coordinates of all cells in a filled hex disc (spiral) of the
/// given radius centered at `(cq, cr)`.  Radius 0 → 1 cell, radius 1 → 7, etc.
pub fn hex_spiral(cq: i32, cr: i32, radius: u32) -> Vec<(i32, i32)> {
    let mut results = vec![(cq, cr)];
    for ring in 1..=radius {
        results.extend(hex_ring(cq, cr, ring));
    }
    results
}

/// Number of cells in a filled hex of the given radius.
pub fn hex_cell_count(radius: u32) -> usize {
    if radius == 0 {
        return 1;
    }
    // 1 + 6*(1 + 2 + … + radius) = 1 + 3*radius*(radius+1)
    1 + 3 * radius as usize * (radius as usize + 1)
}

/// Compute the circumradius of a space hexagon that can visually contain
/// `n_cells` hex cells (each with `cell_radius`) plus some padding.
/// Assumes cells are arranged in concentric rings.
pub fn space_radius_for_cells(n_cells: usize, cell_radius: f32, gap: f32, padding: f32) -> f32 {
    // Determine how many rings we need
    let rings = rings_needed(n_cells);
    // The outermost cell center is `rings` hops away.  Each hop is √3 * cell_radius + gap.
    let hop = 3.0_f32.sqrt() * cell_radius + gap;
    let outermost_center_dist = hop * rings as f32;
    outermost_center_dist + cell_radius + padding
}

/// Minimum number of concentric hex rings (0-indexed) to hold `n` cells.
pub fn rings_needed(n: usize) -> u32 {
    let mut ring = 0u32;
    while hex_cell_count(ring) < n {
        ring += 1;
    }
    ring
}

/// Find the nearest entity in a given direction from `origin`, using a
/// scoring heuristic that favours alignment over raw distance.
///
/// Shared by focus navigation, placement cursor, and wire-mode input.
pub fn find_nearest_in_direction(
    origin: Vec2,
    direction: Vec2,
    candidates: &[(Entity, Vec2)],
    exclude: Entity,
) -> Option<Entity> {
    candidates
        .iter()
        .filter(|(e, _)| *e != exclude)
        .filter(|(_, pos)| (*pos - origin).dot(direction) > 0.0)
        .min_by(|(_, a), (_, b)| {
            let score = |p: Vec2| -> f32 {
                let delta = p - origin;
                let along = delta.dot(direction);
                let perp = (delta - direction * along).length();
                perp * 2.0 + delta.length() * 0.5
            };
            score(*a)
                .partial_cmp(&score(*b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(e, _)| *e)
}

/// Direction key helper — returns a unit direction if a navigation key was
/// *just pressed*.
///
/// When `require_no_shift` is true the function returns `None` if Shift is
/// held (used for discrete cell/space navigation where Shift means "pan").
pub fn nav_direction(keyboard: &ButtonInput<KeyCode>, require_no_shift: bool) -> Option<Vec2> {
    if require_no_shift
        && (keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight))
    {
        return None;
    }

    if keyboard.just_pressed(KeyCode::ArrowRight) || keyboard.just_pressed(KeyCode::KeyL) {
        Some(Vec2::X)
    } else if keyboard.just_pressed(KeyCode::ArrowLeft) || keyboard.just_pressed(KeyCode::KeyH) {
        Some(Vec2::NEG_X)
    } else if keyboard.just_pressed(KeyCode::ArrowUp) || keyboard.just_pressed(KeyCode::KeyK) {
        Some(Vec2::Y)
    } else if keyboard.just_pressed(KeyCode::ArrowDown) || keyboard.just_pressed(KeyCode::KeyJ) {
        Some(Vec2::NEG_Y)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_count() {
        let v = hex_vertices(10.0);
        assert_eq!(v.len(), 6);
    }

    #[test]
    fn flat_top_first_vertex_points_right() {
        let v = hex_vertices(100.0);
        // First vertex should be at (100, 0) — pointing right.
        assert!((v[0].x - 100.0).abs() < 0.01);
        assert!(v[0].y.abs() < 0.01);
    }

    #[test]
    fn axial_origin_is_world_origin() {
        let p = axial_to_pixel(0, 0, 50.0);
        assert_eq!(p, Vec2::ZERO);
    }

    #[test]
    fn round_trip_axial() {
        for q in -3..=3 {
            for r in -3..=3 {
                let px = axial_to_pixel(q, r, 60.0);
                let (qf, rf) = pixel_to_axial(px, 60.0);
                let (qi, ri) = axial_round(qf, rf);
                assert_eq!((qi, ri), (q, r), "round-trip failed for ({q}, {r})");
            }
        }
    }

    #[test]
    fn spiral_counts() {
        assert_eq!(hex_cell_count(0), 1);
        assert_eq!(hex_cell_count(1), 7);
        assert_eq!(hex_cell_count(2), 19);
        assert_eq!(hex_spiral(0, 0, 0).len(), 1);
        assert_eq!(hex_spiral(0, 0, 1).len(), 7);
        assert_eq!(hex_spiral(0, 0, 2).len(), 19);
    }

    #[test]
    fn ring_radius_zero_is_center() {
        assert_eq!(hex_ring(3, 4, 0), vec![(3, 4)]);
    }

    #[test]
    fn snap_near_origin() {
        let (qf, rf) = pixel_to_axial(Vec2::new(5.0, 3.0), 60.0);
        let (q, r) = axial_round(qf, rf);
        let snapped = axial_to_pixel(q, r, 60.0);
        assert_eq!(snapped, axial_to_pixel(0, 0, 60.0));
    }

    /// Axial hex distance between two cells.
    fn hex_distance(q1: i32, r1: i32, q2: i32, r2: i32) -> i32 {
        let dq = (q1 - q2).abs();
        let dr = (r1 - r2).abs();
        let ds = ((q1 + r1) - (q2 + r2)).abs();
        dq.max(dr).max(ds)
    }

    /// Return the 6 axial neighbors of `(q, r)`.
    fn hex_neighbors(q: i32, r: i32) -> [(i32, i32); 6] {
        AXIAL_DIRECTIONS.map(|(dq, dr)| (q + dq, r + dr))
    }

    #[test]
    fn distance_self_is_zero() {
        assert_eq!(hex_distance(2, -1, 2, -1), 0);
    }

    #[test]
    fn distance_neighbors_is_one() {
        for (dq, dr) in AXIAL_DIRECTIONS {
            assert_eq!(hex_distance(0, 0, dq, dr), 1);
        }
    }

    #[test]
    fn neighbors_count() {
        let n = hex_neighbors(3, -2);
        assert_eq!(n.len(), 6);
        // Every neighbor should be distance 1 from the origin cell.
        for (nq, nr) in n {
            assert_eq!(hex_distance(3, -2, nq, nr), 1);
        }
    }
}
