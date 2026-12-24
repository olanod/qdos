// What the shell draws: quads, each two triangles of `scene.rs`'s vertices, in the
// shape the atlas's distance field has where they sample it, blended over what is
// behind them by their alpha. The solid ones are drawn by `fs_opaque`, unsampled, and
// a picture, by `fs_picture`, samples itself.

struct Told {
    // What takes the quads' space to clip space.
    clip: mat4x4<f32>,
    // Of a picture's place, in a panel's pixels, and the radius of its corners.
    size: vec2<f32>,
    radius: f32,
}
var<immediate> told: Told;

// A signed distance field of one channel: 0.5 on a shape's edge, more inside; or a picture, its
// colours multiplied by its alpha.
@group(0) @binding(0) var texels: texture_2d<f32>;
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
    return Corner(told.clip * vec4(vertex.at, 1.0), vertex.uv, vertex.color);
}

@fragment
fn fs_main(corner: Corner) -> @location(0) vec4<f32> {
    // The edge fades over about a pixel: over half as much of the field as a pixel
    // spans, on either side of it, so that a stem of text two pixels wide is solid;
    // never over none, where the field is flat.
    let field = textureSample(texels, filtered, abs(corner.uv)).r;
    let half_pixel = max(0.5 * fwidth(field), 1e-3);
    // What is strong has it a texel further out, of the 12 from none of the field to all of it.
    let edge = select(0.5, 0.5 - 1.0 / 12.0, corner.uv.y < 0.0);
    let inside = smoothstep(edge - half_pixel, edge + half_pixel, field);
    // What is soft has no edge: it is as see-through as the field says.
    return vec4(corner.color.rgb, corner.color.a * select(inside, field, corner.uv.x < 0.0));
}

// An opaque quad, solid: its colour, as `fs_main` would blend it, all of it.
@fragment
fn fs_opaque(corner: Corner) -> @location(0) vec4<f32> {
    return corner.color;
}

// A picture, its corners round. It fills its place from the middle, and what of it is past that, as it
// has another shape, is left out. Its colours are divided by its alpha, as the blending multiplies them
// by that.
@fragment
fn fs_picture(corner: Corner) -> @location(0) vec4<f32> {
    let scale = told.size / vec2<f32>(textureDimensions(texels));
    let texel = textureSample(texels, filtered, 0.5 + (corner.uv - 0.5) * scale / max(scale.x, scale.y));
    // How far outside its edge it is, which fades over a pixel.
    let beyond = (abs(corner.uv - 0.5) - 0.5) * told.size + told.radius;
    let outside = length(max(beyond, vec2(0.0))) + min(max(beyond.x, beyond.y), 0.0) - told.radius;
    let covers = clamp(0.5 - outside / max(fwidth(outside), 1e-3), 0.0, 1.0);
    return vec4(texel.rgb / max(texel.a, 1e-3) * corner.color.rgb, texel.a * covers);
}
