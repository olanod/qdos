//! The image's logo, as it shows on a screen.

use super::{
    pictures::{painted, write},
    *,
};
use crate::logo::Logo;

/// A ring, and in it a square: each of its pixels white or clear, with no two of the same kind side by side but by the
/// pair, as a screen with half the lines shows each four as one.
const SIZE: [u32; 2] = [480, 240];

fn is_white([x, y]: [u32; 2]) -> bool {
    let [across, down] = [x / 2 * 2 + 1, y / 2 * 2 + 1].map(|at| at as f32);
    let from_middle = (across - 240.0).hypot(down - 120.0);
    (84.0..108.0).contains(&from_middle) || (across - 240.0).abs().max((down - 120.0).abs()) < 24.0
}

/// The logo comes in a few frames, black until then, and shows in the middle on black: pixel by pixel as its file has
/// it on a screen of 2160 lines, and half as large on one of 1080, as sharp.
#[test]
#[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
fn the_logo_shows_alone_in_the_middle_and_sharp() {
    let (card, gpu) = open();
    let pixel = |at: [f32; 2]| {
        let at = std::array::from_fn(|i| (at[i] * SIZE[i] as f32) as u32);
        [1.0, 1.0, 1.0, if is_white(at) { 1.0 } else { 0.0 }]
    };
    let file = painted(SIZE, pixel).bytes().to_vec();
    for (screen, times) in [([3840, 2160], 1), ([1920, 1080], 2), ([1920, 1200], 0)] {
        let logo = Logo::new(file.clone()).unwrap();
        let (mut target, pixel) = buffer(&card, &gpu, screen[0], screen[1]);
        let all = || (0..screen[1]).flat_map(|y| (0..screen[0]).map(move |x| [x, y]));
        let scene = logo.scene(Duration::ZERO, screen);
        while scene.moves() {
            drawn(gpu.draw(&mut target, &scene, None).unwrap());
            // Looked at on one of them, as it takes long.
            assert!(!scene.moves() || times != 2 || all().all(|[x, y]| pixel(x, y) == [0; 3]));
        }
        drawn(gpu.draw(&mut target, &scene, None).unwrap());
        write(&format!("logo-{}", screen[1]), screen, &pixel);
        if times == 0 {
            // As large a part of the height as on the others.
            let rows = (0..screen[1]).filter(|&y| (0..screen[0]).any(|x| pixel(x, y) == [255; 3])).count();
            assert!((118..=122).contains(&rows), "{rows}");
            continue;
        }
        let of_file = |at: [u32; 2]| {
            let from = std::array::from_fn::<_, 2, _>(|i| (screen[i] - SIZE[i] / times) / 2);
            let at = [0, 1].map(|i| at[i].checked_sub(from[i]).map(|at| at * times).filter(|&at| at < SIZE[i]));
            matches!(at, [Some(x), Some(y)] if is_white([x, y]))
        };
        let wrong = all().filter(|&[x, y]| pixel(x, y) != [if of_file([x, y]) { 255 } else { 0 }; 3]).count();
        assert_eq!(wrong, 0, "of {} lines", screen[1]);
    }
}
