// One triangle, turned by `scene.angle` about the screen's centre, its corners red,
// green and blue. `scene.aspect` is the screen's width over its height, so that it
// keeps its shape.

struct Scene {
    angle: f32,
    aspect: f32,
}

var<immediate> scene: Scene;

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> Corner {
    let turn = scene.angle + f32(index) * 2.0943951;
    let at = 0.6 * vec2<f32>(sin(turn) / scene.aspect, cos(turn));
    var color = vec3<f32>(0.0);
    color[index] = 1.0;
    return Corner(vec4<f32>(at, 0.0, 1.0), color);
}

@fragment
fn fs_main(corner: Corner) -> @location(0) vec4<f32> {
    return vec4<f32>(corner.color, 1.0);
}
