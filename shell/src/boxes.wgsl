// What the shell draws in 3D: boxes, each the unit cube of `scene.rs`'s points,
// opaque, in its colour lit by one light in the world and an ambient light: a
// wrapped Lambert, so that a face turned away from the light is still shaded by
// how far. A face is flat, so it is lit at its corners alike.

struct Lit {
    // What takes the unit cube to clip space.
    mvp: mat4x4<f32>,
    // What turns its normals into the world's.
    normals: mat3x3<f32>,
    color: vec4<f32>,
}

var<immediate> lit: Lit;

// Towards the light, a unit: from above, and from behind and to the right of the
// viewer as the head faced at the start. The GPU test repeats these two.
const LIGHT: vec3<f32> = vec3(0.36, 0.8, 0.48);
// How much light a face has turned right away from it.
const AMBIENT: f32 = 0.3;

struct Point {
    @location(0) at: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

struct Shaded {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(point: Point) -> Shaded {
    let normal = normalize(lit.normals * point.normal);
    let light = AMBIENT + (1.0 - AMBIENT) * (0.5 + 0.5 * dot(normal, LIGHT));
    return Shaded(lit.mvp * vec4(point.at, 1.0), vec4(lit.color.rgb * light, 1.0));
}

@fragment
fn fs_main(shaded: Shaded) -> @location(0) vec4<f32> {
    return shaded.color;
}
