// The world behind the panels: a floor, and a sky on a dome round the eye, each of two pictures;
// and things, each lit as a picture of the light says.
// Colours are as the display takes them, not linear.

struct World {
    // What takes the world to clip space.
    clip: mat4x4<f32>,
    // Where the eye is, and how far the clouds have drifted, of their picture's width.
    eye: vec3<f32>,
    drift: f32,
    // The colour far things fade into.
    horizon: vec3<f32>,
    // How far down the sky's picture shows, of its height. Below that it stays as it is there, and
    // fades into the horizon.
    sky_to: f32,
    // How far the leaves sway from where they rest, of their picture's size.
    sway: vec2<f32>,
    // How much of a haze is before all of it, near and far, as the world changes place in it.
    gone: f32,
}
// Given to the vertex shaders alone.
var<immediate> world: World;

@group(0) @binding(0) var tiles: texture_2d<f32>;
@group(0) @binding(1) var leaves: texture_2d<f32>;
@group(0) @binding(2) var sky: texture_2d<f32>;
@group(0) @binding(3) var clouds: texture_2d<f32>;
@group(0) @binding(4) var light: texture_2d<f32>;
@group(0) @binding(5) var repeated: sampler;

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) first: vec2<f32>,
    @location(1) second: vec2<f32>,
    // The colour of the haze before it, and how much of it there is.
    @location(2) haze: vec4<f32>,
}

// How much haze is before what is at `at`.
fn hazed(at: vec3<f32>) -> f32 {
    return haze(at - world.eye, world.gone);
}

// How much there is on this way from the eye, with so much of it near and far. It thickens faster and faster, and
// leaves an eighth of what is 60 m away; but it lies low, and every 4 m above the eye it is thinner by two thirds.
fn haze(way: vec3<f32>, gone: f32) -> f32 {
    let up = max(way.y / 4.0, 0.001);
    // How thick it is on the way there, on average.
    let far = 0.024 * length(way) * (1.0 - exp(-up)) / up;
    return 1.0 - (1.0 - gone) * exp(-far * far);
}

@vertex
fn vs_floor(@location(0) at: vec3<f32>, @location(1) uv: vec2<f32>) -> Corner {
    return Corner(world.clip * vec4(at, 1.0), uv, 0.17 * at.xz + world.sway, vec4(world.horizon, hazed(at)));
}

@fragment
fn fs_floor(corner: Corner) -> @location(0) vec4<f32> {
    let lit = textureSample(tiles, repeated, corner.first).rgb * textureSample(leaves, repeated, corner.second).rgb;
    return vec4(mix(lit, corner.haze.rgb, corner.haze.a), 1.0);
}

@vertex
fn vs_sky(@location(0) at: vec3<f32>, @location(1) uv: vec2<f32>) -> Corner {
    let clouds = vec2(3.0 * uv.x + world.drift, 1.6 * uv.y);
    let haze = mix(smoothstep(world.sky_to - 0.1, world.sky_to + 0.2, uv.y), 1.0, world.gone);
    let clear = vec2(uv.x, min(uv.y, world.sky_to));
    return Corner(world.clip * vec4(world.eye + at, 1.0), clear, clouds, vec4(world.horizon, haze));
}

// The sky's alpha says how much room it has for clouds.
@fragment
fn fs_sky(corner: Corner) -> @location(0) vec4<f32> {
    let clear = textureSample(sky, repeated, corner.first);
    let cloud = textureSample(clouds, repeated, corner.second).r;
    let clouded = mix(clear.rgb, vec3(0.97, 0.97, 0.94), cloud * clear.a);
    return vec4(mix(clouded, corner.haze.rgb, corner.haze.a), 1.0);
}

struct Shaded {
    @builtin(position) position: vec4<f32>,
    // Where in the spot, 1 from its middle at its edge.
    @location(0) out: vec2<f32>,
    @location(1) dark: f32,
}

@vertex
fn vs_shade(@location(0) at: vec3<f32>, @location(1) out: vec2<f32>, @location(2) dark: f32) -> Shaded {
    return Shaded(world.clip * vec4(at, 1.0), out, dark * (1.0 - hazed(at)));
}

@fragment
fn fs_shade(shaded: Shaded) -> @location(0) vec4<f32> {
    let within = max(1.0 - dot(shaded.out, shaded.out), 0.0);
    return vec4(0.06, 0.09, 0.10, shaded.dark * within * within);
}

struct Lit {
    @builtin(position) position: vec4<f32>,
    // What the light multiplies; and the haze before it, with how much of the thing shows through that.
    @location(0) color: vec3<f32>,
    @location(1) haze: vec4<f32>,
    // Where in the light's picture it is.
    @location(2) faces: vec2<f32>,
}

// A corner of a thing, in the frame of its part. The alpha of `color` is which of the light's balls it is lit as.
struct Point {
    @location(0) at: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
}

// Where a part is in the world: its origin, and its axes from there.
struct Place {
    @location(3) origin: vec3<f32>,
    @location(4) x: vec3<f32>,
    @location(5) y: vec3<f32>,
    @location(6) z: vec3<f32>,
}

@vertex
fn vs_thing(point: Point, place: Place) -> Lit {
    let at = place.origin + mat3x3(place.x, place.y, place.z) * point.at;
    // What is flat on the part is so in the world, however unevenly its axes are scaled: as in `boxes.wgsl`, but
    // that they may be scaled in several parts in a row, which is too much for a product of two of them, squared.
    let scale = vec3(length(place.x), length(place.y), length(place.z));
    let x = place.x / scale.x;
    let y = place.y / scale.y;
    let z = place.z / scale.z;
    let facing = mat3x3(cross(y, z) / scale.x, cross(z, x) / scale.y, cross(x, y) / scale.z);
    let normal = normalize(facing * point.normal);
    // Across and up on the ball, whose middle faces the eye.
    let to_eye = normalize(world.eye - at);
    // Straight above or below the eye any way across will do.
    let level = vec3(to_eye.z, 0.0, -to_eye.x);
    let right = select(vec3(1.0, 0.0, 0.0), normalize(level), dot(level, level) > 1e-9);
    let up = cross(to_eye, right);
    var faces = vec2(dot(normal, right), -dot(normal, up));
    // Round the edge of a thing, a corner may face away.
    if dot(normal, to_eye) < 0.0 {
        faces /= max(length(faces), 1e-4);
    }
    let ball = 0.5 + 0.47 * faces;
    let haze = hazed(at);
    return Lit(
        world.clip * vec4(at, 1.0),
        2.0 * (1.0 - haze) * point.color.rgb,
        vec4(haze * world.horizon, 1.0 - haze),
        vec2((round(255.0 * point.color.a) + ball.x) / 4.0, ball.y),
    );
}

@fragment
fn fs_thing(lit: Lit) -> @location(0) vec4<f32> {
    let falls = textureSample(light, repeated, lit.faces);
    return vec4(lit.color * falls.rgb + falls.a * lit.haze.a + lit.haze.rgb, 1.0);
}

// Nothing: what is on the plane behind shows there.
@fragment
fn fs_hole() -> @location(0) vec4<f32> {
    return vec4(0.0);
}

// A picture that fills a thing's screen, which is drawn over that.
struct Hung {
    clip: mat4x4<f32>,
    // The eye, the haze near and far, and its colour, as `World` has them.
    eye: vec3<f32>,
    gone: f32,
    horizon: vec4<f32>,
    // How far across the picture, and how far down, a place in the screen's part is, from 0 to 1.
    across: vec4<f32>,
    down: vec4<f32>,
}
var<immediate> hung: Hung;

// Its colours are multiplied by its alpha.
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var clamped: sampler;

struct OnPicture {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // The screen's own colour.
    @location(1) color: vec3<f32>,
    @location(2) haze: f32,
}

@vertex
fn vs_picture(point: Point, place: Place) -> OnPicture {
    let at = place.origin + mat3x3(place.x, place.y, place.z) * point.at;
    let here = vec4(point.at, 1.0);
    let uv = vec2(dot(hung.across, here), dot(hung.down, here));
    return OnPicture(nearer(hung.clip * vec4(at, 1.0)), uv, point.color.rgb, haze(at - hung.eye, hung.gone));
}

// It gives its own light, as a screen does.
@fragment
fn fs_picture(on: OnPicture) -> @location(0) vec4<f32> {
    let texel = textureSample(picture, clamped, on.uv);
    return vec4(mix(texel.rgb + (1.0 - texel.a) * on.color, hung.horizon.rgb, on.haze), 1.0);
}

// Three parts in ten thousand nearer than the screen that is at `position`: over that, and up to 60 m away under what
// is 2 cm before it. At 200 m, as far as a thing may reach, that is still two steps of a depth of 24 bits.
fn nearer(position: vec4<f32>) -> vec4<f32> {
    return vec4(position.xy, 1.0003 * position.z, position.w);
}

// The ground of a view on a thing's screen, which is drawn over that.
struct Pane {
    clip: mat4x4<f32>,
    // How far to the right of the screen's middle, and how far up, a place in its part is.
    right: vec4<f32>,
    up: vec4<f32>,
    size: vec2<f32>,
    // Of its corners.
    radius: f32,
    shows: f32,
    color: vec4<f32>,
}
var<immediate> pane: Pane;

struct Within {
    @builtin(position) position: vec4<f32>,
    // From the screen's middle.
    @location(0) at: vec2<f32>,
}

@vertex
fn vs_pane(point: Point, place: Place) -> Within {
    let at = place.origin + mat3x3(place.x, place.y, place.z) * point.at;
    let here = vec4(point.at, 1.0);
    return Within(nearer(pane.clip * vec4(at, 1.0)), vec2(dot(pane.right, here), dot(pane.up, here)));
}

// In the shade of the edge, the more the nearer to it.
@fragment
fn fs_pane(within: Within) -> @location(0) vec4<f32> {
    let beyond = abs(within.at) - 0.5 * pane.size + pane.radius;
    let outside = length(max(beyond, vec2(0.0))) + min(max(beyond.x, beyond.y), 0.0) - pane.radius;
    let shade = 0.6 * smoothstep(-0.12 * pane.radius, 0.0, outside);
    return vec4((1.0 - shade) * pane.color.rgb, pane.shows);
}
