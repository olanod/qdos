//! Bakes the font and the icons into `OUT_DIR/atlas.r8`, a signed distance field of
//! one channel, and `OUT_DIR/font.rs`, the glyphs, the metrics and the icons' names,
//! which `lib.rs` includes.
//!
//! Each glyph's outline is flattened into straight segments (`build/flatten.rs`).
//! Each texel of its cell holds the exact distance from its centre to the nearest
//! segment, inside where the outline winds around the centre (nonzero). An icon is
//! its strokes, inside where near enough to one, and a glyph too. The cells, a disc whose middle is
//! all inside and the reticle's ring are packed on shelves.

#[path = "build/flatten.rs"]
mod flatten;

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

use flatten::{Flatten, Point};
use sha2::{Digest, Sha256};
use ttf_parser::{Face, GlyphId};

/// Atkinson Hyperlegible Regular, from google/fonts (Cargo.toml), and its SHA-256.
const FONT: &str = "fonts/AtkinsonHyperlegible-Regular.ttf";
const FONT_SHA256: &str = "7fb917c89019896d0b52ee84b7cbb3304c18cb90b19a62f5e32712bd23e97669";
/// Texels to an em, and how far the field reaches either side of an edge, in
/// texels: 0 that far outside, 255 that far inside.
const EM: f32 = 48.0;
const SPREAD: f32 = 6.0;
/// The texels around a shape: the spread and one more, so that a cell's border is
/// all outside, and sampling it never takes in its neighbour.
const PAD: f32 = SPREAD + 1.0;
/// The symbols beyond Latin-1 and General Punctuation that apps' views use and
/// the font has: minus, the euro, trade mark, the comparisons and infinity. It
/// has no arrows and no check mark.
const SYMBOLS: &str = "−€™≈≠≤≥∞";
/// The atlas's width, in texels.
const WIDTH: usize = 1024;
/// The disc's radius, in its cell of `DISC_CELL` texels a side.
const DISC: f32 = 24.0;
const DISC_CELL: usize = 64;
/// The reticle's ring and its rim, each a stroke along the same circle in a cell like the
/// disc's: how wide each stroke is. The rim's reaches as far out as the disc does.
const RING: f32 = 4.5;
const RIM: f32 = 9.0;
/// The character of the first icon, the others' after it, in the order they are in: of a
/// range that Unicode leaves to whoever uses it, and the font has nothing in.
const SIGNS: char = '\u{E000}';
/// The icons: the name of each, and its strokes in a square `GRID` a side, y down, each
/// `STROKE` wide, about a stem of the font, with round ends and corners. One more is a line
/// here, by name. All are drawn here, and are the crate's own.
const ICONS: &[(&str, &[Stroke])] = &[
    ("Back", &[Line(&[[20.0, 12.0], [4.0, 12.0]]), Line(&[[11.0, 5.0], [4.0, 12.0], [11.0, 19.0]])]),
    (
        "Bell",
        &[
            Line(&[[6.5, 9.5], [6.5, 14.0], [4.5, 17.0], [19.5, 17.0], [17.5, 14.0], [17.5, 9.5]]),
            Arc([12.0, 9.5], 5.5, 180, 360),
            Line(&[[10.5, 20.5], [13.5, 20.5]]),
        ],
    ),
    (
        "Calendar",
        &[
            Line(&[[4.0, 5.5], [20.0, 5.5], [20.0, 20.5], [4.0, 20.5], [4.0, 5.5]]),
            Line(&[[4.0, 10.5], [20.0, 10.5]]),
            Line(&[[8.0, 3.0], [8.0, 6.0]]),
            Line(&[[16.0, 3.0], [16.0, 6.0]]),
        ],
    ),
    (
        "Chart",
        &[
            Line(&[[4.0, 3.5], [4.0, 20.0], [20.5, 20.0]]),
            Line(&[[9.0, 16.0], [9.0, 12.0]]),
            Line(&[[13.5, 16.0], [13.5, 6.5]]),
            Line(&[[18.0, 16.0], [18.0, 9.5]]),
        ],
    ),
    (
        "Chat",
        &[Line(&[
            [5.5, 4.5],
            [18.5, 4.5],
            [20.5, 6.5],
            [20.5, 14.5],
            [18.5, 16.5],
            [11.5, 16.5],
            [7.0, 20.5],
            [7.0, 16.5],
            [5.5, 16.5],
            [3.5, 14.5],
            [3.5, 6.5],
            [5.5, 4.5],
        ])],
    ),
    ("Check", &[Line(&[[5.0, 12.5], [9.75, 17.25], [19.0, 7.0]])]),
    ("ChevronDown", &[Line(&[[6.0, 9.5], [12.0, 15.5], [18.0, 9.5]])]),
    ("ChevronLeft", &[Line(&[[14.5, 6.0], [8.5, 12.0], [14.5, 18.0]])]),
    ("ChevronRight", &[Line(&[[9.5, 6.0], [15.5, 12.0], [9.5, 18.0]])]),
    ("ChevronUp", &[Line(&[[6.0, 14.5], [12.0, 8.5], [18.0, 14.5]])]),
    ("CircleCheck", &[CIRCLE, Line(&[[8.0, 12.5], [11.0, 15.25], [16.0, 9.25]])]),
    ("CircleCross", &[CIRCLE, Line(&[[9.0, 9.0], [15.0, 15.0]]), Line(&[[15.0, 9.0], [9.0, 15.0]])]),
    ("CircleInfo", &[CIRCLE, Line(&[[12.0, 11.5], [12.0, 16.5]]), Line(&[[12.0, 7.75], [12.0, 8.0]])]),
    ("CircleOpen", &[Arc([12.0, 12.0], 9.0, -90, 180)]),
    ("Clock", &[CIRCLE, Line(&[[12.0, 7.0], [12.0, 12.0], [15.5, 14.0]])]),
    (
        "Code",
        &[
            Line(&[[7.5, 6.5], [2.5, 12.0], [7.5, 17.5]]),
            Line(&[[16.5, 6.5], [21.5, 12.0], [16.5, 17.5]]),
            Line(&[[13.5, 4.5], [10.5, 19.5]]),
        ],
    ),
    (
        "Copy",
        &[
            Line(&[[9.0, 9.0], [20.5, 9.0], [20.5, 20.5], [9.0, 20.5], [9.0, 9.0]]),
            Line(&[[5.0, 15.0], [3.5, 15.0], [3.5, 3.5], [15.0, 3.5], [15.0, 5.0]]),
        ],
    ),
    ("Cross", &[Line(&[[7.0, 7.0], [17.0, 17.0]]), Line(&[[17.0, 7.0], [7.0, 17.0]])]),
    (
        "Delete",
        &[
            Line(&[[4.0, 6.5], [20.0, 6.5]]),
            Line(&[[9.0, 6.5], [9.0, 3.0], [15.0, 3.0], [15.0, 6.5]]),
            Line(&[[6.0, 6.5], [7.0, 20.5], [17.0, 20.5], [18.0, 6.5]]),
            Line(&[[10.25, 10.5], [10.25, 16.5]]),
            Line(&[[13.75, 10.5], [13.75, 16.5]]),
        ],
    ),
    ("Download", &[Line(&[[12.0, 3.5], [12.0, 15.0]]), Line(&[[7.0, 10.0], [12.0, 15.0], [17.0, 10.0]]), TRAY]),
    (
        "Edit",
        &[
            Line(&[[4.0, 20.0], [5.0, 15.5], [16.0, 4.5], [19.5, 8.0], [8.5, 19.0], [4.0, 20.0]]),
            Line(&[[13.0, 7.5], [16.5, 11.0]]),
        ],
    ),
    (
        "File",
        &[
            Line(&[[13.5, 3.0], [5.5, 3.0], [5.5, 21.0], [18.5, 21.0], [18.5, 8.0], [13.5, 3.0]]),
            Line(&[[13.5, 3.0], [13.5, 8.0], [18.5, 8.0]]),
        ],
    ),
    ("Folder", &[Line(&[[3.0, 5.0], [9.5, 5.0], [12.0, 8.0], [21.0, 8.0], [21.0, 19.5], [3.0, 19.5], [3.0, 5.0]])]),
    ("Forward", &[Line(&[[4.0, 12.0], [20.0, 12.0]]), Line(&[[13.0, 5.0], [20.0, 12.0], [13.0, 19.0]])]),
    (
        "Help",
        &[
            CIRCLE,
            Arc([12.0, 9.5], 2.5, 180, 410),
            Line(&[[13.6, 11.4], [12.0, 13.25]]),
            Line(&[[12.0, 16.5], [12.0, 16.75]]),
        ],
    ),
    (
        "Home",
        &[
            Line(&[[3.0, 12.0], [12.0, 4.0], [21.0, 12.0]]),
            Line(&[[6.0, 9.5], [6.0, 20.0], [18.0, 20.0], [18.0, 9.5]]),
            Line(&[[12.0, 20.0], [12.0, 15.0]]),
        ],
    ),
    (
        "Link",
        &[
            Line(&[[10.0, 7.5], [7.5, 7.5]]),
            Arc([7.5, 12.0], 4.5, 90, 270),
            Line(&[[7.5, 16.5], [10.0, 16.5]]),
            Line(&[[14.0, 7.5], [16.5, 7.5]]),
            Arc([16.5, 12.0], 4.5, -90, 90),
            Line(&[[16.5, 16.5], [14.0, 16.5]]),
            Line(&[[8.5, 12.0], [15.5, 12.0]]),
        ],
    ),
    (
        "Lock",
        &[
            Line(&[[5.0, 11.0], [19.0, 11.0], [19.0, 20.5], [5.0, 20.5], [5.0, 11.0]]),
            Line(&[[8.0, 11.0], [8.0, 7.5]]),
            Arc([12.0, 7.5], 4.0, 180, 360),
            Line(&[[16.0, 7.5], [16.0, 11.0]]),
            Line(&[[12.0, 15.0], [12.0, 16.5]]),
        ],
    ),
    (
        "Mail",
        &[
            Line(&[[3.0, 5.5], [21.0, 5.5], [21.0, 18.5], [3.0, 18.5], [3.0, 5.5]]),
            Line(&[[3.5, 6.5], [12.0, 13.0], [20.5, 6.5]]),
        ],
    ),
    (
        "Map",
        &[
            Line(&[
                [3.0, 6.0],
                [9.0, 3.5],
                [15.0, 6.0],
                [21.0, 3.5],
                [21.0, 18.0],
                [15.0, 20.5],
                [9.0, 18.0],
                [3.0, 20.5],
                [3.0, 6.0],
            ]),
            Line(&[[9.0, 3.5], [9.0, 18.0]]),
            Line(&[[15.0, 6.0], [15.0, 20.5]]),
        ],
    ),
    (
        "Menu",
        &[Line(&[[4.0, 6.0], [20.0, 6.0]]), Line(&[[4.0, 12.0], [20.0, 12.0]]), Line(&[[4.0, 18.0], [20.0, 18.0]])],
    ),
    (
        "Microphone",
        &[
            Arc([12.0, 6.0], 3.0, 180, 360),
            Line(&[[15.0, 6.0], [15.0, 11.0]]),
            Arc([12.0, 11.0], 3.0, 0, 180),
            Line(&[[9.0, 11.0], [9.0, 6.0]]),
            Arc([12.0, 11.0], 6.5, 0, 180),
            Line(&[[12.0, 17.5], [12.0, 21.0]]),
            Line(&[[8.5, 21.0], [15.5, 21.0]]),
        ],
    ),
    ("Minus", &[Line(&[[5.5, 12.0], [18.5, 12.0]])]),
    ("More", &[dot([5.0, 12.0]), dot([12.0, 12.0]), dot([19.0, 12.0])]),
    ("Pause", &[Line(&[[8.0, 5.0], [8.0, 19.0]]), Line(&[[16.0, 5.0], [16.0, 19.0]])]),
    (
        "People",
        &[
            Arc([9.0, 7.5], 3.5, 0, 360),
            Arc([9.0, 20.5], 6.0, 180, 360),
            Arc([15.0, 7.5], 3.5, -75, 75),
            Arc([15.5, 20.5], 6.0, -70, 0),
        ],
    ),
    ("Person", &[Arc([12.0, 7.25], 3.75, 0, 360), Arc([12.0, 21.0], 7.0, 180, 360)]),
    (
        "Picture",
        &[
            Line(&[[3.0, 4.5], [21.0, 4.5], [21.0, 19.5], [3.0, 19.5], [3.0, 4.5]]),
            Line(&[[3.5, 17.0], [9.0, 11.5], [13.0, 15.5], [16.0, 12.5], [20.5, 17.0]]),
            dot([15.5, 8.75]),
        ],
    ),
    ("Play", &[Line(&[[7.0, 4.5], [19.0, 12.0], [7.0, 19.5], [7.0, 4.5]])]),
    ("Plus", &[Line(&[[5.5, 12.0], [18.5, 12.0]]), Line(&[[12.0, 5.5], [12.0, 18.5]])]),
    ("Refresh", &[Arc([12.0, 12.0], 8.5, 20, 335), Line(&[[19.7, 3.5], [19.7, 8.4], [14.8, 8.4]])]),
    ("Search", &[Arc([10.5, 10.5], 6.5, 0, 360), Line(&[[15.25, 15.25], [20.5, 20.5]])]),
    (
        "Send",
        &[
            Line(&[[20.5, 3.5], [3.5, 10.0], [10.5, 13.5], [14.0, 20.5], [20.5, 3.5]]),
            Line(&[[10.5, 13.5], [20.5, 3.5]]),
        ],
    ),
    (
        "Settings",
        &[
            Line(&[[3.5, 7.0], [12.0, 7.0]]),
            Arc([15.0, 7.0], 3.0, 0, 360),
            Line(&[[18.0, 7.0], [20.5, 7.0]]),
            Line(&[[3.5, 17.0], [6.0, 17.0]]),
            Arc([9.0, 17.0], 3.0, 0, 360),
            Line(&[[12.0, 17.0], [20.5, 17.0]]),
        ],
    ),
    (
        "Share",
        &[
            Arc([18.0, 5.5], 2.5, 0, 360),
            Arc([6.0, 12.0], 2.5, 0, 360),
            Arc([18.0, 18.5], 2.5, 0, 360),
            Line(&[[8.2, 10.8], [15.8, 6.7]]),
            Line(&[[8.2, 13.2], [15.8, 17.3]]),
        ],
    ),
    ("Star", &[Line(&STAR)]),
    // Smaller ones in it, near enough to each other to leave nothing between them.
    ("StarFull", &[Line(&STAR), Line(&smaller(STAR, 0.72)), Line(&smaller(STAR, 0.44)), Line(&smaller(STAR, 0.16))]),
    ("Stop", &[Line(&[[6.0, 6.0], [18.0, 6.0], [18.0, 18.0], [6.0, 18.0], [6.0, 6.0]])]),
    (
        "TriangleAlert",
        &[
            Line(&[[12.0, 3.5], [21.5, 20.0], [2.5, 20.0], [12.0, 3.5]]),
            Line(&[[12.0, 9.75], [12.0, 14.0]]),
            Line(&[[12.0, 16.75], [12.0, 17.0]]),
        ],
    ),
    (
        "Undo",
        &[
            Line(&[[8.0, 4.0], [3.5, 8.5], [8.0, 13.0]]),
            Line(&[[3.5, 8.5], [14.5, 8.5]]),
            Arc([14.5, 14.0], 5.5, -90, 90),
            Line(&[[14.5, 19.5], [8.0, 19.5]]),
        ],
    ),
    ("Upload", &[Line(&[[12.0, 15.0], [12.0, 3.5]]), Line(&[[7.0, 8.5], [12.0, 3.5], [17.0, 8.5]]), TRAY]),
];
/// A stroke of an icon: a line through points, or an arc around a middle, of a radius, from an
/// angle to another, in degrees from the right on clockwise.
enum Stroke {
    Line(&'static [Point]),
    Arc(Point, f32, i16, i16),
}
use Stroke::{Arc, Line};

const CIRCLE: Stroke = Arc([12.0, 12.0], 9.0, 0, 360);
const TRAY: Stroke = Line(&[[4.0, 15.5], [4.0, 20.0], [20.0, 20.0], [20.0, 15.5]]);
/// A dot wider than a stroke, `at` its middle.
const fn dot(at: Point) -> Stroke {
    Arc(at, 0.5, 0, 360)
}

impl Stroke {
    /// Its points, those of an arc 10° apart at most.
    fn points(&self) -> Vec<Point> {
        match *self {
            Line(points) => points.to_vec(),
            Arc([x, y], radius, from, to) => {
                let angles = (from..to).step_by(10).chain([to]).map(|angle| f32::from(angle).to_radians());
                angles.map(|angle| [x + radius * angle.cos(), y + radius * angle.sin()]).collect()
            }
        }
    }
}
/// A star, from its top round to it again, and one `by` as large around the same middle.
const STAR: [Point; 11] = [
    [12.0, 4.0],
    [14.35, 9.56],
    [20.37, 10.08],
    [15.8, 14.04],
    [17.17, 19.92],
    [12.0, 16.8],
    [6.83, 19.92],
    [8.2, 14.04],
    [3.63, 10.08],
    [9.65, 9.56],
    [12.0, 4.0],
];
const fn smaller(mut star: [Point; 11], by: f32) -> [Point; 11] {
    let mut i = 0;
    while i < star.len() {
        let [x, y] = star[i];
        star[i] = [12.0 + (x - 12.0) * by, 12.8 + (y - 12.8) * by];
        i += 1;
    }
    star
}
const GRID: f32 = 24.0;
const STROKE: f32 = 2.0;

/// A shape's distance field, and where its top left is from the pen on the
/// baseline, in texels, y down.
struct Cell {
    width: usize,
    height: usize,
    texels: Vec<u8>,
    at: Point,
}

fn main() {
    println!("cargo::rerun-if-changed={FONT}");
    let data = fs::read(FONT).expect("the font");
    let sha256: String = Sha256::digest(&data).iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(sha256, FONT_SHA256, "{FONT} is not the font pinned");
    let face = Face::parse(&data, 0).expect("a font");
    let units = f32::from(face.units_per_em());
    let advance = |id| face.glyph_hor_advance(id).map_or(0.0, f32::from) / units;
    let width = |c| face.glyph_index(c).map_or(0.0, advance);

    // What the atlas holds: Latin-1's printable characters, General Punctuation, every
    // space, the symbols of `SYMBOLS`, and U+FFFD. Each shows the glyph of its own or
    // of another, if the font has one, or is blank, as wide as its advance, in ems.
    let whitespace = (char::MIN..=char::MAX).filter(|c| c.is_whitespace());
    let charset: BTreeSet<char> = (' '..='~')
        .chain('\u{A0}'..='\u{FF}')
        .chain('\u{2000}'..='\u{206F}')
        .chain(whitespace)
        .chain(SYMBOLS.chars())
        .chain(['\u{FFFD}'])
        .collect();
    let shown = |c: char| -> Option<(f32, Option<GlyphId>)> {
        let blank = |advance: f32| Some((advance, None));
        let glyph = |c| face.glyph_index(c).map(|id| (advance(id), Some(id)));
        match c {
            '\u{2000}' | '\u{2002}' => blank(0.5),
            '\u{2001}' | '\u{2003}' => blank(1.0),
            '\u{2004}' => blank(1.0 / 3.0),
            '\u{2005}' => blank(0.25),
            '\u{2006}' => blank(1.0 / 6.0),
            '\u{2007}' => blank(width('0')),
            '\u{2008}' => blank(width('.')),
            '\u{2009}' | '\u{202F}' => blank(0.2),
            '\u{200A}' => blank(0.1),
            '\u{205F}' => blank(2.0 / 9.0),
            // The soft hyphen and the invisible formats.
            '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' => blank(0.0),
            // Any other space, where text breaks.
            c if c.is_whitespace() => blank(width(' ')),
            '\u{2010}' | '\u{2011}' => glyph('-'),
            '\u{2012}' => glyph('–'),
            '\u{2015}' => glyph('—'),
            '\u{2024}' => glyph('.'),
            '\u{2027}' => glyph('·'),
            // The font's .notdef, a box.
            '\u{FFFD}' => Some((advance(GlyphId(0)), Some(GlyphId(0)))),
            c => glyph(c),
        }
    };

    // The round marks first, then the icons, then each glyph once, as its characters point
    // at it.
    let circle = |stroke: f32| round(|far| stroke / 2.0 - (far - (DISC - RIM / 2.0)).abs());
    let mut cells = vec![round(|far| DISC - far), circle(RING), circle(RIM)];
    // An icon's middle is a line's.
    let middle = f32::from(face.ascender() + face.descender()) / (2.0 * units);
    let signs: Vec<_> = (SIGNS..).zip(cells.len()..).zip(ICONS).collect();
    cells.extend(ICONS.iter().map(|(_, strokes)| icon(strokes, middle)));
    let (mut of_glyph, mut glyphs) = (BTreeMap::new(), Vec::new());
    for c in charset {
        let Some((advance, id)) = shown(c) else { continue };
        let cell = id.and_then(|id| {
            *of_glyph.entry(id).or_insert_with(|| {
                let mut outline = Flatten::new(EM / units);
                face.outline_glyph(id, &mut outline)?;
                cells.push(field(&outline.segments));
                Some(cells.len() - 1)
            })
        });
        glyphs.push((c, advance, cell));
    }
    glyphs.extend(signs.iter().map(|&((sign, cell), _)| (sign, 1.0, Some(cell))));
    glyphs.sort_by_key(|&(c, ..)| c);

    let (places, height) = pack(&cells);
    let mut atlas = vec![0; WIDTH * height];
    for (cell, [x, y]) in cells.iter().zip(&places) {
        for (row, texels) in cell.texels.chunks(cell.width).enumerate() {
            let start = (y + row) * WIDTH + x;
            atlas[start..start + cell.width].copy_from_slice(texels);
        }
    }

    let [disc, ring, rim, ..] = &places[..] else { panic!("the round marks") };
    // A rectangle of the atlas, from (0, 0) to (1, 1).
    let uv = |[x, y]: [usize; 2], [w, h]: [usize; 2]| {
        let (width, height) = (WIDTH as f32, height as f32);
        [[x as f32 / width, y as f32 / height], [(x + w) as f32 / width, (y + h) as f32 / height]]
    };
    // A glyph, its shape's rectangle in ems from the pen on the baseline.
    let glyph = |(c, advance, cell): &(char, f32, Option<usize>)| {
        let shape = cell.map_or("None".into(), |cell| {
            let ([x, y], Cell { width, height, at, .. }) = (places[cell], &cells[cell]);
            let rect = [*at, [at[0] + *width as f32, at[1] + *height as f32]].map(|corner| corner.map(|t| t / EM));
            format!("Some(Shape {{ rect: {rect:?}, uv: {:?} }})", uv([x, y], [*width, *height]))
        });
        format!("Glyph {{ c: {c:?}, advance: {advance:?}, shape: {shape} }}")
    };
    // An icon's square, an em a side, without the cell's padding.
    let uvs: String = (signs.iter())
        .map(|&((_, cell), (name, _))| (name, uv(places[cell].map(|at| at + PAD as usize), [EM as usize; 2])))
        .map(|(name, uv)| format!("            Icon::{name} => {uv:?},\n"))
        .collect();
    let signs: String =
        signs.iter().map(|((sign, _), (name, _))| format!("            Icon::{name} => {sign:?},\n")).collect();
    let replacement = glyphs.iter().find(|(c, ..)| *c == '\u{FFFD}').expect("U+FFFD");
    let table: String = glyphs.iter().map(|entry| format!("    {},\n", glyph(entry))).collect();
    let font = format!(
        "// Baked by build.rs.\n\
         pub const WIDTH: u32 = {WIDTH};\n\
         pub const HEIGHT: u32 = {height};\n\
         pub const ASCENDER: f32 = {ascender:?};\n\
         pub const LINE_HEIGHT: f32 = {line_height:?};\n\
         pub const CH: f32 = {ch:?};\n\
         pub const RING: Uv = {ring:?};\n\
         pub const RIM: Uv = {rim:?};\n\
         pub const DISC_CELL: Uv = {disc_cell:?};\n\
         pub const ROUND: Uv = {round:?};\n\
         pub const SPREAD: f32 = {spread:?};\n\
         pub const FALL: f32 = {fall:?};\n\
         pub const SOLID: Uv = {solid:?};\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n\
         pub enum Icon {{ {names} }}\n\
         impl Icon {{\n    pub fn uv(self) -> Uv {{\n        match self {{\n{uvs}        }}\n    }}\n\
             /// The character that a text has it as.\n\
             pub fn sign(self) -> char {{\n        match self {{\n{signs}        }}\n    }}\n}}\n\
         pub const REPLACEMENT: Glyph = {replacement};\n\
         pub static GLYPHS: [Glyph; {count}] = [\n{table}];\n",
        ascender = f32::from(face.ascender()) / units,
        line_height = f32::from(face.ascender() - face.descender() + face.line_gap()) / units,
        ch = width('0'),
        ring = uv(*ring, [DISC_CELL; 2]),
        rim = uv(*rim, [DISC_CELL; 2]),
        disc_cell = uv(*disc, [DISC_CELL; 2]),
        round = uv(disc.map(|at| at + DISC_CELL / 2 - DISC as usize), [2 * DISC as usize; 2]),
        spread = DISC_CELL as f32 / (2.0 * DISC),
        fall = SPREAD / DISC,
        solid = uv(disc.map(|at| at + DISC_CELL / 2), [0; 2]),
        names = ICONS.iter().map(|&(name, _)| name).collect::<Vec<_>>().join(", "),
        replacement = glyph(replacement),
        count = glyphs.len(),
    );

    let out = env::var("OUT_DIR").expect("OUT_DIR");
    fs::write(Path::new(&out).join("atlas.r8"), atlas).expect("atlas.r8");
    fs::write(Path::new(&out).join("font.rs"), font).expect("font.rs");
}

/// The distance field of the outline of `segments`, in a cell around them.
fn field(segments: &[[Point; 2]]) -> Cell {
    let points = || segments.iter().flatten();
    let low = [0, 1].map(|k| (points().map(|p| p[k]).fold(f32::MAX, f32::min) - PAD).floor());
    let high = [0, 1].map(|k| (points().map(|p| p[k]).fold(f32::MIN, f32::max) + PAD).ceil());
    let [width, height] = [0, 1].map(|k| (high[k] - low[k]) as usize);
    let texels = (0..width * height).map(|texel| {
        let p = [low[0] + (texel % width) as f32 + 0.5, low[1] + (texel / width) as f32 + 0.5];
        let (mut nearest, mut winding) = (f32::MAX, 0);
        for &[a, b] in segments {
            nearest = nearest.min(distance(p, [a, b]));
            // Crossing the ray from p to the right, down or up.
            if (a[1] > p[1]) != (b[1] > p[1]) && a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) > p[0] {
                winding += if b[1] > a[1] { 1 } else { -1 };
            }
        }
        let inside = if winding == 0 { -nearest } else { nearest };
        unorm(0.5 + inside / (2.0 * SPREAD))
    });
    Cell { width, height, texels: texels.collect(), at: low }
}

/// The distance field of an icon of `strokes`, an em a side, in a cell padded all round, its
/// middle `middle` ems above the baseline.
fn icon(strokes: &[Stroke], middle: f32) -> Cell {
    let (side, texel) = ((EM + 2.0 * PAD) as usize, EM / GRID);
    let strokes: Vec<_> = strokes.iter().map(Stroke::points).collect();
    let texels = (0..side * side).map(|at| {
        let p = [at % side, at / side].map(|at| (at as f32 + 0.5 - PAD) / texel);
        let segments = strokes.iter().flat_map(|points| points.windows(2));
        let nearest = segments.map(|ends| distance(p, [ends[0], ends[1]])).fold(f32::MAX, f32::min);
        unorm(0.5 + (STROKE / 2.0 - nearest) * texel / (2.0 * SPREAD))
    });
    Cell { width: side, height: side, texels: texels.collect(), at: [-PAD, -(middle + 0.5) * EM - PAD] }
}

/// How far `p` is from the segment from `a` to `b`.
fn distance(p: Point, [a, b]: [Point; 2]) -> f32 {
    let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
    let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1])).clamp(0.0, 1.0);
    (ap[0] - t * ab[0]).hypot(ap[1] - t * ab[1])
}

/// The distance field of a round mark, in the middle of a cell `DISC_CELL` a side:
/// `inside` says how far inside it a point is, by how far from the middle.
fn round(inside: impl Fn(f32) -> f32) -> Cell {
    let middle = DISC_CELL as f32 / 2.0;
    let texels = (0..DISC_CELL * DISC_CELL).map(|texel| {
        let [x, y] = [texel % DISC_CELL, texel / DISC_CELL].map(|at| at as f32 + 0.5 - middle);
        unorm(0.5 + inside(x.hypot(y)) / (2.0 * SPREAD))
    });
    Cell { width: DISC_CELL, height: DISC_CELL, texels: texels.collect(), at: [0.0; 2] }
}

/// Where each cell goes in an atlas `WIDTH` wide, on shelves from the top, the
/// tallest first, and how high the atlas is.
fn pack(cells: &[Cell]) -> (Vec<[usize; 2]>, usize) {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(cells[i].height));
    let mut places = vec![[0; 2]; cells.len()];
    let ([mut x, mut y], mut shelf) = ([0, 0], 0);
    for i in order {
        let Cell { width, height, .. } = cells[i];
        if x + width > WIDTH {
            (x, y, shelf) = (0, y + shelf, 0);
        }
        places[i] = [x, y];
        (x, shelf) = (x + width, shelf.max(height));
    }
    (places, y + shelf)
}

/// `value`, from 0 to 1, in a byte.
fn unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}
