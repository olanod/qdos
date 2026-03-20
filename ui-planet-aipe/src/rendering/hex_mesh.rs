use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

/// Create a flat-top hexagonal prism mesh with given radius and thickness.
///
/// The prism is centered at the origin, extending from y=0 to y=thickness.
/// Flat-top means the top and bottom edges are horizontal (vertices point left/right).
///
/// Generates proper normals for lighting and UVs for texturing.
pub fn hex_prism(radius: f32, thickness: f32) -> Mesh {
    // 6 vertices per face × 2 faces (top + bottom) = 12
    // 4 vertices per side quad × 6 sides = 24
    // Total = 36 vertices (we duplicate for sharp normals)
    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(36);
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(36);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(36);
    let mut indices: Vec<u32> = Vec::with_capacity(72);

    let hex_verts: Vec<(f32, f32)> = (0..6)
        .map(|i| {
            let angle = std::f32::consts::TAU / 6.0 * i as f32;
            (radius * angle.cos(), radius * angle.sin())
        })
        .collect();

    // ── Top face (y = thickness, normal pointing up) ────────────────────
    let base_idx = positions.len() as u32;
    // Center vertex
    positions.push([0.0, thickness, 0.0]);
    normals.push([0.0, 1.0, 0.0]);
    uvs.push([0.5, 0.5]);

    for (x, z) in &hex_verts {
        positions.push([*x, thickness, *z]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([(x / radius + 1.0) * 0.5, (z / radius + 1.0) * 0.5]);
    }

    // Fan triangles for top face
    for i in 0..6u32 {
        let next = (i + 1) % 6;
        indices.push(base_idx); // center
        indices.push(base_idx + 1 + i);
        indices.push(base_idx + 1 + next);
    }

    // ── Bottom face (y = 0, normal pointing down) ───────────────────────
    let base_idx = positions.len() as u32;
    // Center vertex
    positions.push([0.0, 0.0, 0.0]);
    normals.push([0.0, -1.0, 0.0]);
    uvs.push([0.5, 0.5]);

    for (x, z) in &hex_verts {
        positions.push([*x, 0.0, *z]);
        normals.push([0.0, -1.0, 0.0]);
        uvs.push([(x / radius + 1.0) * 0.5, (z / radius + 1.0) * 0.5]);
    }

    // Fan triangles for bottom face (reversed winding)
    for i in 0..6u32 {
        let next = (i + 1) % 6;
        indices.push(base_idx); // center
        indices.push(base_idx + 1 + next);
        indices.push(base_idx + 1 + i);
    }

    // ── Side faces (6 quads, each with outward-facing normal) ───────────
    for i in 0..6usize {
        let next = (i + 1) % 6;
        let (x0, z0) = hex_verts[i];
        let (x1, z1) = hex_verts[next];

        // Outward normal for this side edge (average of the two vertex directions)
        let mid_x = (x0 + x1) * 0.5;
        let mid_z = (z0 + z1) * 0.5;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt();
        let nx = mid_x / len;
        let nz = mid_z / len;
        let normal = [nx, 0.0, nz];

        let base_idx = positions.len() as u32;

        // 4 vertices for this quad
        // bottom-left
        positions.push([x0, 0.0, z0]);
        normals.push(normal);
        uvs.push([0.0, 0.0]);

        // bottom-right
        positions.push([x1, 0.0, z1]);
        normals.push(normal);
        uvs.push([1.0, 0.0]);

        // top-right
        positions.push([x1, thickness, z1]);
        normals.push(normal);
        uvs.push([1.0, 1.0]);

        // top-left
        positions.push([x0, thickness, z0]);
        normals.push(normal);
        uvs.push([0.0, 1.0]);

        // Two triangles for the quad
        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);

        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Create a hex annular ring (hollow hexagonal prism) for status rings.
///
/// `inner_radius` is the hole size, `outer_radius` is the outer edge.
/// The ring extends from y=0 to y=thickness.
pub fn hex_ring_prism(inner_radius: f32, outer_radius: f32, thickness: f32) -> Mesh {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let inner_verts: Vec<(f32, f32)> = (0..6)
        .map(|i| {
            let angle = std::f32::consts::TAU / 6.0 * i as f32;
            (inner_radius * angle.cos(), inner_radius * angle.sin())
        })
        .collect();

    let outer_verts: Vec<(f32, f32)> = (0..6)
        .map(|i| {
            let angle = std::f32::consts::TAU / 6.0 * i as f32;
            (outer_radius * angle.cos(), outer_radius * angle.sin())
        })
        .collect();

    // ── Top face (annular ring at y = thickness) ────────────────────────
    for i in 0..6usize {
        let next = (i + 1) % 6;
        let base_idx = positions.len() as u32;

        // outer[i], outer[next], inner[next], inner[i]
        let (ox0, oz0) = outer_verts[i];
        let (ox1, oz1) = outer_verts[next];
        let (ix0, iz0) = inner_verts[i];
        let (ix1, iz1) = inner_verts[next];

        positions.push([ox0, thickness, oz0]);
        positions.push([ox1, thickness, oz1]);
        positions.push([ix1, thickness, iz1]);
        positions.push([ix0, thickness, iz0]);

        for _ in 0..4 {
            normals.push([0.0, 1.0, 0.0]);
            uvs.push([0.5, 0.5]); // simple UVs for now
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Bottom face (annular ring at y = 0) ─────────────────────────────
    for i in 0..6usize {
        let next = (i + 1) % 6;
        let base_idx = positions.len() as u32;

        let (ox0, oz0) = outer_verts[i];
        let (ox1, oz1) = outer_verts[next];
        let (ix0, iz0) = inner_verts[i];
        let (ix1, iz1) = inner_verts[next];

        positions.push([ox0, 0.0, oz0]);
        positions.push([ix0, 0.0, iz0]);
        positions.push([ix1, 0.0, iz1]);
        positions.push([ox1, 0.0, oz1]);

        for _ in 0..4 {
            normals.push([0.0, -1.0, 0.0]);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Outer side faces ────────────────────────────────────────────────
    for i in 0..6usize {
        let next = (i + 1) % 6;
        let (x0, z0) = outer_verts[i];
        let (x1, z1) = outer_verts[next];

        let mid_x = (x0 + x1) * 0.5;
        let mid_z = (z0 + z1) * 0.5;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt();
        let normal = [mid_x / len, 0.0, mid_z / len];

        let base_idx = positions.len() as u32;

        positions.push([x0, 0.0, z0]);
        positions.push([x1, 0.0, z1]);
        positions.push([x1, thickness, z1]);
        positions.push([x0, thickness, z0]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Inner side faces (normals point inward) ─────────────────────────
    for i in 0..6usize {
        let next = (i + 1) % 6;
        let (x0, z0) = inner_verts[i];
        let (x1, z1) = inner_verts[next];

        let mid_x = (x0 + x1) * 0.5;
        let mid_z = (z0 + z1) * 0.5;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt();
        let normal = [-mid_x / len, 0.0, -mid_z / len]; // inward

        let base_idx = positions.len() as u32;

        // Reversed winding for inward-facing
        positions.push([x1, 0.0, z1]);
        positions.push([x0, 0.0, z0]);
        positions.push([x0, thickness, z0]);
        positions.push([x1, thickness, z1]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Create a flat prism from an arbitrary convex polygon (top face, bottom face, side quads).
///
/// `vertices` are 2D points (x, z in 3D) defining the polygon outline in order.
/// The prism extends from y=0 to y=thickness.
pub fn polygon_prism(vertices: &[Vec2], thickness: f32) -> Mesh {
    polygon_prism_uv(vertices, thickness, 1.0)
}

/// Like [`polygon_prism`] but with a UV tiling factor.
///
/// `uv_scale` > 1 repeats the texture across the top/bottom faces (e.g. 6.0
/// tiles the texture ~6 times across the polygon diameter).
pub fn polygon_prism_uv(vertices: &[Vec2], thickness: f32, uv_scale: f32) -> Mesh {
    let n = vertices.len();
    assert!(n >= 3, "polygon must have at least 3 vertices");

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    // Compute center for UVs and fan triangulation.
    let center = vertices.iter().copied().sum::<Vec2>() / n as f32;
    let max_r = vertices
        .iter()
        .map(|v| (*v - center).length())
        .fold(0.0_f32, f32::max)
        .max(1.0);

    // ── Top face (y = thickness) ────────────────────────────────────────
    let base_idx = positions.len() as u32;
    positions.push([center.x, thickness, center.y]);
    normals.push([0.0, 1.0, 0.0]);
    uvs.push([0.5 * uv_scale, 0.5 * uv_scale]);

    for v in vertices {
        positions.push([v.x, thickness, v.y]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([
            ((v.x - center.x) / max_r + 1.0) * 0.5 * uv_scale,
            ((v.y - center.y) / max_r + 1.0) * 0.5 * uv_scale,
        ]);
    }

    for i in 0..n as u32 {
        let next = (i + 1) % n as u32;
        indices.push(base_idx);
        indices.push(base_idx + 1 + i);
        indices.push(base_idx + 1 + next);
    }

    // ── Bottom face (y = 0) ─────────────────────────────────────────────
    let base_idx = positions.len() as u32;
    positions.push([center.x, 0.0, center.y]);
    normals.push([0.0, -1.0, 0.0]);
    uvs.push([0.5 * uv_scale, 0.5 * uv_scale]);

    for v in vertices {
        positions.push([v.x, 0.0, v.y]);
        normals.push([0.0, -1.0, 0.0]);
        uvs.push([
            ((v.x - center.x) / max_r + 1.0) * 0.5 * uv_scale,
            ((v.y - center.y) / max_r + 1.0) * 0.5 * uv_scale,
        ]);
    }

    for i in 0..n as u32 {
        let next = (i + 1) % n as u32;
        indices.push(base_idx);
        indices.push(base_idx + 1 + next);
        indices.push(base_idx + 1 + i);
    }

    // ── Side faces ──────────────────────────────────────────────────────
    for i in 0..n {
        let next = (i + 1) % n;
        let (x0, z0) = (vertices[i].x, vertices[i].y);
        let (x1, z1) = (vertices[next].x, vertices[next].y);

        let mid_x = (x0 + x1) * 0.5 - center.x;
        let mid_z = (z0 + z1) * 0.5 - center.y;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt().max(1e-6);
        let normal = [mid_x / len, 0.0, mid_z / len];

        let base_idx = positions.len() as u32;

        positions.push([x0, 0.0, z0]);
        positions.push([x1, 0.0, z1]);
        positions.push([x1, thickness, z1]);
        positions.push([x0, thickness, z0]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Create an annular ring prism from two convex polygons (outer and inner).
///
/// Both `outer` and `inner` must have the same number of vertices and be
/// in corresponding order.  The ring extends from y=0 to y=thickness.
pub fn polygon_ring_prism(outer: &[Vec2], inner: &[Vec2], thickness: f32) -> Mesh {
    polygon_ring_prism_uv(outer, inner, thickness, 1.0)
}

/// Like [`polygon_ring_prism`] but with a UV tiling factor for the top/bottom faces.
pub fn polygon_ring_prism_uv(
    outer: &[Vec2],
    inner: &[Vec2],
    thickness: f32,
    uv_scale: f32,
) -> Mesh {
    let n = outer.len();
    assert_eq!(
        n,
        inner.len(),
        "outer and inner must have same vertex count"
    );
    assert!(n >= 3);

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    // Compute center and max radius for UV mapping.
    let center = outer.iter().copied().sum::<Vec2>() / n as f32;
    let max_r = outer
        .iter()
        .map(|v| (*v - center).length())
        .fold(0.0_f32, f32::max)
        .max(1.0);

    let uv_of = |v: Vec2| -> [f32; 2] {
        [
            ((v.x - center.x) / max_r + 1.0) * 0.5 * uv_scale,
            ((v.y - center.y) / max_r + 1.0) * 0.5 * uv_scale,
        ]
    };

    // ── Top face (annular ring at y = thickness) ────────────────────────
    for i in 0..n {
        let next = (i + 1) % n;
        let base_idx = positions.len() as u32;

        positions.push([outer[i].x, thickness, outer[i].y]);
        positions.push([outer[next].x, thickness, outer[next].y]);
        positions.push([inner[next].x, thickness, inner[next].y]);
        positions.push([inner[i].x, thickness, inner[i].y]);

        normals.push([0.0, 1.0, 0.0]);
        normals.push([0.0, 1.0, 0.0]);
        normals.push([0.0, 1.0, 0.0]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push(uv_of(outer[i]));
        uvs.push(uv_of(outer[next]));
        uvs.push(uv_of(inner[next]));
        uvs.push(uv_of(inner[i]));

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Bottom face (annular ring at y = 0) ─────────────────────────────
    for i in 0..n {
        let next = (i + 1) % n;
        let base_idx = positions.len() as u32;

        positions.push([outer[i].x, 0.0, outer[i].y]);
        positions.push([inner[i].x, 0.0, inner[i].y]);
        positions.push([inner[next].x, 0.0, inner[next].y]);
        positions.push([outer[next].x, 0.0, outer[next].y]);

        normals.push([0.0, -1.0, 0.0]);
        normals.push([0.0, -1.0, 0.0]);
        normals.push([0.0, -1.0, 0.0]);
        normals.push([0.0, -1.0, 0.0]);
        uvs.push(uv_of(outer[i]));
        uvs.push(uv_of(inner[i]));
        uvs.push(uv_of(inner[next]));
        uvs.push(uv_of(outer[next]));

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Outer side faces ────────────────────────────────────────────────
    for i in 0..n {
        let next = (i + 1) % n;
        let (x0, z0) = (outer[i].x, outer[i].y);
        let (x1, z1) = (outer[next].x, outer[next].y);

        let mid_x = (x0 + x1) * 0.5 - center.x;
        let mid_z = (z0 + z1) * 0.5 - center.y;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt().max(1e-6);
        let normal = [mid_x / len, 0.0, mid_z / len];

        let base_idx = positions.len() as u32;

        positions.push([x0, 0.0, z0]);
        positions.push([x1, 0.0, z1]);
        positions.push([x1, thickness, z1]);
        positions.push([x0, thickness, z0]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Inner side faces (normals point inward) ─────────────────────────
    for i in 0..n {
        let next = (i + 1) % n;
        let (x0, z0) = (inner[i].x, inner[i].y);
        let (x1, z1) = (inner[next].x, inner[next].y);

        let mid_x = (x0 + x1) * 0.5 - center.x;
        let mid_z = (z0 + z1) * 0.5 - center.y;
        let len = (mid_x * mid_x + mid_z * mid_z).sqrt().max(1e-6);
        let normal = [-mid_x / len, 0.0, -mid_z / len];

        let base_idx = positions.len() as u32;

        positions.push([x1, 0.0, z1]);
        positions.push([x0, 0.0, z0]);
        positions.push([x0, thickness, z0]);
        positions.push([x1, thickness, z1]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Scale polygon vertices outward from their centroid by `amount` (additive to radius).
pub fn scale_polygon(vertices: &[Vec2], amount: f32) -> Vec<Vec2> {
    let center = vertices.iter().copied().sum::<Vec2>() / vertices.len() as f32;
    vertices
        .iter()
        .map(|v| {
            let dir = (*v - center).normalize_or_zero();
            *v + dir * amount
        })
        .collect()
}

/// Create a rounded cylinder mesh for the aipe "magnet" token.
///
/// The magnet sits on top of a cell hex. It's a short cylinder with a
/// beveled top edge for a tactile game-piece feel.
///
/// `radius` — cylinder radius.
/// `height` — total height from base to crown.
/// `segments` — number of radial segments (higher = smoother circle).
/// `bevel_fraction` — how much of the height is spent on the top bevel (0.0..0.5).
pub fn magnet_cylinder(radius: f32, height: f32, segments: u32, bevel_fraction: f32) -> Mesh {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let bevel_height = height * bevel_fraction;
    let body_height = height - bevel_height;
    let bevel_inset = radius * 0.15; // how far the top edge tucks in
    let top_radius = radius - bevel_inset;

    // Generate ring of angles
    let angles: Vec<f32> = (0..segments)
        .map(|i| std::f32::consts::TAU * i as f32 / segments as f32)
        .collect();

    // ── Bottom face (y = 0) ─────────────────────────────────────────────
    let base_idx = positions.len() as u32;
    positions.push([0.0, 0.0, 0.0]);
    normals.push([0.0, -1.0, 0.0]);
    uvs.push([0.5, 0.5]);

    for angle in &angles {
        let x = radius * angle.cos();
        let z = radius * angle.sin();
        positions.push([x, 0.0, z]);
        normals.push([0.0, -1.0, 0.0]);
        uvs.push([(angle.cos() + 1.0) * 0.5, (angle.sin() + 1.0) * 0.5]);
    }

    for i in 0..segments {
        let next = (i + 1) % segments;
        indices.push(base_idx);
        indices.push(base_idx + 1 + next);
        indices.push(base_idx + 1 + i);
    }

    // ── Side wall (y = 0 to y = body_height) ────────────────────────────
    for i in 0..segments {
        let next = (i + 1) % segments;
        let a0 = angles[i as usize];
        let a1 = angles[next as usize];

        let x0 = radius * a0.cos();
        let z0 = radius * a0.sin();
        let x1 = radius * a1.cos();
        let z1 = radius * a1.sin();

        let mid_a = (a0 + a1) * 0.5;
        let nx = mid_a.cos();
        let nz = mid_a.sin();
        let normal = [nx, 0.0, nz];

        let base_idx = positions.len() as u32;

        positions.push([x0, 0.0, z0]);
        positions.push([x1, 0.0, z1]);
        positions.push([x1, body_height, z1]);
        positions.push([x0, body_height, z0]);

        for _ in 0..4 {
            normals.push(normal);
            uvs.push([0.5, 0.5]);
        }

        indices.push(base_idx);
        indices.push(base_idx + 1);
        indices.push(base_idx + 2);
        indices.push(base_idx);
        indices.push(base_idx + 2);
        indices.push(base_idx + 3);
    }

    // ── Bevel ring (body_height to height, radius to top_radius) ────────
    if bevel_height > 0.001 {
        for i in 0..segments {
            let next = (i + 1) % segments;
            let a0 = angles[i as usize];
            let a1 = angles[next as usize];

            // Bottom of bevel (at body_height, full radius)
            let bx0 = radius * a0.cos();
            let bz0 = radius * a0.sin();
            let bx1 = radius * a1.cos();
            let bz1 = radius * a1.sin();

            // Top of bevel (at height, inset radius)
            let tx0 = top_radius * a0.cos();
            let tz0 = top_radius * a0.sin();
            let tx1 = top_radius * a1.cos();
            let tz1 = top_radius * a1.sin();

            // Bevel normal: angled outward and upward
            let mid_a = (a0 + a1) * 0.5;
            let out_x = mid_a.cos();
            let out_z = mid_a.sin();
            let bevel_angle = (bevel_inset / bevel_height).atan();
            let ny = bevel_angle.sin();
            let horiz_scale = bevel_angle.cos();
            let normal = [out_x * horiz_scale, ny, out_z * horiz_scale];

            let base_idx = positions.len() as u32;

            positions.push([bx0, body_height, bz0]);
            positions.push([bx1, body_height, bz1]);
            positions.push([tx1, height, tz1]);
            positions.push([tx0, height, tz0]);

            for _ in 0..4 {
                normals.push(normal);
                uvs.push([0.5, 0.5]);
            }

            indices.push(base_idx);
            indices.push(base_idx + 1);
            indices.push(base_idx + 2);
            indices.push(base_idx);
            indices.push(base_idx + 2);
            indices.push(base_idx + 3);
        }
    }

    // ── Top face (y = height, at top_radius) ────────────────────────────
    let base_idx = positions.len() as u32;
    positions.push([0.0, height, 0.0]);
    normals.push([0.0, 1.0, 0.0]);
    uvs.push([0.5, 0.5]);

    for angle in &angles {
        let x = top_radius * angle.cos();
        let z = top_radius * angle.sin();
        positions.push([x, height, z]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([(angle.cos() + 1.0) * 0.5, (angle.sin() + 1.0) * 0.5]);
    }

    for i in 0..segments {
        let next = (i + 1) % segments;
        indices.push(base_idx);
        indices.push(base_idx + 1 + i);
        indices.push(base_idx + 1 + next);
    }

    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Compute the Z elevation on the globe surface for a given (x, y) canvas position.
///
/// The globe is a sphere of radius `R` centered at `(0, 0, -R)`.
/// The topmost point (center of view) is at z = 0.
/// Points farther from center dip down (negative z), making them farther
/// from the perspective camera and thus smaller on screen.
pub fn globe_z(x: f32, y: f32, globe_radius: f32) -> f32 {
    let dist_sq = x * x + y * y;
    // Exact: z = sqrt(R² - dist²) - R
    // Approximation for dist << R: z ≈ -dist² / (2R)
    // Use exact formula for correctness (clamped to avoid sqrt of negative)
    let r_sq = globe_radius * globe_radius;
    if dist_sq >= r_sq {
        // Way off the globe — clamp to edge
        -globe_radius
    } else {
        (r_sq - dist_sq).sqrt() - globe_radius
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_prism_has_valid_geometry() {
        let mesh = hex_prism(10.0, 2.0);
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .unwrap()
            .as_float3()
            .unwrap();

        assert_eq!(positions.len(), normals.len());
        // 7 top + 7 bottom + 24 sides = 38 vertices
        assert!(positions.len() >= 36);
    }

    #[test]
    fn globe_z_at_center_is_zero() {
        let z = globe_z(0.0, 0.0, 3000.0);
        assert!((z - 0.0).abs() < 0.001);
    }

    #[test]
    fn globe_z_dips_away_from_center() {
        let z = globe_z(400.0, 0.0, 3000.0);
        assert!(z < 0.0);
        // Approximate: -400²/(2*3000) = -26.67
        assert!((z - (-26.67)).abs() < 1.0);
    }

    #[test]
    fn magnet_has_valid_geometry() {
        let mesh = magnet_cylinder(8.0, 6.0, 16, 0.3);
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        assert!(positions.len() > 50); // should have plenty of vertices
    }
}
