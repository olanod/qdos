// What the shell draws, each shape as two triangles from its instance and vertex
// indices alone: instances 0 to PANELS - 1 are panels in a ring around the viewer,
// in the world, the first ahead of where the head faced at the start and the next
// ones turning left; instance PANELS is a marker on the head, ahead of the eyes.
// Each draw's `clip` takes its shapes' space to clip space. Distances are in metres.

const PANELS: u32 = 8u;
const TAU: f32 = 6.2831853;
const RADIUS: f32 = 2.5;
const HALF_WIDTH: f32 = 0.6;
const HALF_HEIGHT: f32 = 0.4;
const MARKER_AT: f32 = 1.5;
const MARKER_SIZE: f32 = 0.02;

var<immediate> clip: mat4x4<f32>;

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Corner {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let corner = corners[vertex];
    if instance >= PANELS {
        // A diamond.
        let at = vec2(corner.x - corner.y, corner.x + corner.y) * MARKER_SIZE;
        return Corner(clip * vec4(at, -MARKER_AT, 1.0), vec3(1.0, 0.85, 0.2));
    }
    let yaw = f32(instance) * TAU / f32(PANELS);
    let ahead = vec3(-sin(yaw), 0.0, -cos(yaw));
    let right = vec3(cos(yaw), 0.0, -sin(yaw));
    let at = ahead * RADIUS + right * corner.x * HALF_WIDTH + vec3(0.0, corner.y * HALF_HEIGHT, 0.0);
    // The first white; the others round the hues.
    var color = vec3(0.9);
    if instance > 0u {
        let hue = f32(instance) / f32(PANELS);
        color = 0.5 + 0.5 * cos(TAU * (hue + vec3(0.0, 0.333, 0.667)));
    }
    // Lighter at the top.
    return Corner(clip * vec4(at, 1.0), color * (0.8 + 0.2 * corner.y));
}

@fragment
fn fs_main(corner: Corner) -> @location(0) vec4<f32> {
    return vec4<f32>(corner.color, 1.0);
}
