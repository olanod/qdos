//! Where the world has a plane of its own, which is coarser than the panels', the thing whose screen shows a view is
//! drawn on theirs, as sharp as they are. What is before it in the world is cut out of it there, so that the world
//! shows: of the others, only the triangles that may be, as they are drawn once more for that.

use std::ops::Range;

use ash::vk;
use spatial::Matrix;

use super::{moves::Place, sight::shows};

/// The middle of a ball, and its radius.
pub type Ball = ([f32; 3], f32);

/// Some triangles of a part of a thing that are one after the other in its mesh: which of its indices, and a ball in
/// the part's own frame that has them all.
pub struct Block {
    pub part: u32,
    pub indices: Range<u32>,
    ball: Ball,
}

impl Block {
    /// How many indices one has at the most.
    const MOST: u32 = 3 * 32;

    /// Those of the `parts` of a mesh, the corner of each of whose indices is `at` a place.
    pub fn all(parts: &[(u32, Range<u32>)], at: impl Fn(u32) -> [f32; 3]) -> Vec<Block> {
        let blocks = parts.iter().flat_map(|(part, Range { start, end })| {
            let of = |from| Block::new(*part, from..(from + Block::MOST).min(*end), &at);
            (*start..*end).step_by(Block::MOST as usize).map(of).collect::<Vec<_>>()
        });
        blocks.collect()
    }

    fn new(part: u32, indices: Range<u32>, at: impl Fn(u32) -> [f32; 3]) -> Block {
        let corners = || indices.clone().map(&at);
        let middle = [0, 1, 2].map(|n| {
            let along = || corners().map(|at| at[n]);
            (along().fold(f32::MAX, f32::min) + along().fold(f32::MIN, f32::max)) / 2.0
        });
        let radius = corners().map(|at| long([0, 1, 2].map(|n| at[n] - middle[n]))).fold(0.0, f32::max);
        Block { part, indices, ball: (middle, radius) }
    }

    /// A ball that has them all, as its part is in this `place`.
    pub fn ball(&self, place: &Place) -> Ball {
        let (middle, radius) = self.ball;
        (place.at(middle), radius * place.scale())
    }
}

/// What a thing takes up of what an eye sees, and how far away it goes.
pub struct Covers {
    /// As the eye's, but that only this is in view.
    clip: Matrix,
    /// From where to where it is across and down, from 0 to 1.
    ends: [[f32; 2]; 2],
    far: f32,
}

impl Covers {
    /// What has these balls takes up, as `clip` has the eye see it; none if nothing of it is in view.
    pub fn of(clip: &Matrix, balls: impl Iterator<Item = Ball>) -> Option<Covers> {
        let (mut ends, mut far) = ([[1.0f32, -1.0f32]; 2], f32::MIN);
        for ball in balls.filter(|&(middle, radius)| shows(clip, middle, radius)) {
            for (end, [from, to]) in ends.iter_mut().zip(ends_of(clip, ball)) {
                *end = [end[0].min(from).max(-1.0), end[1].max(to).min(1.0)];
            }
            far = far.max(away(clip, ball)[1]);
        }
        let [[left, right], [top, bottom]] = ends;
        if left >= right || top >= bottom {
            return None;
        }
        let clip = clip.map(|[x, y, z, w]| {
            let within = |at: f32, [from, to]: [f32; 2]| (2.0 * at - (from + to) * w) / (to - from);
            [within(x, ends[0]), within(y, ends[1]), z, w]
        });
        Some(Covers { clip, ends: ends.map(|end| end.map(|at| (at + 1.0) / 2.0)), far })
    }

    /// Whether what has this ball may be before some of it.
    pub fn is_behind(&self, ball: Ball) -> bool {
        away(&self.clip, ball)[0] < self.far && shows(&self.clip, ball.0, ball.1)
    }

    /// The pixels that it is on, of the eye's part of a screen, which begins there and has this width and height.
    pub fn on(&self, [left, width, height]: [u32; 3]) -> vk::Rect2D {
        let along = |[from, to]: [f32; 2], size: u32| {
            let [from, to] = [(from * size as f32).floor(), (to * size as f32).ceil()].map(|at| at as u32);
            (from, to.min(size) - from)
        };
        let ((x, width), (y, height)) = (along(self.ends[0], width), along(self.ends[1], height));
        vk::Rect2D {
            offset: vk::Offset2D { x: (left + x) as i32, y: y as i32 },
            extent: vk::Extent2D { width, height },
        }
    }
}

/// How far ahead of the eye a ball begins and ends.
fn away(clip: &Matrix, ([x, y, z], radius): Ball) -> [f32; 2] {
    let [a, b, c, d] = clip.map(|column| column[3]);
    let (middle, radius) = (a * x + b * y + c * z + d, radius * long([a, b, c]));
    [middle - radius, middle + radius]
}

/// From where to where in clip space a ball is, across and down, at the most.
fn ends_of(clip: &Matrix, (middle, radius): Ball) -> [[f32; 2]; 2] {
    let mut ends = [[f32::MAX, f32::MIN]; 2];
    for corner in 0..8 {
        let at = [0, 1, 2].map(|n| middle[n] + if corner >> n & 1 == 1 { radius } else { -radius });
        let [x, y, _, w]: [f32; 4] =
            std::array::from_fn(|row| (0..3).map(|n| clip[n][row] * at[n]).sum::<f32>() + clip[3][row]);
        // One beside the eye or behind it may be anywhere.
        let on = if w > 0.05 { [[x / w; 2], [y / w; 2]] } else { [[-1.0, 1.0]; 2] };
        for (end, [from, to]) in ends.iter_mut().zip(on) {
            *end = [end[0].min(from), end[1].max(to)];
        }
    }
    ends
}

fn long(at: [f32; 3]) -> f32 {
    at.iter().map(|c| c * c).sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An eye that sees 45° to each side, ahead towards -z, with the depth of 0.1 m over the distance.
    const CLIP: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, -1.0, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, 0.1, 0.0]];

    /// What is before a thing, beside its middle or through it may hide it; what is behind it, to its side, above it or
    /// behind the eye does not.
    #[test]
    fn what_may_be_before_it() {
        let covers = Covers::of(&CLIP, [([1.0, 0.0, -4.0], 0.5)].into_iter()).unwrap();
        for (at, may) in [
            ([0.5, 0.0, -2.0], true),
            ([1.0, 0.0, -4.5], true),
            ([1.0, 0.0, -4.9], false),
            ([-0.5, 0.0, -2.0], false),
            ([0.5, 1.0, -2.0], false),
            ([0.0, 0.0, 1.0], false),
        ] {
            assert_eq!(covers.is_behind((at, 0.2)), may, "{at:?}");
        }
        // A large one that it stands on, and one so far below that all of it is.
        assert!(covers.is_behind(([1.0, -20.4, -4.0], 20.0)) && !covers.is_behind(([0.0, -20.5, 0.0], 20.0)));
        let vk::Rect2D { offset, extent } = covers.on([1000, 1000, 500]);
        assert!((1500..1600).contains(&offset.x) && (180..250).contains(&offset.y));
        assert!((140..260).contains(&extent.width) && (60..130).contains(&extent.height));
        // To the edge of what is seen, and past it.
        let part = Covers::of(&CLIP, [([4.0, 0.0, -4.0], 0.5)].into_iter()).unwrap().on([0, 1000, 500]);
        assert_eq!(part.offset.x as u32 + part.extent.width, 1000);
        assert!(Covers::of(&CLIP, [([9.0, 0.0, -4.0], 0.5)].into_iter()).is_none());
        assert!(Covers::of(&CLIP, [([0.0, 0.0, 4.0], 0.5)].into_iter()).is_none());
    }

    /// Each triangle of each part is in one block, and each of its corners in the block's ball.
    #[test]
    fn blocks_have_all_triangles() {
        let at = |n: u32| [n as f32, (n % 7) as f32, 1.0];
        let blocks = Block::all(&[(3, 0..300), (5, 300..306)], at);
        let indices: Vec<_> = blocks.iter().map(|block| (block.part, block.indices.clone())).collect();
        assert_eq!(indices, [(3, 0..96), (3, 96..192), (3, 192..288), (3, 288..300), (5, 300..306)]);
        for Block { indices, ball: (middle, radius), .. } in blocks {
            for corner in indices.map(at) {
                assert!(long([0, 1, 2].map(|n| corner[n] - middle[n])) <= radius);
            }
        }
    }
}
