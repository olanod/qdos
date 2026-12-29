//! Panels: what the shell shows on a panel, in the panel's pixels, x right and y
//! down: an app's S4 document as a [`Layout`], drawn as a [`View`], coloured by [`Role`].
//! Text and icons are drawn from a signed distance field atlas of Atkinson Hyperlegible
//! Regular and the icons' strokes that the build script bakes: no font is read at run
//! time.
//!
//! Text is measured and wrapped in ems; [`quads`] sets a line at a size, the em in
//! pixels, as a quad of the panel and of the [`ATLAS`] for each glyph. A character
//! is a glyph, with no kerning or shaping. The atlas holds Latin-1's printable
//! characters, the font's General Punctuation, every space, a few symbols (−, €,
//! ™, ≈, ≠, ≤, ≥, ∞), and U+FFFD, the font's box, which any other character shows.
//! What apps write reaches it, so no text or document panics.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{iter, mem};

pub use height::DIP;
pub use kept::Kept;
pub use keys::Key;
pub use kinds::{System, opens_main_menu};
pub use layout::{GOES, Holds, Layout, MAX_QUADS, Motion, SWAY, SWING, TURN, max_quads};
pub use press::{Part, Swipe, Target, Way};
pub use role::Role;
pub use typing::{Said, Written};
pub use view::{Level, MARGIN, Moving, Pictured, Pill, Raised, View};

mod commands;
mod hand;
mod height;
mod kept;
mod keys;
mod kinds;
mod layout;
mod lines;
mod over;
mod press;
mod role;
mod typing;
mod view;

mod font {
    use super::{Glyph, Shape, Uv};
    include!(concat!(env!("OUT_DIR"), "/font.rs"));
}

/// The icons, each a square an em a side (`build.rs`).
pub use font::Icon;
/// The middle of the atlas's disc, where the field is all inside, for solid quads: its
/// texels' neighbours are inside too.
pub use font::SOLID;
/// The font's metrics, in ems: how far its ascender reaches above the baseline,
/// the height of a line, and the width of `0`.
pub use font::{ASCENDER, CH, LINE_HEIGHT};
/// The disc: `ROUND`, whose quarters are a surface's corners, and `DISC_CELL`, that with the
/// field around it, `SPREAD` times as wide, which goes from all to nothing between `FALL` of its
/// radius within its edge and as far outside.
use font::{DISC_CELL, FALL, ROUND, SPREAD};
/// The reticle: a ring, and its rim, a wider ring to draw under it, three quarters of its
/// square across.
pub use font::{RIM, RING};

/// A rectangle of the atlas, from its top left to its bottom right, each from (0,
/// 0), the atlas's top left, to (1, 1), its bottom right.
pub type Uv = [[f32; 2]; 2];
/// A rectangle of a panel, from its top left to its bottom right, in pixels.
pub type Rect = [[f32; 2]; 2];
/// Red, green, blue, and straight alpha.
pub type Color = [u8; 4];

/// A signed distance field of one channel, row by row from the top: 128 on a
/// shape's edge, more inside, less outside.
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub texels: &'static [u8],
}

/// The glyphs' atlas, with the icons, a disc and the reticle's ring.
pub static ATLAS: Atlas =
    Atlas { width: font::WIDTH, height: font::HEIGHT, texels: include_bytes!(concat!(env!("OUT_DIR"), "/atlas.r8")) };

/// One quad to draw: a rectangle of the panel in the shape the atlas has in `uv`. One that
/// slants has its bottom `slant[0]` further right than its top, and its right side
/// `slant[1]` further down than its left, in pixels: `rect` is where it would be upright,
/// which doesn't bound it, so it is cut to its clip before it is made.
/// A soft one has its `uv` below zero, the atlas's with the other sign: it is as see-through as
/// the field there says, with no edge. A strong one has it so down the atlas alone: its edge is a
/// texel further out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub rect: Rect,
    pub slant: [f32; 2],
    pub uv: Uv,
    pub color: Color,
    /// The colour further in. Its alpha is no alpha: it is the field's value from which on this colour is.
    pub inner: Color,
}

impl Quad {
    /// One that is upright, of one colour.
    pub fn new(rect: Rect, uv: Uv, color: Color) -> Quad {
        Quad { rect, slant: [0.0; 2], uv, color, inner: color }
    }

    /// This part of the disc, drawn with this `radius`, with `color` from so far `within` its edge on: None if the field
    /// doesn't go on for half a pixel more, in which the one colour fades into the other.
    fn with_inner(self, [red, green, blue, _]: Color, within: f32, radius: f32) -> Option<Quad> {
        let field = |within: f32| 0.5 + 0.5 * within / radius / FALL;
        let from = (255.0 * field(within)).round() as u8;
        (field(within + 0.5) <= 1.0).then_some(Quad { inner: [red, green, blue, from], ..self })
    }

    /// Has what is of the colour `from`, further in or not, be of the colour `to`.
    pub fn recolor(&mut self, [from @ .., _]: Color, [to @ .., _]: Color) {
        for [rgb @ .., _] in [&mut self.color, &mut self.inner] {
            if *rgb == from {
                *rgb = to;
            }
        }
    }
}

/// A line of wrapped text, and how wide it is with what is before it, in ems.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line<'a> {
    pub text: &'a str,
    pub width: f32,
}

/// A character's glyph, in ems: how far it moves the pen, and its shape, if any.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Glyph {
    c: char,
    advance: f32,
    shape: Option<Shape>,
}

/// A glyph's rectangle, from its top left to its bottom right, from the pen on the
/// baseline, and its rectangle of the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    rect: [[f32; 2]; 2],
    uv: Uv,
}

/// The glyph of `c`, or U+FFFD's if the atlas has none.
fn glyph(c: char) -> &'static Glyph {
    let found = font::GLYPHS.binary_search_by_key(&c, |glyph| glyph.c);
    found.ok().and_then(|i| font::GLYPHS.get(i)).unwrap_or(&font::REPLACEMENT)
}

/// What ends a text that was cut.
const CUT: &str = "…";

/// How wide `line` is, in ems.
pub fn measure(line: &str) -> f32 {
    Weight::Regular.measure(line)
}

/// How heavy the glyphs of a text are. All that depends on how wide they are is asked of this.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Weight {
    #[default]
    Regular,
    /// Of heavier strokes, from the same shapes.
    Strong,
}

/// How much further a strong glyph moves the pen, in ems: some more than half of what its strokes are wider.
const STRONG: f32 = 0.025;

impl Weight {
    /// The glyph of `c`, a strong one in the middle of its room.
    fn glyph(self, c: char) -> Glyph {
        let Glyph { advance, shape, .. } = *glyph(c);
        let further = if self == Weight::Strong && advance > 0.0 { STRONG } else { 0.0 };
        let moved = |Shape { rect, uv }| Shape { rect: rect.map(|[x, y]| [x + further / 2.0, y]), uv: self.uv(uv) };
        Glyph { c, advance: advance + further, shape: shape.map(moved) }
    }

    /// `uv` for a shape as heavy.
    pub fn uv(self, uv: Uv) -> Uv {
        if self == Weight::Strong { uv.map(|[u, v]| [u, -v]) } else { uv }
    }

    /// How wide `line` is, in ems.
    pub fn measure(self, line: &str) -> f32 {
        line.chars().map(|c| self.glyph(c).advance).sum()
    }

    /// `text` in lines at most `width` ems wide, the first after `lead` ems of it: broken at each
    /// newline, and between words where the next would not fit. A word wider than a line starts
    /// one, and is broken wherever the line is full, a character at least on each. Lines keep the
    /// spaces between their words, but none at their ends; a no-break space does not break.
    pub fn wrap(self, text: &str, width: f32, lead: f32) -> impl Iterator<Item = Line<'_>> {
        text.split('\n').zip(iter::once(lead).chain(iter::repeat(0.0))).flat_map(move |(paragraph, mut lead)| {
            let part = |start: usize, end: usize| paragraph.get(start..end).unwrap_or_default();
            let mut words = words(paragraph).peekable();
            // An empty paragraph is an empty line.
            let mut empty = words.peek().is_none();
            // What is left of a word that was broken.
            let mut left = None;
            iter::from_fn(move || {
                let lead = mem::take(&mut lead);
                let Some((start, mut end)) = left.take().or_else(|| words.next()) else {
                    return mem::take(&mut empty).then_some(Line { text: "", width: lead });
                };
                let (mut fits, mut wide) = self.fit(part(start, end), width, lead);
                if start + fits < end {
                    // One that a line of its own holds goes there whole, after what leads it.
                    if lead > 0.0 && self.measure(part(start, end)) <= width {
                        (fits, wide) = (0, lead);
                    }
                    left = Some((start + fits, end));
                    return Some(Line { text: part(start, start + fits), width: wide });
                }
                // The spaces before the next word, and the word, while they fit.
                while let Some((next, wider)) = words
                    .peek()
                    .map(|&(_, next)| (next, wide + self.measure(part(end, next))))
                    .filter(|&(_, wider)| wider <= width)
                {
                    (end, wide) = (next, wider);
                    words.next();
                }
                Some(Line { text: part(start, end), width: wide })
            })
        })
    }

    /// How much of `word`, in bytes, is on a line `width` ems wide after `lead` ems of it, its first
    /// character at least, and how wide that is with those.
    fn fit(self, word: &str, width: f32, lead: f32) -> (usize, f32) {
        let mut wide = lead;
        for (at, c) in word.char_indices() {
            let wider = wide + self.glyph(c).advance;
            if at > 0 && wider > width {
                return (at, wide);
            }
            wide = wider;
        }
        (word.len(), wide)
    }

    /// How wide the widest word of `text` is, in ems, the first with the `lead` before it.
    fn widest_word(self, text: &str, mut lead: f32) -> f32 {
        text.split(breaks).map(|word| mem::take(&mut lead) + self.measure(word)).fold(0.0, f32::max)
    }

    /// What is left of `text` on one line at most `width` ems wide with [`CUT`] after it, or None
    /// if all of it fits.
    fn cut(self, text: &str, width: f32) -> Option<&str> {
        let line = text.lines().next().unwrap_or_default();
        if line.len() == text.len() && self.measure(text) <= width {
            return None;
        }
        let mut left = width - self.measure(CUT);
        let over = |&(_, c): &(usize, char)| {
            left -= self.glyph(c).advance;
            left < 0.0
        };
        let end = line.char_indices().find(over).map_or(line.len(), |(end, _)| end);
        Some(line.get(..end).unwrap_or_default().trim_end())
    }

    /// The quads of a line as heavy, as [`quads`] has them.
    pub fn quads(self, line: &str, size: f32, at: [f32; 2], color: Color) -> impl Iterator<Item = Quad> {
        let set = size.is_finite() && size > 0.0 && at.iter().all(|t| t.is_finite());
        let [mut pen, baseline] = [at[0], at[1] + ASCENDER * size];
        line.chars().take_while(move |_| set).filter_map(move |c| {
            let Glyph { advance, shape, .. } = self.glyph(c);
            let x = pen;
            pen += advance * size;
            shape.map(|Shape { rect, uv }| {
                Quad::new(rect.map(|[ex, ey]| [x + ex * size, baseline + ey * size]), uv, color)
            })
        })
    }
}

/// Where breaks may be: any space but the no-break ones.
fn breaks(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{A0}' | '\u{2007}' | '\u{202F}')
}

/// Where each word of `paragraph` starts and ends, in bytes.
fn words(paragraph: &str) -> impl Iterator<Item = (usize, usize)> {
    let mut at = 0;
    paragraph.split_inclusive(breaks).filter_map(move |piece| {
        let start = at;
        at += piece.len();
        let word = piece.trim_end_matches(breaks);
        (!word.is_empty()).then_some((start, start + word.len()))
    })
}

/// The quads of a plate of `color` at `rect`, for [`quads`] of a text to be read on, its corners
/// round by `radius`, at most half its height or width. They cover each other: `color` is opaque.
pub fn plate([[left, top], [right, bottom]]: Rect, radius: f32, color: Color) -> [Quad; 6] {
    let quad = |rect, uv| Quad::new(rect, uv, color);
    let corner = |x: f32, y: f32| quad([[x, y], [x + 2.0 * radius, y + 2.0 * radius]], ROUND);
    let (far, low) = (right - 2.0 * radius, bottom - 2.0 * radius);
    [
        quad([[left, top + radius], [right, bottom - radius]], SOLID),
        quad([[left + radius, top], [right - radius, bottom]], SOLID),
        corner(left, top),
        corner(far, top),
        corner(left, low),
        corner(far, low),
    ]
}

/// The quads of a pill at `rect`, wider than it is high: its round ends, and what is between them. So far `within` its
/// edge its colour is the second; or all over, if it is too small for two.
pub fn pill([[left, top], [right, bottom]]: Rect, within: f32, [edge, color]: [Color; 2]) -> [Quad; 3] {
    let (radius, [[u, v], [to_u, to_v]]) = ((bottom - top) / 2.0, ROUND);
    let quad = |[from, to]: [f32; 2], [u, to_u]: [f32; 2]| {
        let of = |color| Quad::new([[from, top], [to, bottom]], [[u, v], [to_u, to_v]], color);
        of(edge).with_inner(color, within, radius).unwrap_or(of(color))
    };
    let ([from, to], mid_u) = ([left + radius, right - radius], (u + to_u) / 2.0);
    [quad([left, from], [u, mid_u]), quad([from, to], [mid_u; 2]), quad([to, right], [mid_u, to_u])]
}

/// The quads of `line` set at `size`, coloured `color`, its box's top left `at`:
/// the baseline is the ascender below it. None unless the size is finite and more
/// than 0, and `at` finite.
pub fn quads(line: &str, size: f32, at: [f32; 2], color: Color) -> impl Iterator<Item = Quad> {
    Weight::Regular.quads(line, size, at, color)
}

#[cfg(test)]
#[path = "../build/flatten.rs"]
mod flatten;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::testing::near;

    const SIZE: f32 = 24.0;

    /// The rectangle of the atlas that `glyph`'s shape has, in texels: left, top,
    /// right and bottom.
    fn cell(glyph: &Glyph) -> [usize; 4] {
        let [[left, top], [right, bottom]] = glyph.shape.unwrap().uv;
        let [width, height] = [ATLAS.width, ATLAS.height].map(|side| side as f32);
        [left * width, top * height, right * width, bottom * height].map(|t| t.round() as usize)
    }

    fn texel(x: usize, y: usize) -> u8 {
        ATLAS.texels[y * ATLAS.width as usize + x]
    }

    /// The texel of `glyph`'s cell at (x, y) from the pen on the baseline, in ems.
    fn at(glyph: &Glyph, [x, y]: [f32; 2]) -> u8 {
        let ([left, top, right, _], [[from_x, from_y], [to_x, _]]) = (cell(glyph), glyph.shape.unwrap().rect);
        let per_em = (right - left) as f32 / (to_x - from_x);
        texel(left + ((x - from_x) * per_em) as usize, top + ((y - from_y) * per_em) as usize)
    }

    /// The build script flattens a curve to within its tolerance: each point it
    /// gives is on the curve, and each point of the curve that close to a segment.
    #[test]
    fn a_flattened_curve_is_within_tolerance() {
        use flatten::{Flatten, Point, TOLERANCE};
        use ttf_parser::OutlineBuilder;
        let mut outline = Flatten::new(1.0);
        outline.move_to(0.0, 0.0);
        outline.line_to(40.0, 0.0);
        outline.quad_to(40.0, 40.0, 0.0, 40.0);
        outline.close();
        // In texels, y down: the line, the arc's segments, and the one closing it.
        let (first, rest) = outline.segments.split_first().unwrap();
        let (last, arc) = rest.split_last().unwrap();
        assert_eq!((*first, *last), ([[0.0, 0.0], [40.0, 0.0]], [[0.0, -40.0], [0.0, 0.0]]));
        assert!(arc.len() > 4, "{arc:?}");
        let curve: Vec<Point> = (0..=10_000)
            .map(|i| i as f32 / 10_000.0)
            .map(|t| [40.0 * (1.0 - t * t), -40.0 * (2.0 * t - t * t)])
            .collect();
        let distance = |p: Point, [a, b]: [Point; 2]| {
            let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
            let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1])).clamp(0.0, 1.0);
            (ap[0] - t * ab[0]).hypot(ap[1] - t * ab[1])
        };
        for &[_, end] in arc {
            assert!(curve.iter().any(|p| (end[0] - p[0]).hypot(end[1] - p[1]) < 0.01), "{end:?} is off the curve");
        }
        for &p in &curve {
            let nearest = arc.iter().map(|&segment| distance(p, segment)).fold(f32::MAX, f32::min);
            assert!(nearest <= TOLERANCE + 1e-4, "{p:?} is {nearest} from the segments");
        }
    }

    /// Latin-1's printable characters, General Punctuation's that the font has or
    /// that are drawn as another, and U+FFFD, the font's box, are each their own
    /// glyph; its other spaces and invisible formats are blank; any other character
    /// is U+FFFD's.
    #[test]
    fn the_charset_is_in_the_atlas_and_the_rest_is_u_fffd() {
        assert!(font::GLYPHS.is_sorted_by(|a, b| a.c < b.c));
        let punctuation = "–—‘’‚“”„†‡•…‰‹›⁄\u{2010}\u{2011}\u{2012}\u{2015}\u{2024}\u{2027}−€™≈≠≤≥∞\u{FFFD}";
        let printable = ('!'..='~').chain('\u{A1}'..='\u{FF}').filter(|&c| c != '\u{AD}');
        for c in printable.chain(punctuation.chars()) {
            let glyph = glyph(c);
            let [left, top, right, bottom] = cell(glyph);
            assert_eq!(glyph.c, c);
            assert!(left < right && top < bottom && glyph.advance > 0.0, "{c:?}");
            assert!(right <= ATLAS.width as usize && bottom <= ATLAS.height as usize, "{c:?}");
        }
        for c in ['\u{AD}', '\u{200B}', '\u{200F}', '\u{202A}', '\u{202E}', '\u{2060}', '\u{206F}'] {
            assert_eq!(glyph(c), &Glyph { c, advance: 0.0, shape: None });
        }
        for c in ['\0', '\u{7F}', '\u{9F}', 'Ā', '\u{301}', '\u{2032}', '\u{2070}', '←', '✓', '😀', '\u{10FFFF}']
        {
            assert_eq!(glyph(c), &font::REPLACEMENT, "{c:?}");
        }
        assert_eq!(font::REPLACEMENT.c, '\u{FFFD}');
    }

    /// Every space is blank. One where text breaks is as wide as a space, but for
    /// General Punctuation's, which have widths of their own.
    #[test]
    fn every_space_is_blank() {
        let space = glyph(' ').advance;
        for c in (char::MIN..=char::MAX).filter(|c| c.is_whitespace()) {
            let glyph = glyph(c);
            assert_eq!((glyph.c, glyph.shape), (c, None), "{c:?}");
            assert!(glyph.advance > 0.0, "{c:?}");
            if breaks(c) && !matches!(c, '\u{2000}'..='\u{200A}' | '\u{205F}') {
                assert_eq!(glyph.advance, space, "{c:?}");
            }
        }
    }

    /// The metrics are the font's: 1000 units to an em.
    #[test]
    fn the_metrics_are_the_font_s() {
        assert_eq!([ASCENDER, LINE_HEIGHT, CH], [0.95, 1.24, 0.648]);
        assert_eq!(glyph('H').advance, 0.69);
    }

    /// A glyph's field is inside where its shape is and outside around it, upright
    /// and not mirrored: L's stem is on the left, its foot at the bottom. Each
    /// cell's border is all outside, so that no neighbour bleeds into it.
    #[test]
    fn glyphs_are_their_shapes() {
        let l = glyph('L');
        // The stem, the empty space right of it, and the foot under that.
        assert!(at(l, [0.12, -0.33]) > 128);
        assert_eq!(at(l, [0.4, -0.33]), 0);
        assert!(at(l, [0.4, -0.04]) > 128);
        // The hole of an o is outside; its ring inside.
        let o = glyph('o');
        assert_eq!(at(o, [0.276, -0.246]), 0);
        assert!(at(o, [0.07, -0.246]) > 128);
        for glyph in font::GLYPHS.iter().filter(|glyph| glyph.shape.is_some()) {
            let [left, top, right, bottom] = cell(glyph);
            let border = (left..right).flat_map(|x| [texel(x, top), texel(x, bottom - 1)]);
            assert!(border.chain((top..bottom).flat_map(|y| [texel(left, y), texel(right - 1, y)])).all(|t| t == 0));
            assert!((left..right).any(|x| (top..bottom).any(|y| texel(x, y) > 128)), "{:?}", glyph.c);
        }
    }

    /// `SOLID` is between four texels all inside, each with its neighbours inside; `ROUND`
    /// is the disc around it. The ring is open in its middle, and its rim wider on both
    /// sides.
    #[test]
    fn the_solid_texel_is_inside_and_the_round_marks_round() {
        let at = |[u, v]: [f32; 2]| [u * ATLAS.width as f32, v * ATLAS.height as f32].map(|t| t.round() as usize);
        assert_eq!(SOLID[0], SOLID[1]);
        let [x, y] = at(SOLID[0]);
        assert!((x - 2..x + 2).all(|x| (y - 2..y + 2).all(|y| texel(x, y) == 255)));
        assert_eq!([at(ROUND[0]), at(ROUND[1])], [[x - 24, y - 24], [x + 24, y + 24]]);
        assert!(texel(x + 23, y) > 128 && texel(x + 24, y) < 128 && texel(x + 23, y + 23) == 0);
        let inside = |uv: Uv| {
            let ([left, top], [right, bottom]) = (at(uv[0]), at(uv[1]));
            assert_eq!([right - left, bottom - top], [64, 64]);
            let [x, y] = [left + 32, top + 32];
            assert!((left..right).all(|x| texel(x, top) == 0) && texel(x, y) == 0);
            (0..32).filter(|far| texel(x + far, y) > 128 && texel(x, y - 1 - far) > 128).collect::<Vec<_>>()
        };
        assert_eq!([inside(RING), inside(RIM)], [Vec::from_iter(17..=21), Vec::from_iter(15..=23)]);
    }

    /// The quads of a pill are beside each other, each as high as it is, with its second colour from as far within its edge
    /// on as the disc's field goes from there.
    #[test]
    fn a_pill_is_one_layer() {
        let [edge, color] = [[1, 2, 3, 255], [4, 5, 6, 255]];
        let quads = pill([[10.0, 20.0], [90.0, 60.0]], 2.5, [edge, color]);
        assert_eq!(quads.map(|quad| quad.rect.map(|[x, _]| x)), [[10.0, 30.0], [30.0, 70.0], [70.0, 90.0]]);
        assert!(quads.iter().all(|quad| quad.rect.map(|[_, y]| y) == [20.0, 60.0] && quad.color == edge));
        let [[left, top], [right, _]] = ROUND.map(|[u, v]| [u * ATLAS.width as f32, v * ATLAS.height as f32]);
        // The disc is 24 texels in radius there, and so three of them are that far.
        let field = [2, 3].map(|within| texel(((left + right) / 2.0) as usize, top as usize + within));
        assert!((field[0]..=field[1]).contains(&quads[1].inner[3]) && quads[1].inner[..3] == color[..3], "{field:?}");
    }

    /// A corner has two colours if there is half a pixel of the field left after its outline, and else one: so an outline of
    /// 2 needs a radius of 10.
    #[test]
    fn a_small_corner_has_one_colour() {
        let [edge, color] = [[1, 2, 3, 255], [4, 5, 6, 255]];
        let has =
            |radius: f32| pill([[0.0; 2], [90.0, 2.0 * radius]], 2.0, [edge, color]).map(|quad| quad.color == edge);
        assert_eq!([9.9, 10.0].map(has), [[false; 3], [true; 3]]);
    }

    /// An icon is its strokes: a chevron down is inside at its ends and its tip, and
    /// outside between them, over and under it.
    #[test]
    fn an_icon_is_its_strokes() {
        let [[left, top], [right, bottom]] = Icon::ChevronDown.uv();
        let at = |[x, y]: [f32; 2]| {
            let [u, v] = [left + (right - left) * x / 24.0, top + (bottom - top) * y / 24.0];
            texel((u * ATLAS.width as f32) as usize, (v * ATLAS.height as f32) as usize)
        };
        assert!([[6.0, 9.5], [12.0, 15.5], [18.0, 9.5]].into_iter().all(|on| at(on) > 128));
        assert!([[12.0, 9.5], [12.0, 19.0], [2.0, 2.0]].into_iter().all(|off| at(off) < 128));
    }

    /// A line is as wide as its characters' advances.
    #[test]
    fn a_line_is_as_wide_as_its_advances() {
        assert_eq!(measure(""), 0.0);
        assert_eq!(measure("00"), 2.0 * CH);
        assert!((measure("Hello world") - (measure("Hello") + glyph(' ').advance + measure("world"))).abs() < 1e-5);
        assert_eq!(measure("\u{FFFD}"), measure("😀"));
    }

    /// A line too long is cut where a "…" still fits after it, and one of many after the first.
    #[test]
    fn a_line_is_cut_to_its_width() {
        let text = "Bench, with a back";
        let whole = measure(text);
        assert_eq!(Weight::Regular.cut(text, whole), None);
        assert_eq!(Weight::Regular.cut("Bench\nwith a back", whole), Some("Bench"));
        assert_eq!(Weight::Regular.cut(text, 0.0), Some(""));
        for tenths in 1..10 {
            let width = whole * tenths as f32 / 10.0;
            let kept = Weight::Regular.cut(text, width).unwrap();
            assert!(measure(kept) + measure("…") <= width && !kept.ends_with(' '), "{kept:?} in {width}");
            // No more of it fits, but for a space.
            let more = &text[..text.len().min(kept.len() + 2)];
            assert!(measure(more) + measure("…") > width, "{more:?} in {width}");
        }
    }

    /// Text breaks at newlines, and between words where the next would not fit;
    /// each line says how wide it is.
    #[test]
    fn text_wraps_greedily_between_words() {
        let lines = |text, width| Weight::Regular.wrap(text, width, 0.0).map(|line| line.text).collect::<Vec<_>>();
        let two = 2.0 * measure("ab") + measure(" ");
        assert_eq!(lines("ab ab ab", two + 1e-4), ["ab ab", "ab"]);
        assert_eq!(lines("ab ab ab", two - 1e-4), ["ab", "ab", "ab"]);
        assert_eq!(lines("  aa   bb  ", 1e6), ["aa   bb"]);
        assert_eq!(lines("aa\n\nbb cc\n", 1e6), ["aa", "", "bb cc", ""]);
        assert_eq!(lines("", 1e6), [""]);
        assert_eq!(lines("   ", 1e6), [""]);
        // No-break spaces hold, other spaces break.
        assert_eq!(lines("10\u{A0}km a\u{2003}b\tc", measure("10\u{A0}km")), ["10\u{A0}km", "a\u{2003}b", "c"]);
        assert_eq!(lines("10\u{A0}km a", measure("10\u{A0}km") - 1e-4), ["10\u{A0}k", "m a"]);
        for line in Weight::Regular.wrap("the quick brown fox\njumps", 5.0, 0.0) {
            assert!((line.width - measure(line.text)).abs() < 1e-5, "{line:?}");
        }
    }

    /// A word wider than a line starts one and is broken where that is full, and what is left
    /// of it is a word like the others; however narrow the line, each has a character.
    #[test]
    fn a_word_wider_than_a_line_is_broken() {
        let lines = |text, width| Weight::Regular.wrap(text, width, 0.0).map(|line| line.text).collect::<Vec<_>>();
        assert_eq!(lines("a wonderful day", measure("wond")), ["a", "wond", "erful", "day"]);
        assert_eq!(lines("a mmmmmm b", measure("mmmm")), ["a", "mmmm", "mm b"]);
        assert_eq!(lines("mmmm\nmm", measure("mmm")), ["mmm", "m", "mm"]);
        for width in [0.0, -1.0] {
            assert_eq!(lines("né€ x", width), ["n", "é", "€", "x"]);
        }
        let word = "https://example.org/".repeat(50);
        let broken: Vec<_> = Weight::Regular.wrap(&word, 7.0, 0.0).collect();
        assert_eq!(broken.iter().map(|line| line.text).collect::<String>(), word);
        assert!(broken.iter().all(|line| line.width <= 7.0 && near(line.width, measure(line.text))));
        assert_eq!(Weight::Regular.widest_word("a wonderful\u{2003}day", 0.0), measure("wonderful"));
    }

    /// A line's quads follow the pen from its box's top left, each its glyph's
    /// shape at the size; a space is none. There are none unless the size and the
    /// top left are numbers, and the size more than 0.
    #[test]
    fn a_line_is_a_quad_a_glyph() {
        let color = [1, 2, 3, 4];
        let quads: Vec<Quad> = quads("Hi y", SIZE, [10.0, 20.0], color).collect();
        assert_eq!(quads.len(), 3);
        let baseline = 20.0 + ASCENDER * SIZE;
        let (mut pen, space) = (10.0, glyph(' ').advance * SIZE);
        for (quad, c) in quads.iter().zip(['H', 'i', 'y']) {
            let Shape { rect, uv } = glyph(c).shape.unwrap();
            let rect = rect.map(|[x, y]| [pen + x * SIZE, baseline + y * SIZE]);
            assert_eq!(quad, &Quad::new(rect, uv, color));
            pen += glyph(c).advance * SIZE + if c == 'i' { space } else { 0.0 };
        }
        // H's cap is at the cap height above the baseline, y's tail below it; the
        // cells are larger than the shapes by the field's reach, 7 texels of 48.
        assert!((quads[0].rect[0][1] - (baseline - (0.668 + 7.0 / 48.0) * SIZE)).abs() <= 0.5, "{:?}", quads[0]);
        assert!(quads[2].rect[1][1] > baseline + 0.2 * SIZE);
        for (size, at) in [(0.0, [0.0; 2]), (-1.0, [0.0; 2]), (f32::NAN, [0.0; 2]), (f32::INFINITY, [0.0; 2])]
            .into_iter()
            .chain([(SIZE, [f32::NAN, 0.0]), (SIZE, [0.0, f32::NEG_INFINITY])])
        {
            assert_eq!(super::quads("Hi", size, at, color).count(), 0, "{size} {at:?}");
        }
    }

    /// No text panics, at any size or width.
    #[test]
    fn no_text_panics() {
        let tricky = [
            "",
            "\n\n\n",
            "\0\t\r\u{7}\u{7F}\u{85}\u{9F}\u{FEFF}",
            "e\u{301}\u{302}\u{303}",
            "👩\u{200D}👩\u{200D}👧 🏳️\u{200D}🌈",
            "שלום عربي",
            "\u{2028}\u{2029}\u{200B}\u{AD}",
            "\u{10FFFF}\u{E000}",
        ];
        let sizes = [0.0, -1.0, f32::NAN, f32::INFINITY, f32::MAX, SIZE];
        for text in tricky {
            for width in [0.0, -1.0, f32::NAN, f32::INFINITY, 4.0] {
                for line in Weight::Regular.wrap(text, width, 0.0) {
                    assert!(text.contains(line.text));
                    for size in sizes {
                        quads(line.text, size, [width, size], [255; 4]).for_each(drop);
                    }
                }
            }
        }
        let long = "word ".repeat(20_000) + &"x".repeat(20_000);
        assert!(Weight::Regular.wrap(&long, 10.0, 0.0).all(|line| line.width <= 10.0));
        quads(&long, SIZE, [0.0; 2], [255; 4]).for_each(drop);
    }
}
