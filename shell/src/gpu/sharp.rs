//! Where the world has a plane of its own, which is coarser than the panels', the things with pictures are drawn on
//! theirs, as sharp as they are, or else the one whose screen shows a view. What is before one in the world is cut out
//! of it there, so that the world shows: of the others, only the triangles that may be, as they are drawn once more for
//! that.

use std::ops::Range;

use ash::vk;
use models::{Corner, Group};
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

    /// Adds the triangles of this group, whose indices are those from `first` on.
    pub fn add(&mut self, Group { corners, triangles }: &Group, first: u32) {
        for (block, first) in triangles.chunks(Piece::MOST).zip((first..).step_by(3 * Piece::MOST)) {
            let ends = ends_of(corners, block);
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

/// Puts the triangles of a group in such an order that those of a block are close together: along a curve through all of
/// the box about them that seldom leaps. This is slow, so it is for a file that came, and not for each world.
pub fn in_order(Group { corners, triangles }: &mut Group) {
    let all = ends_of(corners, triangles);
    triangles.sort_by_cached_key(|triangle| {
        let at = triangle.map(|corner| corners[usize::from(corner)].at);
        // Of three numbers of ten bits, how far along each side it is, those of the same weight side by side.
        let along = [0, 1, 2].map(|n| {
            let ([low, high], sum) = (all[n], at[0][n] + at[1][n] + at[2][n]);
            let along = (1023.0 * (sum / 3.0 - low) / (high - low)) as u32;
            let apart = [(16, 0x030000ff), (8, 0x0300f00f), (4, 0x030c30c3), (2, 0x09249249)];
            apart.into_iter().fold(along, |along, (by, mask)| (along | along << by) & mask)
        });
        along[0] | along[1] << 1 | along[2] << 2
    });
}

/// The ends of these triangles between these corners.
fn ends_of(corners: &[Corner], triangles: &[[u16; 3]]) -> Ends {
    triangles.iter().flatten().map(|&corner| corners[usize::from(corner)].at).fold(NONE, with)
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

    /// How much of what the eye sees that is, of 1.
    pub fn share(&self) -> f32 {
        self.ends.iter().map(|[from, to]| (to - from) / 2.0).product()
    }

    /// The pixels that these are on together, of the eye's part of a screen, which begins there and has this width and
    /// height; none without any.
    pub fn on(all: &[Covers], [left, width, height]: [u32; 3]) -> Option<vk::Rect2D> {
        let with = |[a, b]: [[f32; 2]; 2]| [a[0].min(b[0]), a[1].max(b[1])];
        let ends = all.iter().map(|covers| covers.ends);
        let [across, [bottom, top]] = ends.reduce(|a, b| [with([a[0], b[0]]), with([a[1], b[1]])])?;
        let along = |[from, to]: [f32; 2], size: u32| {
            let on = |at: f32| (at + 1.0) / 2.0 * size as f32;
            // One pixel at the least.
            let from = (on(from) as u32).min(size - 1);
            (from, (on(to).ceil() as u32).clamp(from + 1, size) - from)
        };
        let ((x, width), (y, height)) = (along(across, width), along([-top, -bottom], height));
        let offset = vk::Offset2D { x: (left + x) as i32, y: y as i32 };
        Some(vk::Rect2D { offset, extent: vk::Extent2D { width, height } })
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

    fn group(at: &[[f32; 3]], triangles: Vec<[u16; 3]>) -> Group {
        let corners = at.iter().map(|&at| Corner { at, normal: [0.0, 1.0, 0.0], color: [0; 3], open: 255 });
        Group { corners: corners.collect(), triangles }
    }

    /// A triangle as large as its box, which is so far to each side.
    fn piece(half: f32) -> Piece {
        let mut piece = Piece::new(0);
        piece.add(&group(&[[-half; 3], [half; 3], [half, -half, half]], vec![[0, 1, 2]]), 0);
        piece
    }

    /// What is before a thing, beside its middle or through it may hide it; what is behind it, to its side, above it or
    /// behind the eye does not.
    #[test]
    fn what_may_be_before_it() {
        let of = |half, place| Covers::of(&CLIP, &[piece(half)], &[at(place)]);
        let on = |all: &[Covers], eye| Covers::on(all, eye).unwrap();
        let covers = of(0.5, [1.0, 0.0, -4.0]).unwrap();
        let share = covers.share();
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
        let vk::Rect2D { offset, extent } = on(&[covers], [1000, 1000, 500]);
        assert_eq!([offset.x, offset.y], [1555, 214]);
        assert_eq!([extent.width, extent.height], [160, 72]);
        assert!((share - 160.0 * 72.0 / 500_000.0).abs() < 1e-3);
        // One further up is nearer the top.
        assert_eq!(on(&[of(0.5, [1.0, 1.0, -4.0]).unwrap()], [0, 1000, 500]).offset.y, 142);
        // To the edge of what is seen, and past it.
        let part = || of(0.5, [4.0, 0.0, -4.0]).unwrap();
        let on_part = on(&[part()], [0, 1000, 500]);
        assert_eq!(on_part.offset.x as u32 + on_part.extent.width, 1000);
        // Two together from the first's left to the second's right.
        let both = on(&[of(0.5, [1.0, 0.0, -4.0]).unwrap(), part()], [0, 1000, 500]);
        assert_eq!([both.offset.x, both.offset.y], [555, on_part.offset.y.min(214)]);
        assert_eq!(both.offset.x as u32 + both.extent.width, 1000);
        assert!(Covers::on(&[], [0, 1000, 500]).is_none());
        assert!(of(0.5, [9.0, 0.0, -4.0]).is_none() && of(0.5, [0.0, 0.0, 4.0]).is_none());
    }

    /// Each triangle is in one block, with all its corners, and those of one are mostly close together once they are in
    /// order.
    #[test]
    fn blocks_have_all_triangles() {
        let corners: Vec<_> = (0..1000).map(|n| [(n * 37 % 1000) as f32, 0.0, (n % 3) as f32]).collect();
        let mut group = group(&corners, (0..1000).map(|n| [n; 3]).collect());
        in_order(&mut group);
        let mut piece = Piece::new(0);
        piece.add(&group, 6);
        let mut end = 6;
        for (Range { start, end: to }, ends) in &piece.blocks {
            assert_eq!(*start, std::mem::replace(&mut end, *to));
            let of = &group.triangles[(*start as usize - 6) / 3..(*to as usize - 6) / 3];
            assert!(of.len() <= Piece::MOST);
            let mut at = of.iter().flatten().map(|&n| corners[usize::from(n)]);
            assert!(at.all(|at| (0..3).all(|k| (ends[k][0]..=ends[k][1]).contains(&at[k]))));
        }
        assert_eq!(end, 3006);
        // Of all 1000 across, a block has 100 to 200 mostly, some more where the curve leaps.
        let across = piece.blocks.iter().map(|(_, ends)| ends[0][1] - ends[0][0]).sum::<f32>();
        assert!(across / (piece.blocks.len() as f32) < 250.0, "{across}");
        group.triangles.sort();
        assert!(group.triangles.iter().zip(0..).all(|(triangle, n)| *triangle == [n; 3]));
    }
}
