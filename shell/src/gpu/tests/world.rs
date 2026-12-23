//! The world as a window shows it, behind the panels.

use std::f32::consts::{FRAC_PI_2, PI};

use scenery::Textures;

use super::{pictures::write, *};
use crate::{
    gpu::world::World,
    views::{
        Views,
        tests::{at_rest, stopped},
    },
};

/// A window's size, and its field of view, which shows a panel and a little around it.
const SIZE: [u32; 2] = [1280, 800];
const FOV: f32 = 0.7034;

/// So far left the window shows half of the first panel, and what is beside it.
const ASIDE: f32 = 0.4;

fn turned(left: f32) -> Quat {
    Quat::from_rotation_vector([0.0, left, 0.0])
}

/// What the window shows of `scene`, before the `world`, if any: the colour of each pixel.
fn shown(card: &OwnedFd, gpu: &Gpu, scene: &Scene, world: Option<&World>) -> impl Fn(u32, u32) -> [u8; 3] {
    let (mut target, pixel) = buffer(card, gpu, SIZE[0], SIZE[1]);
    // SAFETY: as in `Gpu::draw`.
    unsafe {
        gpu.record(&mut target, scene, world, vk::ImageLayout::GENERAL, vk::QUEUE_FAMILY_FOREIGN_EXT).unwrap();
        gpu.submit(&target, &[]).unwrap();
        wait(&gpu.device, target.drawn).unwrap();
    }
    pixel
}

/// The world is behind the panels, and behind a box that is lower than its floor: these show as
/// they do without it, and it shows all around them.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_world_is_behind_all() {
    let (card, gpu) = open();
    let world = World::new(&gpu, &Textures::compute()).unwrap();
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| at_rest().0));
    let boxes = [cuboid([-3.1, -2.0, -7.4], Quat::IDENTITY, [2.0; 3], [200, 30, 30])];
    let boxes = [&boxes[..]];
    let mut scene = Scene::new(Duration::ZERO, turned(ASIDE), FOV, None, &panels);
    scene.boxes.extend(boxes);
    // What no quad and no box has.
    scene.background = [1.0, 0.0, 1.0, 1.0];
    let [without, with] = [None, Some(&world)].map(|world| shown(&card, &gpu, &scene, world));
    let (mut behind, mut same, mut edges) = (0, 0, 0);
    for (x, y) in (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))) {
        match (without(x, y), with(x, y)) {
            ([255, 0, 255], with) => {
                assert_ne!(with, [255, 0, 255], "nothing behind {x} {y}");
                behind += 1;
            }
            (without, with) if without == with => same += 1,
            // Where a corner or a letter ends, it is blended with what is behind.
            _ => edges += 1,
        }
    }
    assert!(behind > 100_000 && same > 200_000 && edges < 5_000, "{behind} {same} {edges}");
}

/// Pictures of it, for someone to look at: behind the shell's own lines, and all around.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_world_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let world = World::new(&gpu, &Textures::compute()).unwrap();
    let nothing = Panels::default();
    let stopped = std::array::from_fn(|panel| (panel == 0).then(stopped));
    let empty = Views::default().shown();
    let views = [
        ("world-stopped", &stopped, turned(0.0)),
        ("world-empty", &empty, turned(0.0)),
        ("world-aside", &stopped, turned(ASIDE)),
        ("world-right", &nothing, turned(-FRAC_PI_2)),
        ("world-behind", &nothing, turned(PI)),
        ("world-left", &nothing, turned(FRAC_PI_2)),
        ("world-above", &nothing, Quat::from_rotation_vector([FRAC_PI_2, 0.0, 0.0])),
    ];
    for (name, panels, head) in views {
        let scene = Scene { reticle: false, ..Scene::new(Duration::ZERO, head, FOV, None, panels) };
        write(name, SIZE, shown(&card, &gpu, &scene, Some(&world)));
    }
}
