// What the shell draws: quads, each two triangles of `scene.rs`'s vertices, in the
// shape the atlas's distance field has where they sample it, blended over what is
// behind them by their alpha. The solid ones are drawn by `fs_opaque`, unsampled, and
// a picture, by `fs_picture`, samples itself. Those of a view on a thing's screen, by `vs_screen` and `fs_screen`,
// solid or not, are some way behind an opening, and only what an eye sees through that shows.

struct Told {
    // What takes the quads' space to clip space.
    clip: mat4x4<f32>,
    // Of a picture's place, in a panel's pixels, or of an opening, whose middle is on the z axis, in the quads' own
    // space; and the radius of its corners.
    size: vec2<f32>,
    radius: f32,
    // How much of what is behind the opening shows, where the eye is in the quads' space, and the opening's z.
    shows: f32,
    eye: vec3<f32>,
    opening: f32,
    // The colour of the ground of that.
    ground: vec4<f32>,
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
    return inked(corner.uv, corner.color);
}

fn inked(uv: vec2<f32>, color: vec4<f32>) -> vec4<f32> {
    // The edge fades over about a pixel: over half as much of the field as a pixel
    // spans, on either side of it, so that a stem of text two pixels wide is solid;
    // never over none, where the field is flat.
    let field = textureSample(texels, filtered, abs(uv)).r;
    let half_pixel = max(0.5 * fwidth(field), 1e-3);
    // What is strong has it a texel further out, of the 12 from none of the field to all of it.
    let edge = select(0.5, 0.5 - 1.0 / 12.0, uv.y < 0.0);
    let inside = smoothstep(edge - half_pixel, edge + half_pixel, field);
    // What is soft has no edge: it is as see-through as the field says.
    return vec4(color.rgb, color.a * select(inside, field, uv.x < 0.0));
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
    let covers = covers(outside((corner.uv - 0.5) * told.size));
    return vec4(texel.rgb / max(texel.a, 1e-3) * corner.color.rgb, texel.a * covers);
}

// How far outside the size told it is, so far from the middle of that, with corners of the radius told.
fn outside(at: vec2<f32>) -> f32 {
    let beyond = abs(at) - 0.5 * told.size + told.radius;
    return length(max(beyond, vec2(0.0))) + min(max(beyond.x, beyond.y), 0.0) - told.radius;
}

// How much of a pixel is within: the edge fades over one.
fn covers(outside: f32) -> f32 {
    return clamp(0.5 - outside / max(fwidth(outside), 1e-6), 0.0, 1.0);
}

struct Behind {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Where the eye sees it through the opening.
    @location(2) through: vec2<f32>,
    // Where in its quad it is, from the top left.
    @location(3) part: vec2<f32>,
}

@vertex
fn vs_screen(vertex: Vertex, @builtin(vertex_index) index: u32) -> Behind {
    // As `quad` in `scene.rs` has the corners.
    var corners = array(vec2(0.0, 1.0), vec2(1.0, 1.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(0.0, 0.0));
    let part = (told.eye.z - told.opening) / (told.eye.z - vertex.at.z);
    let through = mix(told.eye.xy, vertex.at.xy, part);
    // As far away as can be: under all that is on the panels.
    let at = told.clip * vec4(vertex.at, 1.0);
    let position = vec4(at.xy, 1e-6 * at.w, at.w);
    return Behind(position, vertex.uv, vertex.color, through, corners[index % 6u]);
}

@fragment
fn fs_screen(behind: Behind) -> @location(0) vec4<f32> {
    let ink = inked(behind.uv, behind.color);
    // A solid quad says how large it is, and has a pixel more all around.
    let size = max(behind.uv - 2.0, vec2(0.0));
    let within = 0.5 * size - abs(behind.part - 0.5) * (size + 2.0);
    let pixels = clamp(within / max(fwidth(behind.part) * (size + 2.0), vec2(1e-6)) + 0.5, vec2(0.0), vec2(1.0));
    let alpha = select(ink.a, behind.color.a * pixels.x * pixels.y, behind.uv.x >= 2.0);
    let outside = outside(behind.through);
    // In the shade of the edge, the more the nearer to it.
    let shade = 0.6 * smoothstep(-0.12 * told.radius, 0.0, outside);
    // The ground comes first, and then all else out of its colour: half see-through, it would show how it is put
    // together.
    let come = clamp(2.0 * told.shows - vec2(0.0, 1.0), vec2(0.0), vec2(1.0));
    let is_ground = all(abs(ink.rgb - told.ground.rgb) < vec3(1e-3));
    let shows = select(select(0.0, 1.0, come.y > 0.0), come.x, is_ground);
    let color = mix(told.ground.rgb, ink.rgb, come.y);
    return vec4((1.0 - shade) * color, alpha * covers(outside) * shows);
}
