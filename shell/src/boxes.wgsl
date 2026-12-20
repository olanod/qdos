// What the shell draws in 3D: boxes, all in one draw, each an instance of the unit
// cube of `scene.rs`'s points, opaque, in its colour lit by one light in the world
// and an ambient light: a wrapped Lambert, so that a face turned away from the light
// is still shaded by how far. A face is flat, so it is lit at its corners alike.

// What takes the world to clip space.
var<immediate> clip: mat4x4<f32>;

// Towards the light, a unit: from above, and from behind and to the right of the
// viewer as the head faced at the start. The GPU test repeats these two.
const LIGHT: vec3<f32> = vec3(0.36, 0.8, 0.48);
// How much light a face has turned right away from it.
const AMBIENT: f32 = 0.3;

struct Point {
    @location(0) at: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

// A box, `scene.rs`'s `Instance`: what takes the unit cube into the world, by its
// columns, and its colour.
struct Instance {
    @location(2) model0: vec4<f32>,
    @location(3) model1: vec4<f32>,
    @location(4) model2: vec4<f32>,
    @location(5) model3: vec4<f32>,
    @location(6) color: vec4<f32>,
}

struct Shaded {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(point: Point, placed: Instance) -> Shaded {
    let model = mat4x4(placed.model0, placed.model1, placed.model2, placed.model3);
    // What turns normals as the model turns the cube: the inverse transpose of its
    // 3×3, by its determinant, which is positive while it scales by positive
    // factors, and which normalizing undoes. Its columns are the cross products of
    // the model's.
    let a = placed.model0.xyz;
    let b = placed.model1.xyz;
    let c = placed.model2.xyz;
    let normal = normalize(mat3x3(cross(b, c), cross(c, a), cross(a, b)) * point.normal);
    let light = AMBIENT + (1.0 - AMBIENT) * (0.5 + 0.5 * dot(normal, LIGHT));
    return Shaded(clip * (model * vec4(point.at, 1.0)), vec4(placed.color.rgb * light, 1.0));
}

@fragment
fn fs_main(shaded: Shaded) -> @location(0) vec4<f32> {
    return shaded.color;
}
