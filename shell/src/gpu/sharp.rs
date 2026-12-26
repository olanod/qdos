//! Where the world has a plane of its own, which is coarser than the panels', the thing whose screen shows a view is
//! drawn on theirs, as sharp as they are. What is before it in the world is cut out of it there, so that the world
//! shows: of the others, only the triangles that may be, as they are drawn once more for that.

use std::ops::Range;

use ash::vk;
use spatial::Matrix;

use super::{moves::Place, world::Ends};

/// What of a mesh one part of a thing moves: its number, its ends, and its triangles in blocks that are each close
/// together, by which of the mesh's indices they are. All ends are in the part's own frame.
pub struct Piece {
    pub part: usize,
    ends: Ends,
    blocks: Vec<(Range<u32>, Ends)>,
}

impl Piece {
    /// How many triangles a block has at the most.
    const MOST: usize = 32;
    /// So many indices more are drawn along rather than drawing twice: that takes the frames' thread longer than
    /// these the GPU.
    const ALONG: u32 = 4 * 3 * Piece::MOST as u32;

    pub fn new(part: usize) -> Piece {
        Piece { part, ends: NONE, blocks: Vec::new() }
    }

    /// Adds these triangles, whose corners are `at` their places, and whose indices are those from `first` on. It
    /// puts them in the order of the blocks: along a curve through all of the box about them that seldom leaps.
    pub fn add(&mut self, triangles: &mut [[u16; 3]], first: u32, at: impl Fn(u16) -> [f32; 3]) {
        let ends_of = |triangles: &[[u16; 3]]| triangles.iter().flatten().map(|&corner| at(corner)).fold(NONE, with);
        let all = ends_of(triangles);
        triangles.sort_by_cached_key(|corners| {
            let corners = corners.map(&at);
            // Of three numbers of ten bits, how far along each side it is, those of the same weight side by side.
            let along = [0, 1, 2].map(|n| {
                let ([low, high], sum) = (all[n], corners[0][n] + corners[1][n] + corners[2][n]);
                (1023.0 * (sum / 3.0 - low) / (high - low)) as u32
            });
            (0..30).map(|bit| (along[bit % 3] >> (bit / 3) & 1) << bit).sum::<u32>()
        });
        for (block, first) in triangles.chunks(Piece::MOST).zip((first..).step_by(3 * Piece::MOST)) {
            let ends = ends_of(block);
            self.ends = [0, 1].map(|end| ends.map(|along| along[end])).into_iter().fold(self.ends, with);
            self.blocks.push((first..first + 3 * block.len() as u32, ends));
        }
    }

    /// The indices to draw for all of its triangles that may be before what `covers` this, as its part is in this
    /// `place`.
    pub fn before(&self, covers: &Covers, place: &Place) -> Vec<Range<u32>> {
        let planes = covers.planes.map(|plane| place.plane(plane));
        // Some corner of a box is on the inner side of each.
        let is_in = |ends: &Ends| {
            planes.iter().all(|[of @ .., from]| {
                from + ends.iter().zip(of).map(|([low, high], of)| (low * of).max(high * of)).sum::<f32>() >= 0.0
            })
        };
        let mut all = Vec::<Range<u32>>::new();
        if !is_in(&self.ends) {
            return all;
        }
        for (block, _) in self.blocks.iter().filter(|(_, ends)| is_in(ends)) {
            match all.last_mut() {
                Some(last) if block.start <= last.end + Piece::ALONG => last.end = block.end,
                _ => all.push(block.clone()),
            }
        }
        all
    }
}

const NONE: Ends = [[f32::MAX, f32::MIN]; 3];

/// The ends of what is in these, and at this place too.
fn with(ends: Ends, at: [f32; 3]) -> Ends {
    [0, 1, 2].map(|n| [ends[n][0].min(at[n]), ends[n][1].max(at[n])])
}

/// What a thing takes up of what an eye sees.
pub struct Covers {
    /// From where to where it is across and up, in clip space, as the shaders have it: 1 is at the top.
    ends: [[f32; 2]; 2],
    /// Those of its sides, of the eye, and behind it: what is before it has some of it on the inner side of each.
    planes: [[f32; 4]; 6],
}

impl Covers {
    /// What a thing of these pieces takes up, whose parts are in these `places`, as `clip` has the eye see it; none if
    /// nothing of it is in view.
    pub fn of(clip: &Matrix, pieces: &[Piece], places: &[Place]) -> Option<Covers> {
        let row = |n: usize| clip.map(|column| column[n]);
        let [across, up, away] = [0, 1, 3].map(row);
        let (mut ends, mut far) = ([[1.0f32, -1.0f32]; 2], 0.0f32);
        for piece in pieces {
            for corner in 0..8 {
                let at = places.get(piece.part)?.at([0, 1, 2].map(|n| piece.ends[n][corner >> n & 1]));
                let [x, y, w] = [across, up, away].map(|[a, b, c, d]| a * at[0] + b * at[1] + c * at[2] + d);
                // What is beside the eye or behind it may be anywhere.
                let on = if w > 0.05 { [[x / w; 2], [y / w; 2]] } else { [[-1.0, 1.0]; 2] };
                for (end, [from, to]) in ends.iter_mut().zip(on) {
                    *end = [end[0].min(from).max(-1.0), end[1].max(to).min(1.0)];
                }
                far = far.max(w);
            }
        }
        let [[left, right], [bottom, top]] = ends;
        if far <= 0.0 || left >= right || bottom >= top {
            return None;
        }
        let side = |of: [f32; 4], at: f32, by: f32| [0, 1, 2, 3].map(|n| by * (of[n] - at * away[n]));
        let [a, b, c, d] = away;
        let planes = [
            side(across, left, 1.0),
            side(across, right, -1.0),
            side(up, bottom, 1.0),
            side(up, top, -1.0),
            away,
            [-a, -b, -c, far - d],
        ];
        Some(Covers { ends, planes })
    }

    /// The pixels that it is on, of the eye's part of a screen, which begins there and has this width and height.
    pub fn on(&self, [left, width, height]: [u32; 3]) -> vk::Rect2D {
        let along = |[from, to]: [f32; 2], size: u32| {
            let on = |at: f32| (at + 1.0) / 2.0 * size as f32;
            // One pixel at the least.
            let from = (on(from) as u32).min(size - 1);
            (from, (on(to).ceil() as u32).clamp(from + 1, size) - from)
        };
        let [across, [bottom, top]] = self.ends;
        let ((x, width), (y, height)) = (along(across, width), along([-top, -bottom], height));
        vk::Rect2D {
            offset: vk::Offset2D { x: (left + x) as i32, y: y as i32 },
            extent: vk::Extent2D { width, height },
        }
    }
}

#[cfg(test)]
mod tests {
    use models::Pose;

    use super::*;

    /// An eye that sees 45° to each side, ahead towards -z, with the depth of 0.1 m over the distance.
    const CLIP: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, 0.1, 0.0]];

    fn at(at: [f32; 3]) -> Place {
        Place::new(&Pose { at, ..Pose::IDENTITY })
    }

    /// A triangle as large as its box, which is so far to each side.
    fn piece(half: f32) -> Piece {
        let mut piece = Piece::new(0);
        let corners = [[-half; 3], [half; 3], [half, -half, half]];
        piece.add(&mut [[0, 1, 2]], 0, |n| corners[usize::from(n)]);
        piece
    }

    /// What is before a thing, beside its middle or through it may hide it; what is behind it, to its side, above it or
    /// behind the eye does not.
    #[test]
    fn what_may_be_before_it() {
        let of = |half, place| Covers::of(&CLIP, &[piece(half)], &[at(place)]);
        let covers = of(0.5, [1.0, 0.0, -4.0]).unwrap();
        for (place, may) in [
            ([0.5, 0.0, -2.0], true),
            ([1.0, 0.0, -4.6], true),
            ([1.0, 0.0, -4.8], false),
            ([-0.5, 0.0, -2.0], false),
            ([0.5, 1.0, -2.0], false),
            ([0.0, 0.0, 1.0], false),
        ] {
            assert_eq!(!piece(0.2).before(&covers, &at(place)).is_empty(), may, "{place:?}");
        }
        let vk::Rect2D { offset, extent } = covers.on([1000, 1000, 500]);
        assert_eq!([offset.x, offset.y], [1555, 214]);
        assert_eq!([extent.width, extent.height], [160, 72]);
        // One further up is nearer the top.
        assert_eq!(of(0.5, [1.0, 1.0, -4.0]).unwrap().on([0, 1000, 500]).offset.y, 142);
        // To the edge of what is seen, and past it.
        let part = of(0.5, [4.0, 0.0, -4.0]).unwrap().on([0, 1000, 500]);
        assert_eq!(part.offset.x as u32 + part.extent.width, 1000);
        assert!(of(0.5, [9.0, 0.0, -4.0]).is_none() && of(0.5, [0.0, 0.0, 4.0]).is_none());
    }

    /// Each triangle is in one block, with all its corners, and those of one are mostly close together, in whatever
    /// order they came.
    #[test]
    fn blocks_have_all_triangles() {
        let corner = |n: u16| [f32::from(n * 37 % 1000), 0.0, f32::from(n % 3)];
        let mut triangles: Vec<_> = (0..1000).map(|n| [n; 3]).collect();
        let mut piece = Piece::new(0);
        piece.add(&mut triangles, 6, corner);
        let mut end = 6;
        for (Range { start, end: to }, ends) in &piece.blocks {
            assert_eq!(*start, std::mem::replace(&mut end, *to));
            let of = &triangles[(*start as usize - 6) / 3..(*to as usize - 6) / 3];
            assert!(of.len() <= Piece::MOST);
            assert!(of.iter().flatten().all(|&n| (0..3).all(|k| (ends[k][0]..=ends[k][1]).contains(&corner(n)[k]))));
        }
        assert_eq!(end, 3006);
        // Of all 1000 across, a block has 100 to 200 mostly, some more where the curve leaps.
        let across = piece.blocks.iter().map(|(_, ends)| ends[0][1] - ends[0][0]).sum::<f32>();
        assert!(across / (piece.blocks.len() as f32) < 250.0, "{across}");
        triangles.sort();
        assert!(triangles.iter().zip(0..).all(|(triangle, n)| *triangle == [n; 3]));
    }
}
