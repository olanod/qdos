// What the shell draws: quads, each two triangles of `scene.rs`'s vertices, in the
// shape the atlas's distance field has where they sample it, blended over what is
// behind them by their alpha. The solid ones are drawn by `fs_opaque`, unsampled.
// Each draw's `clip` takes its quads' space to clip space.

var<immediate> clip: mat4x4<f32>;

// A signed distance field of one channel: 0.5 on a shape's edge, more inside.
@group(0) @binding(0) var distances: texture_2d<f32>;
@group(0) @binding(1) var filtered: sampler;

struct Vertex {
    @location(0) at: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
}

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vs_main(vertex: Vertex) -> Corner {
    return Corner(clip * vec4(vertex.at, 1.0), vertex.uv, vertex.color);
}

@fragment
fn fs_main(corner: Corner) -> @location(0) vec4<f32> {
    // The edge fades over about a pixel: over half as much of the field as a pixel
    // spans, on either side of it, so that a stem of text two pixels wide is solid;
    // never over none, where the field is flat.
    let field = textureSample(distances, filtered, abs(corner.uv)).r;
    let half_pixel = max(0.5 * fwidth(field), 1e-3);
    let inside = smoothstep(0.5 - half_pixel, 0.5 + half_pixel, field);
    // What is soft has no edge: it is as see-through as the field says.
    return vec4(corner.color.rgb, corner.color.a * select(inside, field, corner.uv.x < 0.0));
}

// An opaque quad, solid: its colour, as `fs_main` would blend it, all of it.
@fragment
fn fs_opaque(corner: Corner) -> @location(0) vec4<f32> {
    return corner.color;
}
