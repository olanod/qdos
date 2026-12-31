//! The world as a window shows it, behind the panels.

use std::{
    array,
    f32::consts::{FRAC_PI_2, PI},
    iter,
    ops::Range,
    thread,
    time::Instant,
};

use models::{Detail, Group, Material, Model, Part, Placed, Pose};
use panels::{Kept, Layout};
use s4_conduit::{
    Bytes,
    s4_protocol::MainAlign,
    s4_rui::{self, TextVariant, View, view},
    world::{FLOOR, Plays},
};
use scenery::Textures;
use speech::Language;

use super::{
    pictures::{painted, write},
    *,
};
use crate::{
    gpu::{
        Fills, Glass, Small, board,
        moves::tests::clip,
        sight::Seen,
        world::{
            Thing,
            tests::{RED, cube, instances},
        },
    },
    scene::{Leans, MARKER_UP, Marked},
    views::{
        Views,
        tests::{at_rest, stopped},
    },
    voice::{Marker, Why},
    watch::{Gives, Step},
};

/// A window's size, and its field of view, which shows a panel and a little around it.
const SIZE: [u32; 2] = [1280, 800];
const FOV: f32 = 0.7034;

/// So far left the window shows half of the first panel, and what is beside it.
const ASIDE: f32 = 0.4;

fn turned(left: f32) -> Quat {
    Quat::from_rotation_vector([0.0, left, 0.0])
}

/// The world without a thing, all of it on the GPU.
fn world(card: &OwnedFd, gpu: &Gpu) -> Arc<World> {
    begun(card, gpu, &Things::default())
}

/// The world with a cube in it, all of it on the GPU.
fn with_a_cube(card: &OwnedFd, gpu: &Gpu) -> Arc<World> {
    begun(card, gpu, &Things::new(true, [a_cube()]))
}

/// The world that begins with these things, all of it on the GPU.
fn begun(card: &OwnedFd, gpu: &Gpu, things: &Things) -> Arc<World> {
    there(card, gpu, made(&mut Backdrop::begin(gpu, things), things))
}

/// A cube half a metre wide that glows red: half a metre over the floor, and nearer than the first
/// panel, whose left corner it is before.
fn a_cube() -> Thing {
    let (model, group) = cube(Material::Glows, Detail::High);
    let pose = Pose { at: [-1.1, -0.7, -1.9], scale: [0.5; 3], ..Pose::IDENTITY };
    Thing { node: 0, nth: 0, model: Arc::new(model), groups: vec![Arc::new(group)], pose, in_sky: false }
}

/// The same of so many triangles that leaving them out makes room.
fn a_heavy_cube() -> Thing {
    let cube = a_cube();
    let group = Group { triangles: cube.groups[0].triangles.repeat(400), ..Group::clone(&cube.groups[0]) };
    Thing { groups: vec![Arc::new(group)], ..cube }
}

/// The first world that `backdrop` makes, for `things`.
fn made(backdrop: &mut Backdrop, things: &Things) -> Arc<World> {
    loop {
        assert!(backdrop.again().is_some(), "none is made");
        if let Some(world) = backdrop.world(Some(things)) {
            return world.clone();
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The world after the `last`, which shows until then.
fn next(backdrop: &mut Backdrop, things: &Things, last: &Arc<World>) -> Arc<World> {
    loop {
        let world = backdrop.world(Some(things)).unwrap();
        if !Arc::ptr_eq(world, last) {
            return world.clone();
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// This world, once frames have copied all of it to the GPU.
fn there(card: &OwnedFd, gpu: &Gpu, world: Arc<World>) -> Arc<World> {
    let (mut target, _) = buffer(card, gpu, 64, 64);
    let scene = Scene::new(Duration::ZERO, turned(0.0), FOV, None, &[const { None }; PANELS]);
    while !world.is_there() {
        drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    }
    world
}

/// What the window shows of `scene`, before the `world`, if any: the colour of each pixel.
fn shown(card: &OwnedFd, gpu: &Gpu, scene: &Scene, world: Option<&Arc<World>>) -> impl Fn(u32, u32) -> [u8; 3] {
    let (mut target, pixel) = buffer(card, gpu, SIZE[0], SIZE[1]);
    drawn(gpu.draw(&mut target, scene, world).unwrap());
    pixel
}

/// The world is behind the panels, a thing nearer than they are too, and behind a box that is lower
/// than its floor: these show as they do without it, and it shows all around them.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_world_is_behind_all() {
    let (card, gpu) = open();
    let world = with_a_cube(&card, &gpu);
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| at_rest().0));
    let boxes = [cuboid([-3.1, -2.0, -7.4], Quat::IDENTITY, [2.0; 3], RED)];
    let boxes = [&boxes[..]];
    let mut scene = Scene::new(Duration::ZERO, turned(ASIDE), FOV, None, &panels);
    scene.boxes.extend(boxes);
    // What no quad and no box has.
    scene.background = [1.0, 0.0, 1.0, 1.0];
    let [without, with] = [None, Some(&world)].map(|world| shown(&card, &gpu, &scene, world));
    let (mut behind, mut red, mut same, mut edges) = (0, 0, 0, 0);
    for (x, y) in (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))) {
        match (without(x, y), with(x, y)) {
            ([255, 0, 255], with) => {
                assert_ne!(with, [255, 0, 255], "nothing behind {x} {y}");
                behind += 1;
                red += usize::from(near(with, RED));
            }
            (without, with) if without == with => same += 1,
            // Where a corner or a letter ends, it is blended with what is behind.
            _ => edges += 1,
        }
    }
    assert!(behind > 100_000 && red > 5_000 && same > 200_000 && edges < 5_000, "{behind} {red} {same} {edges}");
}

/// Drawn apart, at half the size, and the frame laid over it as planes do, all is as in one
/// frame, for both eyes: where the panels are solid; where the world shows, a pixel of it being
/// as four of the frame's are on the whole, and more so than of those beside them; and where it
/// shows through what is before it, dark or light.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_world_apart_shows_as_in_one_frame() {
    let (card, gpu) = open();
    let world = with_a_cube(&card, &gpu);
    let [width, height] = [2560, 720];
    let mut shown = at_rest().0;
    let veil = |left, color| {
        let rect = [[left, 0.0], [left + 200.0, 400.0]];
        panels::Quad::new(rect, panels::SOLID, color)
    };
    let veils = [veil(-500.0, [0, 0, 0, 90]), veil(-300.0, [255, 255, 255, 170])];
    let veils = Level { ink: placed(0, &veils), ..Level::default() };
    shown.levels = shown.levels.iter().cloned().chain([veils]).collect();
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| shown.clone()));
    let scene = Scene::new(Duration::ZERO, turned(ASIDE), FOV, Some([width, height]), &panels);
    let (dmabuf, frame, shows) = dumb(&card, width, height);
    let mut target = gpu.target(dmabuf, frame.size, width, height, frame.pitch).unwrap();
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    let pixels = || -> Vec<[u8; 4]> {
        (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| shows(x, y)).collect()
    };
    let whole = pixels();
    let (dmabuf, half, behind) = dumb(&card, width / 2, height / 2);
    gpu.apart(&mut target, dmabuf, half.size, width / 2, height / 2, half.pitch).unwrap();
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    let over = pixels();
    let halves = || (1..height / 2 - 1).flat_map(|y| (1..width / 2 - 1).map(move |x| (x, y)));
    let four = |x, y| [[0, 0], [1, 0], [0, 1], [1, 1]].map(|[i, j]| ((2 * y + j) * width + 2 * x + i) as usize);
    let clear: Vec<_> = halves().filter(|&(x, y)| four(x, y).iter().all(|&at| over[at] == [0; 4])).collect();
    // How far the world is from the frame's, so many pixels aside.
    let off = |aside: [i32; 2]| -> f64 {
        let off = clear.iter().map(|&(x, y)| {
            let was = four(x, y).iter().map(|&at| f64::from(whole[at][1])).sum::<f64>() / 4.0;
            (was - f64::from(behind(x.strict_add_signed(aside[0]), y.strict_add_signed(aside[1]))[1])).abs()
        });
        off.sum::<f64>() / clear.len() as f64
    };
    let there = off([0, 0]);
    assert!(clear.len() > 200_000 && there < 1.5, "{} {there}", clear.len());
    assert!([[1, 0], [-1, 0], [0, 1], [0, -1]].into_iter().all(|aside| off(aside) > there), "{there}");
    let solid = || (0..over.len()).filter(|&at| over[at][3] == 255);
    let rgb = |[r, g, b, _]: [u8; 4]| [r, g, b];
    assert!(solid().count() > 200_000 && solid().all(|at| near(rgb(over[at]), rgb(whole[at]))));
    let through = || (0..over.len()).filter(|&at| (1..255).contains(&over[at][3]));
    let as_whole = |at: usize| {
        let [x, y] = [at as u32 % width, at as u32 / width];
        let world = f64::from(behind(x / 2, y / 2)[1]) * (1.0 - f64::from(over[at][3]) / 255.0);
        (f64::from(over[at][1]) + world - f64::from(whole[at][1])).abs() < 5.0
    };
    // But at the edge of the cube, which is as steps of twice the size.
    let not = through().filter(|&at| !as_whole(at)).count();
    assert!(through().count() > 100_000 && not < 200, "{not}");
    // Without a world the background is there alone, from the first frame on; and then it is back as it
    // was, however often it goes.
    for _ in 0..10 {
        for _ in 0..2 {
            drawn(gpu.draw(&mut target, &scene, None).unwrap());
            assert!(halves().all(|(x, y)| near(rgb(behind(x, y)), DARK)));
        }
        drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
        assert_eq!(off([0, 0]), there);
    }
    // And all in one frame again, it is as it was.
    gpu.whole(&mut target).unwrap();
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    assert!(whole == pixels());
}

/// A world is copied a part a frame, by whichever target draws, also if some frames go without it:
/// until all of it is there the background shows alone, and then it is whole. It lasts as long as a
/// frame uses it.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_comes_a_part_a_frame() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let there = world(&card, &gpu);
    let whole = shown(&card, &gpu, &scene, Some(&there));
    let none = Things::default();
    let mut backdrop = Backdrop::begin(&gpu, &none);
    while backdrop.world(Some(&none)).is_none() {
        assert_eq!(backdrop.again(), Some(Duration::from_millis(100)));
        thread::sleep(Duration::from_millis(1));
    }
    let mut targets = [(); 2].map(|()| buffer(&card, &gpu, SIZE[0], SIZE[1]));
    let mut frames = 0;
    while backdrop.again() == Some(Duration::ZERO) {
        let (target, pixel) = &mut targets[frames % 2];
        let world = backdrop.world(Some(&none)).filter(|_| frames % 5 != 4);
        drawn(gpu.draw(target, &scene, world).unwrap());
        assert!((0..SIZE[1]).all(|y| near(pixel(640, y), DARK)), "{frames}");
        frames += 1;
    }
    // 31 MB, of at most 1 MB a frame, in four of five.
    assert!((38..60).contains(&frames), "{frames}");
    let held = Arc::downgrade(backdrop.world(Some(&none)).unwrap());
    let (target, pixel) = &mut targets[0];
    let frame = gpu.draw(target, &scene, backdrop.world(Some(&none))).unwrap();
    drop(backdrop);
    drawn(frame);
    assert!((0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))).all(|(x, y)| pixel(x, y) == whole(x, y)));
    // The last frames that used it let go of it as the next are drawn.
    assert!(held.upgrade().is_some());
    for (target, _) in &mut targets {
        drawn(gpu.draw(target, &scene, None).unwrap());
    }
    assert!(held.upgrade().is_none());
}

/// Targets are let go of as a display is set up afresh, apart or not, and also while their last frame copies a part of
/// the world: that is copied on by the next ones, and shows there whole. Nothing of them stays.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_outlasts_the_targets_that_it_was_shown_on() {
    let (card, gpu) = open();
    let [width, height] = SIZE;
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let there = world(&card, &gpu);
    let whole = shown(&card, &gpu, &scene, Some(&there));
    let none = Things::default();
    let world = made(&mut Backdrop::begin(&gpu, &none), &none);
    let mut held = Arc::strong_count(&gpu.device);
    let mut targets = 0;
    while !world.is_there() {
        let (mut target, _) = buffer(&card, &gpu, width, height);
        if targets % 2 == 0 {
            let (dmabuf, half, _) = dumb(&card, width / 2, height / 2);
            gpu.apart(&mut target, dmabuf, half.size, width / 2, height / 2, half.pitch).unwrap();
        }
        for _ in 0..3 {
            gpu.draw(&mut target, &scene, Some(&world)).unwrap();
        }
        gpu.free(target).unwrap();
        // Fewer as the world's parts are copied, and never more.
        let still = Arc::strong_count(&gpu.device);
        assert!(still <= held, "{still} of {held}");
        held = still;
        targets += 1;
    }
    assert!(targets > 5, "{targets}");
    let (mut target, pixel) = buffer(&card, &gpu, width, height);
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    assert!((0..height).flat_map(|y| (0..width).map(move |x| (x, y))).all(|(x, y)| pixel(x, y) == whole(x, y)));
}

/// A world that is let go of while it is made leaves no thread that still has the driver at work; nor do
/// things that come and go faster than worlds of them are made.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn no_world_is_made_past_its_end() {
    let (_, gpu) = open();
    let held = Arc::strong_count(&gpu.device);
    let none = Things::default();
    let backdrop = Backdrop::begin(&gpu, &none);
    assert!(Arc::strong_count(&gpu.device) > held);
    drop(backdrop);
    assert_eq!(Arc::strong_count(&gpu.device), held);
    let mut backdrop = Backdrop::begin(&gpu, &none);
    drop(made(&mut backdrop, &none));
    for _ in 0..50 {
        backdrop.world(Some(&Things::new(true, [a_cube()])));
        assert!(backdrop.world(None).is_none());
    }
    drop(backdrop);
    assert_eq!(Arc::strong_count(&gpu.device), held);
}

/// A view for the screen of a `board`, the thing of the node 0.
fn a_view(model: &Model, groups: &[Arc<Group>]) -> Arc<Small> {
    let glass = Glass::of(model, groups, "front", 18).unwrap();
    let view = a_page(&glass).draw(&mut Kept::default());
    Arc::new(Small::new(0, glass, 0, view.levels()))
}

/// The page that this has on that screen.
fn a_page(glass: &Glass) -> Layout {
    let page = view::column()
        .gap(0.5)
        .justify(MainAlign::Center)
        .child(view::text("Watering 2 of 5").variant(TextVariant::Strong))
        .text("Beans are next.")
        .button("The plan", ());
    let root = Box::new(View::new(page).into_protocol());
    let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
    Layout::new(&document, glass.room()).clear()
}

/// Has the world, in which something is sharp, leave out that.
fn softens(world: &World) {
    let gives = world.gives();
    assert!(gives.steps.contains(&Step::Sharp));
    world.leaves(vec![Step::Sharp], None, &gives);
}

/// Has the world leave out the first of the steps that it gives, so many: which these are.
fn gives_way(world: &World, steps: usize) -> Vec<Step> {
    let gives = world.gives();
    world.leaves(gives.steps[..steps].to_vec(), None, &gives);
    gives.steps
}

/// A thing that had a view is not left out in the next world either, which is made as none shows. And a view needs its
/// screen in the detail that its thing is drawn in.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_view_goes_with_its_screen() {
    let (card, gpu) = open();
    let (mut model, groups) = board();
    let groups = groups.map(Arc::new);
    let small = a_view(&model, &groups);
    let pose = Pose { at: [0.0, -1.0, -2.3], ..Pose::IDENTITY };
    let on = |model| Thing { node: 0, nth: 0, model: Arc::new(model), groups: groups.to_vec(), pose, in_sky: false };
    let all = || [on(board().0), Thing { node: 1, nth: 1, ..a_heavy_cube() }];
    let (mut with, without) = (Things::new(true, all()), Things::new(true, all()));
    with.small = Some(small.clone());
    let mut backdrop = Backdrop::begin(&gpu, &with);
    let first = made(&mut backdrop, &with);
    let then = next(&mut backdrop, &without, &first);
    for world in [&first, &then] {
        let Gives { steps, kept, .. } = world.gives();
        assert_eq!((steps, kept), (vec![Step::Shades, Step::Thing(1)], vec![0]));
    }
    // Near by it is drawn in high detail, and its screen is there in low only.
    model.groups[1].detail = Detail::Low;
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let [bare, world] = [None, Some(small)].map(|small| {
        let mut things = Things::new(true, [on(model.clone())]);
        things.small = small;
        let world = begun(&card, &gpu, &things);
        let pixel = shown(&card, &gpu, &scene, Some(&world));
        (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect::<Vec<_>>()
    });
    assert!(bare == world);
}

/// A small view shows on a thing's screen, within its round edge, and not on the panel; and as the head moves by parts
/// of a pixel it is as bright, from the front and from aside. Pictures of it for someone to look at.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_view_shows_on_a_things_screen() {
    let (card, gpu) = open();
    let (model, groups) = board();
    let (model, groups) = (Arc::new(model), groups.map(Arc::new));
    let small = a_view(&model, &groups);
    let nothing = Panels::default();
    for (name, turn) in [("on-screen", 0.0_f32), ("on-screen-aside", 0.5)] {
        let (sin, cos) = (turn / 2.0).sin_cos();
        let pose = Pose { at: [0.0, -1.0, -2.3], turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY };
        let thing = Thing { node: 0, nth: 0, model: model.clone(), groups: groups.to_vec(), pose, in_sky: false };
        let mut things = Things::new(true, [thing]);
        let bare = begun(&card, &gpu, &things);
        things.small = Some(small.clone());
        let world = begun(&card, &gpu, &things);
        let scene = |up: f32, right: f32| {
            let head = Quat::from_rotation_vector([up * FOV / 1510.0, right * FOV / 1510.0, 0.0]);
            Scene { reticle: None, ..Scene::new(Duration::ZERO, head, FOV, None, &nothing) }
        };
        // Of what is about the middle, where the screen is.
        let light = |world, scene: &Scene| {
            let pixel = shown(&card, &gpu, scene, Some(world));
            let all = (200..600).flat_map(|y| (300..980).map(move |x| (x, y)));
            all.map(|(x, y)| f64::from(pixel(x, y)[1])).sum::<f64>()
        };
        let ink = |scene: &Scene| light(&world, scene) - light(&bare, scene);
        let first = ink(&scene(0.0, 0.0));
        // Its ground, where nothing is on it.
        let [r, g, b, _] = Role::Panel.color();
        let at = shown(&card, &gpu, &scene(0.0, 0.0), Some(&world))(640, 690);
        assert!(at.iter().zip([r, g, b]).all(|(is, of)| is.abs_diff(of) < 3), "{name}: {at:?}");
        assert!(first > 1e6, "{first}");
        for n in 1..8 {
            let [up, right] = [n as f32 / 8.0, (3 * n % 8) as f32 / 8.0];
            let moved = ink(&scene(up, right));
            assert!((moved / first - 1.0).abs() < 0.01, "{name}, {up} {right}: {moved}, not {first}");
        }
        write(name, SIZE, shown(&card, &gpu, &scene(0.0, 0.0), Some(&world)));
    }
}

/// However far a world gives way, the thing with the view is drawn as before, also far behind others and with a screen
/// that is in high detail only, and who looks at its button and presses that does so at each step. So is the nearest
/// there, and one with a picture.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn what_one_looks_at_stays() {
    let (card, gpu) = open();
    let (mut model, groups) = board();
    let mut groups = groups.map(Arc::new).to_vec();
    model.groups.push(Placed { detail: Detail::Low, ..model.groups[0] });
    groups.push(groups[0].clone());
    stays_and_is_pressed(&card, &gpu, model, groups);
    // A glass alone, with nothing around it.
    let (mut model, [_, glass]) = board();
    model.groups.remove(0);
    stays_and_is_pressed(&card, &gpu, model, vec![Arc::new(glass)]);
}

/// That, with the view on the screen of this model.
fn stays_and_is_pressed(card: &OwnedFd, gpu: &Gpu, model: Model, groups: Vec<Arc<Group>>) {
    let small = a_view(&model, &groups);
    let pose = |at, size| Pose { at, scale: [size; 3], ..Pose::IDENTITY };
    let with_view =
        Thing { node: 0, nth: 0, model: Arc::new(model), groups, pose: pose([0.0, -1.0, -3.6], 1.0), in_sky: false };
    let (mut both, group) = cube(Material::Glows, Detail::High);
    both.groups.push(Placed { detail: Detail::Low, ..both.groups[0] });
    // So many triangles that leaving them out makes room, in either detail.
    let groups = [800, 400].map(|times| Group { triangles: group.triangles.repeat(times), ..group.clone() });
    let (both, groups) = (Arc::new(both), groups.map(Arc::new).to_vec());
    let of_both = |node: u64, at, size| {
        let groups = groups.clone();
        Thing { node, nth: node as usize, model: both.clone(), groups, pose: pose(at, size), in_sky: false }
    };
    let all = [
        with_view,
        of_both(1, [-0.6, -0.8, -2.0], 0.4),
        of_both(2, [1.1, -0.9, -3.0], 0.7),
        of_both(3, [1.6, -0.9, -4.5], 0.3),
        frame(4, [-1.6, 0.0, -4.0], 0.2),
        Thing { in_sky: true, ..of_both(5, [0.0, 1.8, -5.0], 0.4) },
    ];
    let mut things = Things::new(true, all);
    things.small = Some(small);
    things.pictures = [fills(4, &painted([90, 60], |_| [1.0, 0.0, 1.0, 1.0]))].into();
    let mut backdrop = Backdrop::begin(gpu, &things);
    let world = there(card, gpu, made(&mut backdrop, &things));
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    hung(card, gpu, &scene, &world);
    let looks = || {
        let pixel = shown(card, gpu, &scene, Some(&world));
        // The view's thing, the nearest, and the picture.
        let parts = [(400..880, 260..540), (100..200, 620..720), (0..40, 300..500)];
        let part =
            |(x, y): (Range<u32>, Range<u32>)| y.flat_map(|y| x.clone().map(move |x| (x, y))).collect::<Vec<_>>();
        parts.map(|of| part(of).into_iter().map(|(x, y)| pixel(x, y)).collect::<Vec<_>>())
    };
    // Down at the button, whose place in the view a press goes by.
    let down = Quat::from_rotation_vector([-0.055, 0.0, 0.0]);
    let down = Scene::new(Duration::ZERO, down, FOV, None, &nothing);
    let page = a_page(&things.small.as_ref().unwrap().glass);
    let view = page.draw(&mut Kept::default());
    write("gives-way-0", SIZE, shown(card, gpu, &scene, Some(&world)));
    let before = looks();
    let steps = world.gives().steps;
    assert_eq!(steps[..2], [Step::Detail, Step::Shades]);
    assert_eq!(steps[2..], [5, 3, 2].map(Step::Thing));
    for step in 0..=steps.len() {
        gives_way(&world, step);
        assert!(looks() == before, "{step}");
        let on = backdrop.looked_on(down.look()).and_then(|(on, _)| view.target(on.at));
        assert!(on.is_some_and(|on| page.select(&view, &mut Kept::default(), Some(on)).is_some()), "{step}");
    }
    write("gives-way", SIZE, shown(card, gpu, &scene, Some(&world)));
}

/// In a window a world sways about the screen that shows a view or a picture, once as that comes, and as the user
/// leans: thing and view are as if they stood turned about the middle of that. In glasses, and with the shell's floor,
/// they stay; and what is in the sky always does, also with one on it.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_sways_about_a_view_or_a_picture() {
    let (card, gpu) = open();
    let (model, groups) = board();
    let (model, groups) = (Arc::new(model), groups.map(Arc::new));
    let small = a_view(&model, &groups);
    let pink = painted([90, 60], |_| [1.0, 0.0, 1.0, 1.0]);
    let nothing = Panels::default();
    let millis = Duration::from_millis;
    let scene = |time, leans| Scene { reticle: None, leans, ..Scene::new(time, turned(0.0), FOV, None, &nothing) };
    let made = |floor, in_sky, is_view: bool, turn: f32| {
        // The middle of the screen is so far before that of the thing, and all is turned about that.
        let (out, (sin, cos)) = (0.51, turn.sin_cos());
        let to = |x: f32, z: f32| [x * cos + z * sin, z * cos - x * sin - 2.3 + out];
        let ([x, z], [aside, behind]) = (to(0.0, -out), to(-1.3, -2.2));
        let hangs = Thing { in_sky, ..frame(2, [aside, 0.0, behind], turn) };
        let (sin, cos) = (turn / 2.0).sin_cos();
        let pose = Pose { at: [x, -1.0, z], turn: [0.0, sin, 0.0, cos], ..Pose::IDENTITY };
        let thing = Thing { node: 0, nth: 0, model: model.clone(), groups: groups.to_vec(), pose, in_sky };
        // Where anything of the world would sway too.
        let pose = Pose { at: [6.5, 1.0, -20.0], scale: [2.0; 3], ..Pose::IDENTITY };
        let far = Thing { node: 1, nth: 1, pose, in_sky: true, ..a_cube() };
        let mut things = Things::new(floor, [thing, far, hangs]);
        // The picture beside looks smaller.
        things.small = is_view.then(|| small.clone());
        things.pictures = (!is_view).then(|| fills(0, &pink)).into_iter().chain([fills(2, &pink)]).collect();
        let world = begun(&card, &gpu, &things);
        hung(&card, &gpu, &scene(Duration::ZERO, None), &world);
        world
    };
    let right = Some(Leans::To([1.0, 0.0]));
    let far = -2.7_f32.to_radians();
    for (floor, in_sky, is_view, leans, turn) in [
        (false, false, true, None, 0.0),
        (true, false, true, right, 0.0),
        (false, true, true, right, 0.0),
        (false, false, true, right, far),
        (true, false, false, right, 0.0),
        (false, false, false, right, far),
    ] {
        let world = made(floor, in_sky, is_view, 0.0);
        let (eyes, mut places) = (scene(Duration::ZERO, None).eyes(SIZE), vec![Place::new(&Pose::IDENTITY); PLACES]);
        let swings = (0..500).filter(|n| {
            world.places(millis(10 * n), leans, &eyes, &mut places);
            world.goes_on()
        });
        assert_eq!(swings.count() > 0, turn != 0.0);
        let is = seen(&card, &gpu, &scene(millis(5000), leans), &world);
        let of = seen(&card, &gpu, &scene(millis(5000), None), &made(floor, in_sky, is_view, turn));
        assert!(is.iter().filter(|[r, g, b]| r.min(b) > &230 && g < &25).count() > 500);
        assert!(near_all(&is, &of) && !world.goes_on(), "{floor} {in_sky} {is_view} {leans:?}");
        if !is_view && !floor {
            // It stays there as that picture is to be another, which is still to come: the other one is there by now.
            let next = Fills { picture: None, ..fills(0, &pink) };
            world.fills([next, fills(2, &pink)].into());
            hung(&card, &gpu, &scene(millis(5010), leans), &world);
            world.places(millis(5010), leans, &eyes, &mut places);
            assert!(!world.goes_on());
        }
    }
}

/// This picture, on the screen of a `board` of this node.
fn fills(node: u64, png: &s4_rui::Picture) -> Fills {
    let picture = Some(Arc::new(Picture::new(png.reference(), Bytes(png.bytes().to_vec())).unwrap()));
    Fills { node, screen: "front".into(), picture }
}

/// A `board` of this node, as thin as a frame, its middle there, and turned so far.
fn frame(node: u64, [x, y, z]: [f32; 3], turn: f32) -> Thing {
    let ((model, groups), (sin, cos)) = (board(), (turn / 2.0).sin_cos());
    let pose = Pose { at: [x, y - 1.0, z], turn: [0.0, sin, 0.0, cos], scale: [1.0, 1.0, 0.05] };
    let groups = groups.map(Arc::new).to_vec();
    Thing { node, nth: node as usize, model: Arc::new(model), groups, pose, in_sky: false }
}

/// Draws the world until its pictures are there, and says how many frames that took.
fn hung(card: &OwnedFd, gpu: &Gpu, scene: &Scene, world: &Arc<World>) -> usize {
    let (mut target, _) = buffer(card, gpu, 64, 64);
    let comes = || world.pictures().iter().any(|on| on.picture.as_ref().is_some_and(|picture| picture.comes()));
    iter::from_fn(|| comes().then(|| drawn(gpu.draw(&mut target, scene, Some(world)).unwrap()))).count()
}

/// Each of eight things has a picture on its screen, at its own place: what is before it hides it, the screen's edge
/// cuts it, and it fills that from the middle. Until it is there, and if it can't be read, the model's own screen
/// shows. Another takes its place in the same world.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn pictures_fill_things_screens() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    // From near to far, each beside the last.
    let places: [_; 8] =
        array::from_fn(|n| [-1.7 + (n % 4) as f32 * 1.12, 0.6 - 1.2 * (n / 4) as f32, -8.0 - 0.1 * n as f32]);
    let frames = || (0..).zip(places).map(|(n, at)| frame(n, at, 0.0));
    let cube = Thing {
        node: 9,
        nth: 9,
        pose: Pose { at: [-1.59, 0.46, -7.5], scale: [0.1; 3], ..Pose::IDENTITY },
        ..a_cube()
    };
    // Twice as wide as high: of its outer eighths nothing shows. And one of them is higher than wide.
    let colour = |n: usize| [0.1 * n as f32, 0.9 - 0.1 * n as f32, 0.5];
    let png = |n: usize| {
        let ([r, g, b], size) = (colour(n), if n == 5 { [100, 400] } else { [400, 200] });
        painted(size, move |[x, y]| match n {
            5 if (y - 0.5).abs() > 0.09 => [1.0, 1.0, 0.0, 1.0],
            n if n != 5 && (x - 0.5).abs() > 0.38 => [1.0, 1.0, 0.0, 1.0],
            _ => [r, g, b, 1.0],
        })
    };
    let mut things = Things::new(true, frames().chain([cube]));
    things.pictures = (0..8).map(|n| fills(n as u64, &png(n))).collect();
    let mut backdrop = Backdrop::begin(&gpu, &things);
    let world = there(&card, &gpu, made(&mut backdrop, &things));
    let eye = &scene.eyes(SIZE)[0];
    // What shows so far right of the middle of one's screen, and above it.
    let at = |pixel: &dyn Fn(u32, u32) -> [u8; 3], n: usize, [right, up]: [f32; 2]| {
        let [x, y, z] = places[n];
        let [x, y] = screen(eye, SIZE[1], [x + right, y + up, z + 0.0255]);
        pixel(x as u32, y as u32)
    };
    // But for the haze before it.
    let is = |pixel: [u8; 3], n| pixel.iter().zip(colour(n)).all(|(&is, of)| (f32::from(is) - 255.0 * of).abs() < 9.0);
    let without = begun(&card, &gpu, &Things::new(true, frames()));
    let bare = shown(&card, &gpu, &scene, Some(&without));
    let dark = at(&bare, 1, [0.0; 2]);
    hung(&card, &gpu, &scene, &world);
    let pixel = shown(&card, &gpu, &scene, Some(&world));
    write("on-things", SIZE, &pixel);
    for n in 0..8 {
        // Of the first the cube hides the middle.
        for on in [[-0.3, -0.2], [0.3, 0.2], [-0.4, 0.0], [0.4, 0.0]] {
            assert!(is(at(&pixel, n, on), n), "{n} at {on:?}: {:?}", at(&pixel, n, on));
        }
        // Past its round corner it is the board's.
        let corner = [0.43, 0.28];
        assert_eq!(at(&pixel, n, corner), at(&bare, n, corner), "{n}");
    }
    assert!(!is(at(&pixel, 0, [0.05, 0.0]), 0), "the cube is before it");
    // Now others, of which one can't be read.
    let mut next = png(2).bytes().to_vec();
    next.truncate(60);
    let broken =
        Fills { picture: Some(Arc::new(Picture::new(png(2).reference(), Bytes(next)).unwrap())), ..fills(2, &png(2)) };
    let large = painted([2000, 1000], |_| [0.0, 0.0, 1.0, 1.0]);
    things.pictures = [fills(1, &large), broken].into();
    assert!(Arc::ptr_eq(backdrop.world(Some(&things)).unwrap(), &world));
    let pixel = shown(&card, &gpu, &scene, Some(&world));
    assert!([0, 1, 2].iter().all(|&n| near(at(&pixel, n, [0.3, 0.2]), dark)));
    assert_eq!(backdrop.again(), Some(Duration::ZERO));
    let frames = hung(&card, &gpu, &scene, &world);
    assert!(frames > 10, "{frames} frames for 10 MiB");
    let pixel = shown(&card, &gpu, &scene, Some(&world));
    let [r, g, b] = at(&pixel, 1, [0.0; 2]);
    assert!(r < 10 && g < 10 && b > 245 && near(at(&pixel, 2, [0.0; 2]), dark));
}

/// From near to far a picture is over its whole screen, and a plate whose front is 2 cm before that is over the picture.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_plate_close_before_a_picture_hides_it() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let blue = painted([90, 60], |_| [0.0, 0.0, 1.0, 1.0]);
    for away in [2.0, 5.0, 15.0, 22.0, 30.0, 45.0, 60.0] {
        // As thin as a thing may be: its front is 2 cm before the screen.
        let pose = Pose { at: [0.0, -0.2, 0.0255 + 0.015 - away], scale: [0.2, 0.2, 0.01], ..Pose::IDENTITY };
        let plate = Thing { node: 1, nth: 1, pose, ..a_cube() };
        let mut things = Things::new(true, [frame(0, [0.0, 0.0, -away], 0.0), plate]);
        things.pictures = [fills(0, &blue)].into();
        let world = begun(&card, &gpu, &things);
        hung(&card, &gpu, &scene, &world);
        let pixel = shown(&card, &gpu, &scene, Some(&world));
        let is_blue = |right: f32, up: f32| {
            let [x, y] = screen(&scene.eyes(SIZE)[0], SIZE[1], [right, up, 0.0255 - away]);
            let [r, _, b] = pixel(x as u32, y as u32);
            assert!(r.abs_diff(b) > 20, "{away} m away, at {right} {up}: {r} {b}");
            b > r
        };
        let across = |up: f32| (-20..=20).map(move |n| (0.02 * n as f32, up));
        for (right, up) in [-0.2, 0.0, 0.2].into_iter().flat_map(across) {
            let (right_of, over) = ((right.abs() - 0.1) * 1510.0 / away, (up.abs() - 0.1) * 1510.0 / away);
            // But for the pixels at the plate's edge.
            if right_of.max(over).abs() > 2.0 {
                assert_eq!(is_blue(right, up), right_of.max(over) > 0.0, "{away} m away, at {right} {up}");
            }
        }
    }
}

/// Each eye of the glasses sees a picture where its screen is, and in its own proportions, however unevenly the thing
/// is scaled. One of a thing that is gone is nowhere.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn each_eye_sees_a_picture_as_it_is() {
    const EYES: [u32; 2] = [2560, 720];
    let (card, gpu) = open();
    let (nothing, fov) = (Panels::default(), glasses::MODELS[0].fov);
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), fov, Some(EYES), &nothing) };
    // A square of a quarter of its width.
    let square = painted([400, 200], |[x, y]| {
        if (x - 0.5).abs() < 0.125 && (y - 0.5).abs() < 0.25 { [1.0, 0.0, 0.0, 1.0] } else { [0.0, 0.0, 1.0, 1.0] }
    });
    let mut wide = frame(0, [0.0, 0.0, -3.0], 0.0);
    // Its screen is 1.44 m by 0.48 m: the picture is as wide, and its upper and lower sixths are cut off.
    wide.pose = Pose { at: [0.0, -0.8, -3.0], scale: [1.6, 0.8, 0.05], ..wide.pose };
    let mut things = Things::new(true, [wide]);
    things.pictures = [fills(0, &square), fills(7, &square)].into();
    let world = begun(&card, &gpu, &things);
    hung(&card, &gpu, &scene, &world);
    let (mut target, pixel) = buffer(&card, &gpu, EYES[0], EYES[1]);
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    let eyes = scene.eyes(EYES);
    assert_eq!(eyes.len(), 2);
    for eye in &eyes {
        let at = |right: f32, up: f32| {
            let [x, y] = screen(eye, EYES[1], [right, up, 0.0255 - 3.0]);
            pixel(x as u32, y as u32)
        };
        let half = 1.44 / 8.0;
        for (right, up) in [(0.0, 0.0), (0.93, 0.0), (-0.93, 0.0), (0.0, 0.93), (0.0, -0.93)] {
            let [r, _, b] = at(half * right, half * up);
            assert!(r > 230 && b < 20, "{right} {up}: {r} {b}");
            if (right, up) != (0.0, 0.0) {
                let [r, _, b] = at(1.15 * half * right, 1.15 * half * up);
                assert!(r < 20 && b > 230, "{right} {up}: {r} {b}");
            }
        }
    }
}

/// Pictures at different depths, for someone to look at: from ahead and from aside.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn pictures_on_things_are_drawn_as_pictures() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    // Hills under a sky with a sun, each with another light.
    let hills = |[r, g, b]: [f32; 3], sun: [f32; 2]| {
        painted([900, 600], move |[x, y]| {
            let ridge = 0.62 + 0.09 * (7.0 * x + 9.0 * r).sin() + 0.03 * (17.0 * x).sin();
            let near = 0.8 + 0.06 * (5.0 * x + 20.0 * g).cos();
            let is_sun = (1.5 * (x - sun[0])).hypot(y - sun[1]) < 0.08;
            let [r, g, b] = match y {
                y if y > near => [0.3 * r, 0.35 * g, 0.3 * b],
                y if y > ridge => [0.6 * r, 0.65 * g, 0.6 * b],
                _ if is_sun => [1.0, 0.96, 0.8],
                y => [r, g, b].map(|c| c + (1.0 - c) * 0.6 * y),
            };
            [r, g, b, 1.0]
        })
    };
    let lights = [([0.45, 0.7, 0.9], [0.3, 0.25]), ([0.95, 0.6, 0.45], [0.7, 0.3]), ([0.5, 0.45, 0.8], [0.5, 0.2])];
    let places = [[-0.55, 0.3, -4.2], [0.45, 0.05, -3.4], [-0.3, -0.35, -2.8]];
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    for (name, turn) in [("things-ahead", 0.1), ("things-aside", 0.9)] {
        let mut things = Things::new(true, (0..).zip(places).map(|(n, at)| frame(n, at, turn)));
        things.pictures = (0..).zip(lights).map(|(n, (light, sun))| fills(n, &hills(light, sun))).collect();
        let world = begun(&card, &gpu, &things);
        hung(&card, &gpu, &scene, &world);
        write(name, SIZE, shown(&card, &gpu, &scene, Some(&world)));
    }
}

/// Lines finer than the pixels are an even grey on a thing's screen, from ahead and from far aside, and stay so as the
/// head moves by parts of a pixel: they don't flicker.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn thin_lines_on_a_things_screen_are_calm() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let lines = painted([1500, 1000], |[x, y]| {
        if ((1500.0 * x) as u32 + (1000.0 * y) as u32 / 2).is_multiple_of(2) { [1.0; 4] } else { [0.0, 0.0, 0.0, 1.0] }
    });
    for turn in [0.0, 0.9, 1.3] {
        let mut things = Things::new(true, [frame(0, [0.0, 0.0, -3.0], turn)]);
        things.pictures = [fills(0, &lines)].into();
        let world = begun(&card, &gpu, &things);
        for n in 0..4 {
            let head = Quat::from_rotation_vector([0.0, n as f32 / 4.0 * FOV / 1510.0, 0.0]);
            let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, head, FOV, None, &nothing) };
            hung(&card, &gpu, &scene, &world);
            let pixel = shown(&card, &gpu, &scene, Some(&world));
            let far = (0.3 * turn.cos() * 380.0) as u32;
            let levels =
                (320..480).flat_map(|y| (640 - far..640 + far).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)[1]);
            let [least, most] = levels.fold([255, 0], |[least, most], level| [level.min(least), level.max(most)]);
            assert!(most - least < 12, "turned {turn}: from {least} to {most}");
        }
    }
}

/// Pictures of the marker, for someone to look at: as an eye behind the glasses sees it, over a panel
/// and the room, and as a window shows it, over the world.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_marker_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let world = world(&card, &gpu);
    let panels = std::array::from_fn(|panel| (panel == 0).then(|| at_rest().0));
    let markers = [
        ("opens", Marker::Opens),
        ("quiet", Marker::Listens { language: Language::ENGLISH, level: 0, hint: true }),
        ("loud", Marker::Listens { language: Language::SPANISH, level: 160, hint: false }),
        ("writes", Marker::Writes { then: false }),
        ("writes-then", Marker::Writes { then: true }),
        ("says", Marker::Says(Why::BrokeOff)),
    ];
    // About where a window of this size has it.
    let window_up = 480.0;
    for (name, marker) in markers {
        let glasses = Scene::new(Duration::ZERO, turned(0.0), glasses::MODELS[0].fov, None, &panels);
        let window = Scene::new(Duration::ZERO, turned(0.0), FOV, None, &panels);
        for (form, scene, up, size, world) in
            [("glasses", glasses, MARKER_UP, [1920, 1080], None), ("window", window, window_up, SIZE, Some(&world))]
        {
            let scene = Scene { marker: Some(Marked::ahead(marker, [0.0, up])), ..scene };
            let (mut target, pixel) = buffer(&card, &gpu, size[0], size[1]);
            drawn(gpu.draw(&mut target, &scene, world).unwrap());
            write(&format!("marker-{form}-{name}"), size, pixel);
        }
    }
}

/// Pictures of it, for someone to look at: behind the shell's own lines, and all around.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_world_is_drawn_as_pictures() {
    let (card, gpu) = open();
    let world = with_a_cube(&card, &gpu);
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
        let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, head, FOV, None, panels) };
        write(name, SIZE, shown(&card, &gpu, &scene, Some(&world)));
    }
}

/// A world that has to give way draws less with each step, until only the nearest thing is left, with floor and sky.
/// And as there is room again, all is back.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_gives_way_to_the_panels() {
    let (card, gpu) = open();
    // Behind the cube, and seen under it.
    let pose = Pose { at: [-1.6, -1.15, -3.0], scale: [0.3; 3], ..Pose::IDENTITY };
    let behind = Thing { node: 1, nth: 1, pose, ..a_heavy_cube() };
    let [world, near, bare] =
        [vec![a_cube(), behind], vec![a_cube()], vec![]].map(|things| begun(&card, &gpu, &Things::new(true, things)));
    let nothing = Panels::default();
    // Down at the floor under the cube.
    let down = turned(0.5) * Quat::from_rotation_vector([-0.4, 0.0, 0.0]);
    let scene = Scene::new(Duration::ZERO, down, FOV, None, &nothing);
    let shows = |world| {
        let pixel = shown(&card, &gpu, &scene, Some(world));
        (0..SIZE[0])
            .step_by(8)
            .flat_map(|x| (0..SIZE[1]).step_by(8).map(move |y| (x, y)))
            .map(|(x, y)| pixel(x, y))
            .collect::<Vec<_>>()
    };
    let (all, none) = (shows(&world), shows(&bare));
    // The shades, and then the one behind.
    let differs = |shows: &[[u8; 3]]| none.iter().zip(shows).filter(|(a, b)| a != b).count();
    let steps = [1, 2, 0].map(|step| {
        assert_eq!(gives_way(&world, step), [Step::Shades, Step::Thing(1)]);
        shows(&world)
    });
    let left = steps.each_ref().map(|shows| differs(shows));
    assert!(differs(&all) > left[0] && left[0] > left[1] && left[1] > 100, "{left:?}");
    assert_eq!(gives_way(&near, 1), [Step::Shades]);
    assert!(steps[1] == shows(&near) && steps[2] == all);
}

/// A world's things change without a frame that shows no world: the last one shows until the next is made,
/// on the same ground, of which nothing is copied again. Once none is to be shown the things are gone, those
/// that were still to come too, and the next begins without them.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_changes_its_things_on_its_ground() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene::new(Duration::ZERO, turned(0.5), FOV, None, &nothing);
    let shows = |world: &Arc<World>| {
        let pixel = shown(&card, &gpu, &scene, Some(world));
        (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect::<Vec<_>>()
    };
    let (none, cube) = (Things::default(), Things::new(true, [a_cube()]));
    let mut backdrop = Backdrop::begin(&gpu, &none);
    let bare = there(&card, &gpu, made(&mut backdrop, &none));
    let with_cube = next(&mut backdrop, &cube, &bare);
    assert!(with_cube.is_there());
    let [without, with] = [&bare, &with_cube].map(shows);
    assert!(without != with);
    assert!(backdrop.world(None).is_none());
    assert!(shows(backdrop.world(Some(&none)).unwrap()) == without);
    // One that is under way as the world goes.
    backdrop.world(Some(&cube));
    assert!(backdrop.world(None).is_none());
    let gone = backdrop.world(Some(&none)).unwrap().clone();
    thread::sleep(Duration::from_millis(500));
    assert!(Arc::ptr_eq(backdrop.world(Some(&none)).unwrap(), &gone) && shows(&gone) == without);
    // The floor goes at once, though the thing that is to be there without it is still to come; and it is
    // back as that has gone.
    let own = Things::new(false, [a_cube()]);
    let floorless = shows(&begun(&card, &gpu, &Things::new(false, [])));
    let begins = backdrop.world(Some(&own)).unwrap().clone();
    assert!(shows(&begins) == floorless && floorless != without);
    let then = next(&mut backdrop, &own, &begins);
    assert!([&without, &with, &floorless].iter().all(|other| **other != shows(&then)));
    assert!(shows(&next(&mut backdrop, &none, &then)) == without);
    // The last ones are let go of.
    let last = [bare, with_cube].map(|world| Arc::downgrade(&world));
    assert!(last.iter().all(|world| world.upgrade().is_none()));
}

/// A ball of `radius`, as far down as `angle` from its top, which is at the origin, in three colours by turns.
fn ball(radius: f32, angle: f32) -> (Model, Group) {
    let (rings, around) = (40u16, 100u16);
    let corners = (0..=rings).flat_map(|ring| {
        (0..=around).map(move |n| {
            let (down, turned) =
                (angle * f32::from(ring) / f32::from(rings), 2.0 * PI * f32::from(n) / f32::from(around));
            let normal = [down.sin() * turned.cos(), down.cos(), down.sin() * turned.sin()];
            let at = [radius * normal[0], radius * (normal[1] - 1.0), radius * normal[2]];
            let color = [[120, 170, 110], [150, 190, 120], [200, 180, 130]][usize::from((ring / 2 + n / 5) % 3)];
            models::Corner { at, normal, color, open: 255 }
        })
    });
    let cells = (0..rings).flat_map(|ring| (0..around).map(move |n| ring * (around + 1) + n));
    let triangles = cells.flat_map(|at| {
        let below = at + around + 1;
        [[at, at + 1, below + 1], [at, below + 1, below]]
    });
    let group = Group { corners: corners.collect(), triangles: triangles.collect() };
    let placed = Placed {
        group: models::name(&group.write().unwrap()),
        part: 0,
        material: Material::Glows,
        detail: Detail::High,
    };
    let parts = vec![Part { parent: None, rest: Pose::IDENTITY, role: None }];
    (Model { parts, groups: vec![placed], screens: vec![], clips: vec![] }, group)
}

/// An app's own ground, of 8,000 triangles, in place of the floor: it is round, with a cube on it and one
/// behind its horizon, of which the top shows; and high over it is a ball far away, hardly hazed. Without a
/// ground there is haze.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_has_a_ground_of_its_own() {
    let (card, gpu) = open();
    let thing = |(model, group): (Model, Group), at, size| {
        let pose = Pose { at, scale: [size; 3], ..Pose::IDENTITY };
        Thing { node: 0, nth: 0, model: Arc::new(model), groups: vec![Arc::new(group)], pose, in_sky: false }
    };
    let glows = || cube(Material::Glows, Detail::High);
    let things = Things::new(
        false,
        [
            thing(ball(20.0, 0.9), [0.0, FLOOR, 0.0], 2.0),
            thing(glows(), [1.2, FLOOR - 0.35, -4.0], 0.5),
            thing(glows(), [-2.0, FLOOR - 7.0, -20.0], 3.0),
            thing(ball(4.0, PI), [20.0, 26.0, -70.0], 2.0),
        ],
    );
    let nothing = Panels::default();
    let seen = |left, up| {
        let head = turned(left) * Quat::from_rotation_vector([up, 0.0, 0.0]);
        Scene { reticle: None, ..Scene::new(Duration::ZERO, head, FOV, None, &nothing) }
    };
    let (bare, world) = (begun(&card, &gpu, &Things::new(false, [])), begun(&card, &gpu, &things));
    let looks = [(0.0, -0.15), (-0.25, 0.15), (3.0, 0.0)];
    for (nth, (left, up)) in looks.into_iter().enumerate() {
        write(&format!("ground-{nth}"), SIZE, shown(&card, &gpu, &seen(left, up), Some(&world)));
    }
    let haze = scenery::HORIZON.map(|c| (255.0 * c).round() as u8);
    // Under the feet all is ground, or without one haze.
    let down = seen(0.0, -1.2);
    let [below, ground] = [&bare, &world].map(|world| shown(&card, &gpu, &down, Some(world)));
    let all = || (0..SIZE[1]).step_by(8).flat_map(|y| (0..SIZE[0]).step_by(8).map(move |x| (x, y)));
    assert!(all().all(|(x, y)| near(below(x, y), haze) && !near(ground(x, y), haze)));
}

/// The pixels that the window shows of `scene` before a world of this thing, each fourth of a row and a column.
fn seen(card: &OwnedFd, gpu: &Gpu, scene: &Scene, world: &Arc<World>) -> Vec<[u8; 3]> {
    let pixel = shown(card, gpu, scene, Some(world));
    (0..SIZE[1])
        .step_by(4)
        .flat_map(|y| (0..SIZE[0]).step_by(4).map(move |x| (x, y)))
        .map(|(x, y)| pixel(x, y))
        .collect()
}

/// However a part is turned and unevenly scaled, it is where it should be, and lit as if its corners and what
/// they face were there by themselves.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_part_is_lit_as_it_faces() {
    let (card, gpu) = open();
    let (mut model, group) = ball(0.5, PI);
    model.groups[0].material = Material::Satin;
    let turn = Quat::from_rotation_vector([0.3, 0.8, -0.5]);
    let scale = [1.0, 0.3, 0.6];
    let mut placed = group.clone();
    for corner in &mut placed.corners {
        let normal = turn.rotate([0, 1, 2].map(|n| corner.normal[n] / scale[n]));
        let length = normal.iter().map(|c| c * c).sum::<f32>().sqrt();
        corner.at = turn.rotate([0, 1, 2].map(|n| corner.at[n] * scale[n]));
        corner.normal = normal.map(|c| c / length);
    }
    let pose = Pose { at: [0.0, 0.2, -1.5], ..Pose::IDENTITY };
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let shows = |model: &Model, group: Group| {
        let thing = Thing {
            node: 0,
            nth: 0,
            model: Arc::new(model.clone()),
            groups: vec![Arc::new(group)],
            pose,
            in_sky: false,
        };
        seen(&card, &gpu, &scene, &begun(&card, &gpu, &Things::new(true, [thing])))
    };
    let by_itself = shows(&model, placed);
    let flat = shows(&model, group.clone());
    model.parts[0].rest = Pose { turn: [turn.x, turn.y, turn.z, turn.w], scale, ..Pose::IDENTITY };
    let as_part = shows(&model, group.clone());
    let differs = |from: &[[u8; 3]]| from.iter().zip(&as_part).filter(|(a, b)| !near(**a, **b)).count();
    // Some at its edge may.
    assert!(differs(&by_itself) < 20 && differs(&flat) > 2_000, "{} {}", differs(&by_itself), differs(&flat));

    // Also as the last of five parts, each a hundred times as large as it is in the one before.
    let (mut small, scale) = (group.clone(), [100.0; 3]);
    small.corners.iter_mut().for_each(|corner| corner.at = corner.at.map(|at| at / 1e10));
    let part = |parent| Part { parent, rest: Pose { scale, ..Pose::IDENTITY }, role: None };
    model.parts = [None, Some(0), Some(1), Some(2), Some(3)].map(part).into();
    model.groups[0].part = 4;
    let deep = shows(&model, small);
    let differ = flat.iter().zip(&deep).filter(|(a, b)| !near(**a, **b)).count();
    assert!(differ < 20, "{differ}");
}

/// What faces the eye is lit as the middle of its material's own ball in the light's picture.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn each_material_is_lit_from_its_own_ball() {
    let (card, gpu) = open();
    let light = Textures::compute().light;
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let materials = [Material::Satin, Material::Metal, Material::Glows, Material::Glazed];
    for (ball, material) in materials.into_iter().enumerate() {
        let (model, group) = cube(material, Detail::High);
        let pose = Pose { at: [0.0, -1.0, -2.0], ..Pose::IDENTITY };
        let thing =
            Thing { node: 0, nth: 0, model: Arc::new(model), groups: vec![Arc::new(group)], pose, in_sky: false };
        let world = begun(&card, &gpu, &Things::new(true, [thing]));
        // The middle is where four of the picture's pixels meet.
        let texel = |[x, y]: [usize; 2]| light.levels[0][y * light.size[0] as usize + 128 * ball + x].map(f32::from);
        let four = [[63, 63], [64, 63], [63, 64], [64, 64]].map(texel);
        let falls = |c: usize| four.iter().map(|texel| texel[c]).sum::<f32>() / 4.0;
        let lit = [0, 1, 2].map(|c| (2.0 * falls(c) * f32::from(RED[c]) / 255.0 + falls(3)).round() as u8);
        let is = shown(&card, &gpu, &scene, Some(&world))(SIZE[0] / 2, SIZE[1] / 2);
        assert!(near(is, lit), "{material:?}: {is:?}, not {lit:?}");
    }
}

/// A thing moves in the world that is there, from when that shows: no other is made for it. As its app names
/// what it doesn't have it rests, and once nothing moves the window has its time again. In another body it
/// goes on.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_thing_moves_in_its_world() {
    let (card, gpu) = open();
    let [slow, soon] = [100, 0].map(|millis| Some(Duration::from_millis(millis)));
    let nothing = Panels::default();
    let scene = |seconds: f32| Scene {
        reticle: None,
        ..Scene::new(Duration::from_secs_f32(seconds), turned(0.4), FOV, None, &nothing)
    };
    let mut with = a_cube();
    let mut model = (*with.model).clone();
    model.clips =
        vec![clip("hop", false, 120, &[(0, 0.0), (60, 1.5)]), clip("sway", true, 240, &[(0, 0.0), (120, 0.5)])];
    with.model = Arc::new(model.clone());
    let plays = |things: &Things, clip: &str, then: Option<&str>| {
        let plays = Plays { clip: Some(clip.to_owned()), then: then.map(str::to_owned), ..Plays::default() };
        let mut things = things.clone();
        things.plays = [(0, plays)].into();
        things
    };
    let rests = Things::new(true, [with.clone()]);
    let hops = plays(&rests, "hop", None);
    let mut backdrop = Backdrop::begin(&gpu, &hops);
    let world = made(&mut backdrop, &hops);
    // However long the frames took that had only parts of it, it begins with the first that shows it.
    let (mut target, _) = buffer(&card, &gpu, 64, 64);
    for second in 0.. {
        if world.is_there() {
            break;
        }
        drawn(gpu.draw(&mut target, &scene(second as f32), Some(&world)).unwrap());
    }
    assert_eq!(backdrop.again(), soon);
    let at = |seconds| seen(&card, &gpu, &scene(seconds), &world);
    let still = begun(&card, &gpu, &rests);
    let (rest, hopping) = (at(200.0), at(200.25));
    // The leaves sway on the floor: at the same time all else is the same.
    assert!(rest == seen(&card, &gpu, &scene(200.0), &still) && hopping != seen(&card, &gpu, &scene(200.25), &still));
    assert_eq!(backdrop.again(), soon);
    let over = at(201.0);
    assert!(over != seen(&card, &gpu, &scene(201.0), &still) && backdrop.again() == slow);
    for (things, moves) in [(plays(&rests, "none", None), slow), (plays(&rests, "hop", Some("sway")), soon)] {
        assert!(Arc::ptr_eq(backdrop.world(Some(&things)).unwrap(), &world));
        assert_eq!(backdrop.again(), soon);
        for seconds in [202.0, 203.0, 206.0] {
            at(seconds);
        }
        assert_eq!(backdrop.again(), moves);
    }
    // What its world leaves out for the panels' sake isn't reckoned.
    for (steps, moves) in [(vec![Step::Thing(0)], slow), (vec![], soon)] {
        world.leaves(steps.clone(), None, &Gives { steps, ..Gives::default() });
        at(206.2);
        assert_eq!(backdrop.again(), moves);
    }
    // Another body, of the same look and in the same clip.
    model.parts[0].rest.scale = [1.0 + 1e-6; 3];
    let other = Things::new(true, [Thing { model: Arc::new(model), ..with }]);
    let before = at(206.3);
    let sways = plays(&other, "hop", Some("sway"));
    let next = next(&mut backdrop, &sways, &world);
    assert!(near_all(&before, &seen(&card, &gpu, &scene(206.3), &next)));
    assert!(!near_all(&before, &seen(&card, &gpu, &scene(206.8), &next)));
}

/// A world has so many parts at the most, however few corners they have: a thing past that is not drawn, but one
/// after it that there is room for is.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_has_so_many_parts() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    // In a row, side by side, each smaller than the space it has.
    let stands = |nth: usize, parts| {
        let (mut model, group) = cube(Material::Glows, Detail::High);
        model.parts.resize(parts, model.parts[0]);
        let pose = Pose { at: [0.15 * nth as f32 - 0.7, -0.1, -4.0], scale: [0.1; 3], ..Pose::IDENTITY };
        Thing { node: nth as u64, nth, model: Arc::new(model), groups: vec![Arc::new(group)], pose, in_sky: false }
    };
    let shows = |things: Vec<Thing>| seen(&card, &gpu, &scene, &begun(&card, &gpu, &Things::new(false, things)));
    let eight = || (0..8).map(|nth| stands(nth, 31));
    let nine = shows(eight().chain([stands(9, 8)]).collect());
    assert!(nine == shows(eight().chain([stands(8, 9), stands(9, 8)]).collect()));
    assert!(nine != shows(eight().collect()));
}

/// The parts of its things are numbered from 1 on, also the first of the first thing.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn no_part_is_instance_0() {
    let (card, gpu) = open();
    let (mut model, group) = cube(Material::Satin, Detail::High);
    model.groups[0].part = 0;
    let first = Thing { model: Arc::new(model), groups: vec![Arc::new(group)], ..a_cube() };
    let world = begun(&card, &gpu, &Things::new(true, [first, a_cube()]));
    assert_eq!(instances(&world), [1, 4]);
}

fn near_all(a: &[[u8; 3]], b: &[[u8; 3]]) -> bool {
    a.iter().zip(b).filter(|(a, b)| !near(**a, **b)).count() < 20
}

/// A thing in the sky is where it is, and as large, wherever its world is seen from, also if only its edge is in view.
/// And one of the world that begins to stand there doesn't jump, with the pose at which it was seen.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_thing_in_the_sky_stays_as_its_world_goes() {
    let (card, gpu) = open();
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), FOV, None, &nothing) };
    let shows = |pose, in_sky, from: Option<Pose>| {
        let mut things = Things::new(false, [Thing { pose, in_sky, ..a_cube() }]);
        things.seen = from.map(|from| Seen { way: [(from, Duration::ZERO)].into(), fades: false });
        seen(&card, &gpu, &scene, &begun(&card, &gpu, &things))
    };
    let quarter = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
    let from = Pose { at: [3.0, 1.0, -20.0], turn: quarter, scale: [0.1; 3] };
    let high = Pose { at: [20.0, 15.0, -150.0], scale: [20.0; 3], ..Pose::IDENTITY };
    // A cube is one of its sizes over its origin.
    let at_the_edge = Pose { at: [4.0, -6.0, -6.0], scale: [6.0; 3], ..Pose::IDENTITY };
    let empty = shows(Pose { at: [0.0, 0.0, 9.0], ..Pose::IDENTITY }, false, None);
    for pose in [high, at_the_edge] {
        let still = shows(pose, false, None);
        assert!(!near_all(&still, &empty) && near_all(&still, &shows(pose, true, Some(from))));
        assert!(!near_all(&still, &shows(pose, false, Some(from))));
    }
    // What is ahead of the world's origin is at the left of it from there.
    let in_world = Pose { at: [0.0, 10.0, -20.0], scale: [30.0; 3], ..Pose::IDENTITY };
    let seen_at = Pose { at: [1.0, 2.0, -20.0], turn: quarter, scale: [3.0; 3] };
    assert!(near_all(&shows(in_world, false, Some(from)), &shows(seen_at, true, Some(from))));
}

/// A world seen from elsewhere is as one whose things stand elsewhere: near, far, small and turned. It
/// comes there with no other world made and nothing copied, at the display's own pace, and then the window has its
/// time again; and what is named on the way, with other things, stands where it belongs.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_world_is_seen_from_elsewhere() {
    let (card, gpu) = open();
    let (ground, on_it) = (ball(10.0, PI), cube(Material::Glows, Detail::High));
    let thing = |nth: usize, (model, group): &(Model, Group), pose| {
        let (model, groups) = (Arc::new(model.clone()), vec![Arc::new(group.clone())]);
        Thing { node: nth as u64, nth, model, groups, pose, in_sky: false }
    };
    // The ball's origin is its top: of a ground of 25 m round the world's origin, with a cube on it 3 m ahead, and a
    // second on its other side.
    let quarter = Quat::from_rotation_vector([-0.12, 0.0, 0.0]);
    let places = [
        Pose { at: [0.0, 25.0, 0.0], scale: [2.5; 3], ..Pose::IDENTITY },
        Pose { at: quarter.rotate([0.0, 24.8, 0.0]), scale: [0.5; 3], ..Pose::IDENTITY },
        Pose { at: [0.0, -25.8, 0.0], scale: [0.9; 3], ..Pose::IDENTITY },
    ];
    let bodies = [&ground, &on_it, &on_it];
    let things = |seen: Option<&Pose>, n: usize| {
        let each = bodies.iter().zip(places).take(n).enumerate().map(|(nth, (body, pose))| {
            let pose = seen.map_or(pose, |seen| {
                let turn = |[x, y, z, w]: [f32; 4]| Quat { w, x, y, z };
                let Quat { w, x, y, z } = turn(seen.turn) * turn(pose.turn);
                let at = turn(seen.turn).rotate(pose.at);
                Pose {
                    at: [0, 1, 2].map(|n| seen.at[n] + seen.scale[n] * at[n]),
                    turn: [x, y, z, w],
                    scale: pose.scale.map(|scale| seen.scale[0] * scale),
                }
            });
            thing(nth, body, pose)
        });
        Things::new(false, each)
    };
    let millis = Duration::from_millis;
    let goes = |things: &Things, way: &[Pose], fades| {
        let way = way.iter().map(|&pose| (pose, millis(if fades { 2000 } else { 1000 }))).collect();
        let mut things = things.clone();
        things.seen = Some(Seen { way, fades });
        things
    };
    let nothing = Panels::default();
    // Down at the ground.
    let head = turned(0.2) * Quat::from_rotation_vector([-0.35, 0.0, 0.0]);
    let scene = |time| Scene { reticle: None, ..Scene::new(millis(time), head, FOV, None, &nothing) };
    let shows = |world: &Arc<World>, time| seen(&card, &gpu, &scene(time), world);
    let on_top = Pose { at: [0.0, -26.2, 0.0], ..Pose::IDENTITY };
    let globe = Pose { at: [0.0, 1.0, -20.0], turn: [0.6, 0.0, 0.0, 0.8], scale: [0.25; 3] };
    let below = Pose { at: [0.0, -26.5, -1.0], turn: [0.96, 0.0, 0.0, 0.28], ..Pose::IDENTITY };
    let of = |pose: &Pose, n, time| shows(&begun(&card, &gpu, &things(Some(pose), n)), time);
    let two = things(None, 2);
    let bare = begun(&card, &gpu, &things(None, 0));
    let mut backdrop = Backdrop::begin(&gpu, &goes(&two, &[on_top], false));
    let world = there(&card, &gpu, made(&mut backdrop, &goes(&two, &[on_top], false)));
    assert!(near_all(&shows(&world, 10_000), &of(&on_top, 2, 10_000)));
    assert_eq!(backdrop.again(), Some(Duration::from_millis(100)));
    assert_eq!(backdrop.rests(), Some(on_top));
    // There, by a way, and then through the haze.
    let mut time = 10_000;
    for (to, fades) in [(globe, false), (below, false), (on_top, true)] {
        let named = goes(&two, &[on_top, to][usize::from(fades)..], fades);
        for frame in 0..=10 {
            assert!(Arc::ptr_eq(backdrop.world(Some(&named)).unwrap(), &world));
            assert_eq!((backdrop.again(), backdrop.rests()), (Some(Duration::ZERO), None));
            let shown = shows(&world, time);
            if fades && frame == 5 {
                let haze = scenery::HORIZON.map(|c| (255.0 * c).round() as u8);
                assert!(shown.iter().all(|&pixel| near(pixel, haze)), "all is haze");
            }
            time += 200;
        }
        assert!(near_all(&shows(&world, time), &of(&to, 2, time)));
        assert_eq!((backdrop.again(), backdrop.rests()), (Some(Duration::from_millis(100)), Some(to)));
        assert!(!near_all(&shows(&world, time), &shows(&bare, time)), "nothing is in view");
    }
    // With a third thing it goes once that is there, and not before; and the last world shows until then.
    let three = goes(&things(None, 3), &[below], false);
    let last = backdrop.world(Some(&three)).unwrap().clone();
    assert!(Arc::ptr_eq(&last, &world) && backdrop.again() == Some(Duration::from_millis(100)));
    let world = next(&mut backdrop, &three, &last);
    assert_eq!(backdrop.again(), Some(Duration::ZERO));
    assert!(near_all(&shows(&world, 90_000), &of(&on_top, 3, 90_000)));
    shows(&world, 90_500);
    // Those that are named on the way are in the world that shows then, which goes on from there.
    let on_the_way = shows(&world, 90_600);
    let back = goes(&things(None, 2), &[below], false);
    let world = next(&mut backdrop, &back, &world);
    assert_eq!(backdrop.again(), Some(Duration::ZERO));
    assert!(near_all(&shows(&world, 90_600), &on_the_way));
    assert!(near_all(&shows(&world, 91_000), &of(&below, 2, 91_000)));
    // Once there is no world, the next begins where it is.
    assert!(backdrop.world(None).is_none());
    backdrop.world(Some(&goes(&two, &[globe], false)));
    let last = backdrop.world(Some(&goes(&two, &[globe], false))).unwrap().clone();
    let world = next(&mut backdrop, &goes(&two, &[globe], false), &last);
    assert!(near_all(&shows(&world, 95_000), &of(&globe, 2, 95_000)));
    // The panels are nearer from when it sets out to where the cube is before them, until it rests elsewhere.
    let near_by = Pose { at: [0.0, -25.1, 0.7], ..Pose::IDENTITY };
    let finds = |backdrop: &mut Backdrop, is_near| {
        let from = Instant::now();
        while backdrop.is_near() != is_near {
            assert!(from.elapsed() < millis(10_000), "it is not found");
            thread::sleep(millis(1));
        }
    };
    assert!(!backdrop.is_near());
    for (to, is_near) in [(near_by, true), (globe, false)] {
        backdrop.world(Some(&goes(&two, &[to], false)));
        finds(&mut backdrop, true);
        assert!(backdrop.rests().is_none());
        time += 10_000;
        shows(&world, 100_000 + time);
        shows(&world, 102_000 + time);
        assert_eq!(backdrop.rests(), Some(to));
        finds(&mut backdrop, is_near);
    }
}

/// The size of a screen for two eyes, whose world has a plane of its own.
const APART: [u32; 2] = [2560, 720];

/// What a plane shows at a pixel.
type Pixels<'a> = Box<dyn Fn(u32, u32) -> [u8; 4] + 'a>;

fn in_apart() -> impl Iterator<Item = (u32, u32)> {
    (0..APART[1]).flat_map(|y| (0..APART[0]).map(move |x| (x, y)))
}

fn rgb([r, g, b, _]: [u8; 4]) -> [u8; 3] {
    [r, g, b]
}

fn far(a: [u8; 3], b: [u8; 3]) -> bool {
    (0..3).any(|n| a[n].abs_diff(b[n]) > 40)
}

/// Draws the world on two planes, where something of it is sharp, as in one frame but for a pixel or two at the edges:
/// the target, what its panels' plane shows and the one behind that, and the one frame.
fn as_in_one<'a>(
    card: &'a OwnedFd,
    gpu: &Gpu,
    scene: &Scene,
    world: &Arc<World>,
    name: &str,
) -> (Target, [Pixels<'a>; 2], Vec<[u8; 3]>) {
    let [width, height] = APART;
    let (dmabuf, frame, shows) = dumb(card, width, height);
    let mut target = gpu.target(dmabuf, frame.size, width, height, frame.pitch).unwrap();
    drawn(gpu.draw(&mut target, scene, Some(world)).unwrap());
    let whole: Vec<_> = in_apart().map(|(x, y)| rgb(shows(x, y))).collect();
    let (dmabuf, half, behind) = dumb(card, width / 2, height / 2);
    gpu.apart(&mut target, dmabuf, half.size, width / 2, height / 2, half.pitch).unwrap();
    drawn(gpu.draw(&mut target, scene, Some(world)).unwrap());
    let is_sharp = |x, y| shows(x, y)[3] == 255;
    let is = |x, y| rgb(if is_sharp(x, y) { shows(x, y) } else { behind(x / 2, y / 2) });
    write(name, APART, is);
    let one = |x: u32, y: u32| whole[(y * width + x) as usize];
    let sharp: Vec<_> = in_apart().filter(|&(x, y)| is_sharp(x, y)).collect();
    let wrong = sharp.iter().filter(|&&(x, y)| !near(is(x, y), one(x, y))).count();
    assert!(sharp.len() > 20_000 && wrong == 0, "{wrong} of {}", sharp.len());
    // What else differs is at an edge, but for a pixel here and there.
    let is_edge = |x: u32, y: u32| {
        let about = |at: u32, end: u32| at.saturating_sub(2)..(at + 3).min(end);
        about(y, height).any(|v| about(x, width).any(|u| far(one(u, v), one(x, y)) || is_sharp(u, v)))
    };
    let odd: Vec<_> = in_apart().filter(|&(x, y)| far(is(x, y), one(x, y)) && !is_edge(x, y)).collect();
    assert!(odd.len() < 10, "{odd:?}");
    (target, [Box::new(shows), Box::new(behind)], whole)
}

/// The thing whose screen shows a view is as sharp as the panels, on their plane, before and behind others as in one
/// frame, but for a pixel or two where these end; unless it fills the view. As the world gives way it is behind them
/// with the others.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_sharp_one_shows_as_in_one_frame() {
    let (card, gpu) = open();
    let (mut model, groups) = board();
    let mut groups = groups.map(Arc::new).to_vec();
    let small = a_view(&model, &groups);
    // A picture under the view, on a small screen of its own.
    let of = model.groups[1];
    let under = Pose { at: [0.0, -0.4, 0.01], scale: [0.9, 0.2, 1.0], ..Pose::IDENTITY };
    model.groups.push(Placed { part: model.parts.len() as u8, material: Material::Screen(1), ..of });
    model.parts.push(Part { parent: Some(of.part), rest: under, ..model.parts[usize::from(of.part)] });
    model.screens.push(models::Screen { name: "under".into(), ..model.screens[0].clone() });
    groups.push(groups[1].clone());
    let thing = |node, at, material| {
        let (model, group) = cube(material, Detail::High);
        let turn = Quat::from_rotation_vector([0.4, 0.6, 0.0]);
        let pose = Pose { at, turn: [turn.x, turn.y, turn.z, turn.w], scale: [0.5; 3] };
        Thing { node, nth: 0, model: Arc::new(model), groups: vec![Arc::new(group)], pose, in_sky: false }
    };
    // Two parts of many triangles, a small ball on a large one, that are before it here and there only.
    let (mut balls, group) = ball(0.3, PI);
    let on_it = Pose { at: [0.1, 0.1, 0.1], scale: [0.4; 3], ..Pose::IDENTITY };
    balls.parts.push(Part { parent: Some(0), rest: on_it, ..balls.parts[0] });
    balls.groups.push(Placed { part: 1, ..balls.groups[0] });
    let group = Arc::new(group);
    let pose = Pose { at: [-0.05, 0.15, -1.5], scale: [0.5; 3], ..Pose::IDENTITY };
    let balls =
        Thing { node: 6, nth: 6, model: Arc::new(balls), groups: vec![group.clone(), group], pose, in_sky: false };
    // Before the sharp one, through it, behind it, and where it is not.
    let all = [
        balls,
        Thing { model: Arc::new(model), groups, ..thing(0, [0.0, -0.4, -2.6], Material::Metal) },
        thing(2, [0.35, -0.5, -2.0], Material::Glows),
        thing(3, [-0.3, -0.35, -2.7], Material::Satin),
        thing(4, [0.1, 0.0, -3.6], Material::Glows),
        thing(5, [1.6, -0.4, -2.6], Material::Satin),
    ];
    let mut things = Things::new(true, all);
    things.small = Some(small);
    let pink = painted([90, 60], |_| [1.0, 0.0, 1.0, 1.0]);
    things.pictures = [Fills { screen: "under".into(), ..fills(0, &pink) }].into();
    let world = begun(&card, &gpu, &things);
    let nothing = Panels::default();
    let scene = Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), 0.91, Some(APART), &nothing) };
    hung(&card, &gpu, &scene, &world);
    let (mut target, [shows, behind], whole) = as_in_one(&card, &gpu, &scene, &world, "sharp");
    let pinks = || in_apart().filter(|&(x, y)| shows(x, y)[3] == 255 && near(rgb(shows(x, y)), [255, 0, 255]));
    assert!(pinks().count() > 500, "the picture is as sharp");
    // One who looks nearer until it fills the view has it as coarse as the others, but for the view on it; and as sharp
    // again only from farther away than that.
    let sharp_by = |fov| {
        let scene = Scene { reticle: None, ..Scene::new(scene.time, turned(0.0), fov, scene.stereo, &nothing) };
        drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
        in_apart().filter(|&(x, y)| shows(x, y)[3] == 255).count()
    };
    let [there, nearer, _, back, again] = [0.91, 0.87, 0.7, 0.87, 0.91].map(sharp_by);
    assert!(nearer > there && nearer > back + 20_000 && again == there, "{there}, {nearer}, {back}, {again}");
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    // Behind the panels it is missing, until the world gives way.
    let wrong = || in_apart().zip(&whole).filter(|&((x, y), one)| far(rgb(behind(x / 2, y / 2)), *one)).count();
    let before = wrong();
    softens(&world);
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    let after = wrong();
    assert!(after + 15_000 < before, "{after}, {before}");
}

/// Without a view the things with pictures are sharp, as in one frame: the largest first, as far as they don't fill the
/// view together, and none that looks small. One that is stays so for a while as they come nearer. As the world gives way
/// none is.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn pictures_are_sharp_without_a_view() {
    let (card, gpu) = open();
    let cube =
        Thing { node: 3, nth: 3, pose: Pose { at: [-0.8, -0.3, -2.5], scale: [0.3; 3], ..Pose::IDENTITY }, ..a_cube() };
    // The largest partly behind the cube, one beside it, and a small one far behind them.
    let frames = [([-0.6, 0.0, -3.0], 0.2), ([0.75, 0.0, -3.6], -0.2), ([0.2, 0.0, -14.0], 0.0)];
    let colours: [[f32; 4]; 3] = [[1.0, 0.0, 1.0, 1.0], [1.0, 1.0, 0.0, 1.0], [0.0, 1.0, 1.0, 1.0]];
    let mut things = Things::new(false, (0..).zip(frames).map(|(n, (at, turn))| frame(n, at, turn)).chain([cube]));
    things.pictures = (0..).zip(colours).map(|(n, colour)| fills(n, &painted([90, 60], move |_| colour))).collect();
    let world = begun(&card, &gpu, &things);
    let nothing = Panels::default();
    let from = |fov| Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(0.0), fov, Some(APART), &nothing) };
    let scene = from(1.17);
    hung(&card, &gpu, &scene, &world);
    let (mut target, [shows, _], _) = as_in_one(&card, &gpu, &scene, &world, "sharp-pictures");
    let are_sharp = || {
        let is =
            |colour: [f32; 4], [r, g, b, a]: [u8; 4]| a == 255 && near([r, g, b], rgb(colour.map(|c| 255 * c as u8)));
        colours.map(|colour| in_apart().filter(|&(x, y)| is(colour, shows(x, y))).count() > 5000)
    };
    assert_eq!(are_sharp(), [true, true, false]);
    for (fov, sharp) in [(1.1, [true, true, false]), (0.95, [true, false, false]), (1.1, [true, false, false])] {
        drawn(gpu.draw(&mut target, &from(fov), Some(&world)).unwrap());
        assert_eq!(are_sharp(), sharp, "{fov}");
    }
    softens(&world);
    drawn(gpu.draw(&mut target, &scene, Some(&world)).unwrap());
    assert!(in_apart().all(|(x, y)| shows(x, y)[3] == 0));
}

/// Of two pictures that look equally large and have no room together one is sharp, and stays so as the head trembles.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn of_two_alike_one_stays_sharp() {
    let (card, gpu) = open();
    let mut things = Things::new(false, [frame(0, [-0.65, 0.0, -3.1], 0.0), frame(1, [0.65, 0.0, -3.1], 0.0)]);
    let colours = [[1.0, 0.0, 1.0, 1.0], [1.0, 1.0, 0.0, 1.0]];
    things.pictures = (0..).zip(colours).map(|(n, colour)| fills(n, &painted([90, 60], move |_| colour))).collect();
    let world = begun(&card, &gpu, &things);
    let nothing = Panels::default();
    let by = |turn| Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(turn), 0.95, Some(APART), &nothing) };
    hung(&card, &gpu, &by(0.0), &world);
    let (mut target, [shows, _], _) = as_in_one(&card, &gpu, &by(0.004), &world, "alike");
    let mut are_sharp = |turn| {
        drawn(gpu.draw(&mut target, &by(turn), Some(&world)).unwrap());
        let many = |colour: [f32; 4]| {
            let is = |[r, g, b, a]: [u8; 4]| a == 255 && near([r, g, b], rgb(colour.map(|c| 255 * c as u8)));
            in_apart().filter(|&(x, y)| is(shows(x, y))).count() > 5000
        };
        colours.map(many)
    };
    let first = are_sharp(0.004);
    assert_ne!(first[0], first[1]);
    for turn in [-0.004, 0.004, -0.004] {
        assert_eq!(are_sharp(turn), first, "{turn}");
    }
}

/// A picture is sharp rather than the thing with the view. Where one of the two is a sliver at the edge of sight, which
/// comes and goes as the head trembles, the other stays sharp.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_sliver_leaves_the_other_sharp() {
    let (card, gpu) = open();
    let (model, groups) = board();
    let (model, groups) = (Arc::new(model), groups.map(Arc::new).to_vec());
    let pink = painted([90, 60], |_| [1.0, 0.0, 1.0, 1.0]);
    let nothing = Panels::default();
    for (view, picture, side, picture_is) in [(-0.6, 0.7, 1.0, true), (-2.1, 0.0, 1.0, true), (0.0, 2.1, -1.0, false)] {
        let thing = Thing { model: model.clone(), groups: groups.clone(), ..frame(0, [view, -0.4, -3.1], 0.0) };
        let mut things = Things::new(false, [thing, frame(1, [picture, -0.4, -3.1], 0.0)]);
        (things.small, things.pictures) = (Some(a_view(&model, &groups)), [fills(1, &pink)].into());
        let world = begun(&card, &gpu, &things);
        let by =
            |turn| Scene { reticle: None, ..Scene::new(Duration::ZERO, turned(turn), 0.91, Some(APART), &nothing) };
        hung(&card, &gpu, &by(0.0), &world);
        let (mut target, [shows, _], _) = as_in_one(&card, &gpu, &by(0.0), &world, "sliver");
        for turn in (0..=8).chain((0..=8).rev()) {
            drawn(gpu.draw(&mut target, &by(side * 0.01 * turn as f32), Some(&world)).unwrap());
            let on = in_apart().map(|(x, y)| shows(x, y)).filter(|on| on[3] == 255);
            let (pinks, others): (Vec<_>, Vec<_>) = on.partition(|on| near(rgb(*on), [255, 0, 255]));
            let sharp = [others.len() > 300_000, pinks.len() > 200_000];
            assert_eq!(sharp, [!picture_is, picture_is], "{view} {picture} {turn}");
        }
    }
}
