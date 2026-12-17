// What the shell draws: quads, each two triangles of `scene.rs`'s vertices, in the
// shape the texture's distance field has where they sample it, blended over what is
// behind them by their alpha. A solid quad samples where the field is all inside.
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
    // The edge fades over about two pixels: over as much of the field as a pixel
    // spans, on either side of it; never over none, where the field is flat.
    let field = textureSample(distances, filtered, corner.uv).r;
    let pixel = max(fwidth(field), 1e-3);
    let inside = smoothstep(0.5 - pixel, 0.5 + pixel, field);
    return vec4(corner.color.rgb, corner.color.a * inside);
}
