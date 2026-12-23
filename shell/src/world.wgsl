// The world behind the panels: a floor, and a sky on a dome round the eye, each of two pictures.
// Colours are as the display takes them, not linear.

struct World {
    // What takes the world to clip space.
    clip: mat4x4<f32>,
    // Where the eye is, and how far the clouds have drifted, of their picture's width.
    eye: vec3<f32>,
    drift: f32,
    // The colour far things fade into.
    horizon: vec3<f32>,
    // How far the leaves sway from where they rest, of their picture's size.
    sway: vec2<f32>,
}
// Given to the vertex shaders alone.
var<immediate> world: World;

@group(0) @binding(0) var first: texture_2d<f32>;
@group(0) @binding(1) var second: texture_2d<f32>;
@group(0) @binding(2) var repeated: sampler;

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) first: vec2<f32>,
    @location(1) second: vec2<f32>,
    // The colour of the haze before it, and how much of it there is.
    @location(2) haze: vec4<f32>,
}

@vertex
fn vs_floor(@location(0) at: vec3<f32>, @location(1) uv: vec2<f32>) -> Corner {
    // It thickens faster and faster, and leaves an eighth of what is 60 m away.
    let far = 0.024 * length(at - world.eye);
    return Corner(world.clip * vec4(at, 1.0), uv, 0.17 * at.xz + world.sway, vec4(world.horizon, 1.0 - exp(-far * far)));
}

@fragment
fn fs_floor(corner: Corner) -> @location(0) vec4<f32> {
    let lit = textureSample(first, repeated, corner.first).rgb * textureSample(second, repeated, corner.second).rgb;
    return vec4(mix(lit, corner.haze.rgb, corner.haze.a), 1.0);
}

@vertex
fn vs_sky(@location(0) at: vec3<f32>, @location(1) uv: vec2<f32>) -> Corner {
    let clouds = vec2(3.0 * uv.x + world.drift, 1.6 * uv.y);
    return Corner(world.clip * vec4(world.eye + at, 1.0), uv, clouds, vec4(0.0));
}

// The sky's alpha says how much room it has for clouds. Its picture is only ever enlarged, but
// right above, where all of a row meets: a smaller level there would mix in the horizon.
@fragment
fn fs_sky(corner: Corner) -> @location(0) vec4<f32> {
    let sky = textureSampleLevel(first, repeated, corner.first, 0.0);
    let clouds = textureSample(second, repeated, corner.second).r;
    return vec4(mix(sky.rgb, vec3(0.97, 0.97, 0.94), clouds * sky.a), 1.0);
}
