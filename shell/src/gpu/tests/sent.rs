//! Apps' pictures: how they come, and what is seen of them.

use panels::Pictured;
use s4_conduit::Bytes;

use super::{pictures::painted, *};

const SCREEN: [u32; 2] = [1920, 1080];
/// What is in the picture's place, and what is drawn after it.
const INSTEAD: [u8; 3] = [200, 30, 30];
const AFTER: [u8; 3] = [30, 30, 200];

/// The picture that is `size` large on the first panel, on a `ground` of one colour, its corners round
/// by `radius`, with something over its first 40 pixels.
fn page(png: &s4_conduit::s4_rui::Picture, size: [f32; 2], radius: f32, ground: [u8; 3]) -> Panels {
    let quad = |rect, uv, [r, g, b]: [u8; 3]| panels::Quad { rect, slant: [0.0; 2], uv, color: [r, g, b, 255] };
    let at = [[300.0, 200.0], [300.0 + size[0], 200.0 + size[1]]];
    let whole = [[0.0; 2], [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32)];
    let ink = [
        quad(at, panels::SOLID, INSTEAD),
        quad(at, [[0.0; 2], [1.0; 2]], [255; 3]),
        quad([at[0], at[0].map(|from| from + 40.0)], panels::SOLID, AFTER),
    ];
    let picture = Arc::new(Picture::new(png.reference(), Bytes(png.bytes().to_vec())).unwrap());
    let pictures = vec![(Pictured { of: png.reference(), instead: 0..1, size, radius }, Some(picture))];
    let solid = placed(0, &[quad(whole, panels::SOLID, ground)]);
    let level = Level { solid, ink: placed(0, &ink), pictures, rounds: vec![2], ..Level::default() };
    let mut panels = Panels::default();
    panels[0] = Some(Shown { levels: [level].into(), boxes: Arc::default(), at_side: false });
    panels
}

/// Draws `panels` until all pictures there have come, and says how many frames that took, and gives the
/// pixel that is so far across and down the picture of a `page`. Until then, and only until then, all
/// frames show what is in its place.
fn comes<'a>(card: &'a OwnedFd, gpu: &'a Gpu, panels: &Panels) -> (usize, impl Fn([f32; 2]) -> [u8; 3] + use<'a>) {
    let scene = Scene { reticle: None, ..scene(Quat::IDENTITY, None, panels, &[]) };
    let (mut target, pixel) = buffer(card, gpu, SCREEN[0], SCREEN[1]);
    let place = &scene.world[0][0].ink[6..12];
    let [from, to] = [5, 1].map(|corner| screen(&scene.eyes(SCREEN)[0], SCREEN[1], place[corner].at));
    let at = move |across: [f32; 2]| {
        let [x, y] = std::array::from_fn(|i| (from[i] + across[i] * (to[i] - from[i])) as u32);
        pixel(x, y)
    };
    for frames in 1.. {
        let moves = scene.moves();
        drawn(gpu.draw(&mut target, &scene, None).unwrap());
        assert_eq!(moves, near(at([0.5; 2]), INSTEAD));
        if !moves {
            return (frames, at);
        }
    }
    unreachable!()
}

/// A picture is copied in parts, a frame each, and what is in its place shows until all of it is there;
/// then its corners show the ground, and what is drawn after it is over it. A frame that was not
/// submitted copied nothing.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_picture_comes_a_part_a_frame() {
    let (card, gpu) = open();
    let ground = [90, 120, 60];
    let png = painted([2048, 1024], |[x, _]| if x < 0.5 { [0.0, 1.0, 0.0, 1.0] } else { [1.0, 1.0, 0.0, 1.0] });
    let panels = page(&png, [400.0, 200.0], 30.0, ground);
    let shown = Scene { reticle: None, ..scene(Quat::IDENTITY, None, &panels, &[]) };
    let (mut target, _) = buffer(&card, &gpu, SCREEN[0], SCREEN[1]);
    while shown.pictures().any(|(_, picture)| picture.since().is_none()) {
        drawn(gpu.draw(&mut target, &shown, None).unwrap());
    }
    // SAFETY: as in `Gpu::draw`; it is never submitted.
    unsafe { gpu.record(&mut target, &shown, None, vk::ImageLayout::GENERAL, vk::QUEUE_FAMILY_FOREIGN_EXT) }.unwrap();
    let (frames, at) = comes(&card, &gpu, &panels);
    // 8 MiB and a third.
    assert!(frames > 10, "{frames}");
    assert!(near(at([0.4, 0.5]), [0, 255, 0]) && near(at([0.6, 0.5]), [255, 255, 0]), "{:?}", at([0.4, 0.5]));
    assert!(near(at([0.05, 0.05]), AFTER));
    let corner = [at([0.99, 0.02]), at([0.99, 0.98]), at([0.01, 0.98])];
    assert!(corner.iter().all(|&corner| near(corner, ground)), "{corner:?}");
    // It is there at once for another target, and not read again.
    assert_eq!(comes(&card, &gpu, &panels).0, 1);
    // One in two places comes as well, and both are one run, over the ink.
    let mut panels = page(&png, [400.0, 200.0], 30.0, ground);
    let one = panels[0].as_ref().unwrap().levels[0].clone();
    let (place, picture) = one.pictures[0].clone();
    let next = (Pictured { instead: 2..2, ..place }, picture.clone());
    let two = Level { pictures: vec![one.pictures[0].clone(), next], rounds: Vec::new(), ..one.clone() };
    panels[0].as_mut().unwrap().levels = [two.clone()].into();
    assert!(comes(&card, &gpu, &panels).0 > 10);
    // So are those on several panels, but for one of another size, or where something goes over them.
    let pictures = |levels: &[&Level]| {
        let world = levels.iter().map(|level| std::slice::from_ref(*level)).collect();
        let scene = Scene { world, reticle: None, ..scene(Quat::IDENTITY, None, &panels, &[]) };
        scene.runs().iter().map(|run| matches!(run.kind, Kind::Picture { .. })).collect::<Vec<_>>()
    };
    let mut larger = one.clone();
    larger.pictures[0].0.size = [800.0, 400.0];
    assert_eq!(pictures(&[&two, &two]), [false, false, true]);
    assert_eq!(pictures(&[&two, &larger, &one]), [false, false, true, true, false]);
    // With nothing in its place, as a photo of someone without initials, it leaves out nothing else.
    let bare =
        [Level { pictures: vec![(Pictured { instead: 1..1, ..one.pictures[0].0.clone() }, picture)], ..one.clone() }];
    let bare = Scene { world: vec![&bare], reticle: None, ..scene(Quat::IDENTITY, None, &panels, &[]) };
    let runs = bare.runs();
    let ink: Vec<_> = runs.iter().filter(|run| run.kind != Kind::Solid).collect();
    assert_eq!(
        ink.iter().map(|run| matches!(run.kind, Kind::Picture { .. })).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(ink.iter().flat_map(|run| run.parts.concat()).collect::<Vec<_>>(), one.ink);
    // A file that is no picture of its size never comes, and nothing waits for it.
    let mut broken = png.bytes().to_vec();
    broken.truncate(200);
    let panels = page(&s4_conduit::s4_rui::Picture::png(&broken).unwrap(), [400.0, 200.0], 30.0, ground);
    let scene = Scene { reticle: None, ..scene(Quat::IDENTITY, None, &panels, &[]) };
    let (mut target, _) = buffer(&card, &gpu, SCREEN[0], SCREEN[1]);
    while scene.moves() {
        drawn(gpu.draw(&mut target, &scene, None).unwrap());
    }
    assert!(scene.pictures().all(|(_, picture)| !picture.is_there()));
}

/// A picture in a place of another shape fills it from the middle, not squeezed, and its corners are the
/// place's: here a disc's, as of a photo.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_picture_fills_a_place_of_another_shape() {
    let (card, gpu) = open();
    let ground = [90, 120, 60];
    // Green in the square in its middle, red beside that.
    let colour = |along: f32| if (along - 0.5).abs() < 1.0 / 6.0 { [0.0, 1.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0, 1.0] };
    for png in [painted([600, 200], |[x, _]| colour(x)), painted([200, 600], |[_, y]| colour(y))] {
        let (_, at) = comes(&card, &gpu, &page(&png, [200.0; 2], 100.0, ground));
        let inside = [[0.03, 0.5], [0.97, 0.5], [0.5, 0.03], [0.5, 0.97], [0.5, 0.5]].map(&at);
        assert!(inside.iter().all(|&pixel| near(pixel, [0, 255, 0])), "{inside:?}");
        let corners = [[0.9, 0.1], [0.9, 0.9], [0.1, 0.9]].map(&at);
        assert!(corners.iter().all(|&corner| near(corner, ground)), "{corners:?}");
    }
}

/// The edge of what a picture shows is as soft as it says, on dark ground and on light, also of one shown
/// far smaller than it is: it takes no colour of the pixels that are clear, and gets no rim.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn a_see_through_picture_has_no_rim() {
    let (card, gpu) = open();
    // Paper, whose edges go from all to nothing, beside red that is clear.
    let paper = |inside: f32| if inside > 0.0 { [1.0, 1.0, 1.0, inside.min(1.0)] } else { [1.0, 0.0, 0.0, 0.0] };
    let soft = painted([1600, 800], |[x, _]| paper(20.0 * (0.3 - (x - 0.5).abs())));
    let hard = painted([1600, 800], |[x, _]| paper(1e6 * (0.3003 - (x - 0.5).abs())));
    let half = painted([64, 32], |_| paper(0.5));
    for ground in [[10, 10, 10], [130; 3], [255; 3]] {
        for png in [&soft, &hard] {
            for size in [[200.0, 100.0], [610.0, 305.0]] {
                let (_, at) = comes(&card, &gpu, &page(png, size, 0.0, ground));
                let row: Vec<_> = (100..995).map(|n| at([n as f32 / 1000.0, 0.7])).collect();
                let grey = |[r, g, b]: [u8; 3]| r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1;
                assert!(row.iter().all(|&pixel| grey(pixel)), "{ground:?} {size:?} {row:?}");
                let middle = row.len() / 2;
                assert!(
                    row[..middle].is_sorted_by(|a, b| a[0] <= b[0].saturating_add(1)),
                    "{ground:?} {size:?} {row:?}"
                );
                assert!(near(row[0], ground) && near(row[middle], [255; 3]), "{row:?}");
            }
        }
        let (_, at) = comes(&card, &gpu, &page(&half, [200.0, 100.0], 0.0, ground));
        assert!(near(at([0.7; 2]), ground.map(|c| c.midpoint(255))), "{:?}", at([0.7; 2]));
    }
}
