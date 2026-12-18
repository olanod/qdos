//! Bakes the font into `OUT_DIR/atlas.r8`, a signed distance field of one channel,
//! and `OUT_DIR/font.rs`, its glyphs and metrics, which `lib.rs` includes.
//!
//! Each glyph's outline is flattened into straight segments (`build/flatten.rs`).
//! Each texel of its cell holds the exact distance from its centre to the nearest
//! segment, inside where the outline winds around the centre (nonzero). The cells,
//! and a disc whose middle is all inside, are packed on shelves.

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

    // The disc first, then each glyph once, as its characters point at it.
    let disc = Cell { width: DISC_CELL, height: DISC_CELL, texels: disc(), at: [0.0; 2] };
    let (mut cells, mut of_glyph, mut glyphs) = (vec![disc], BTreeMap::new(), Vec::new());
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

    let (places, height) = pack(&cells);
    let mut atlas = vec![0; WIDTH * height];
    for (cell, [x, y]) in cells.iter().zip(&places) {
        for (row, texels) in cell.texels.chunks(cell.width).enumerate() {
            let start = (y + row) * WIDTH + x;
            atlas[start..start + cell.width].copy_from_slice(texels);
        }
    }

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
    let replacement = glyphs.iter().find(|(c, ..)| *c == '\u{FFFD}').expect("U+FFFD");
    let table: String = glyphs.iter().map(|entry| format!("    {},\n", glyph(entry))).collect();
    let font = format!(
        "// Baked by build.rs.\n\
         pub const WIDTH: u32 = {WIDTH};\n\
         pub const HEIGHT: u32 = {height};\n\
         pub const ASCENDER: f32 = {ascender:?};\n\
         pub const LINE_HEIGHT: f32 = {line_height:?};\n\
         pub const CH: f32 = {ch:?};\n\
         pub const DISC: Uv = {disc:?};\n\
         pub const SOLID: Uv = {solid:?};\n\
         pub const REPLACEMENT: Glyph = {replacement};\n\
         pub static GLYPHS: [Glyph; {count}] = [\n{table}];\n",
        ascender = f32::from(face.ascender()) / units,
        line_height = f32::from(face.ascender() - face.descender() + face.line_gap()) / units,
        ch = width('0'),
        disc = uv(places[0], [DISC_CELL; 2]),
        solid = uv(places[0].map(|at| at + DISC_CELL / 2), [0; 2]),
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
            let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
            let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1])).clamp(0.0, 1.0);
            let off = [ap[0] - t * ab[0], ap[1] - t * ab[1]];
            nearest = nearest.min(off[0] * off[0] + off[1] * off[1]);
            // Crossing the ray from p to the right, down or up.
            if (a[1] > p[1]) != (b[1] > p[1]) && a[0] + (p[1] - a[1]) / ab[1] * ab[0] > p[0] {
                winding += if b[1] > a[1] { 1 } else { -1 };
            }
        }
        let distance = if winding == 0 { -nearest.sqrt() } else { nearest.sqrt() };
        unorm(0.5 + distance / (2.0 * SPREAD))
    });
    Cell { width, height, texels: texels.collect(), at: low }
}

/// A disc of radius `DISC` in the middle of its cell.
fn disc() -> Vec<u8> {
    let middle = DISC_CELL as f32 / 2.0;
    let texels = (0..DISC_CELL * DISC_CELL).map(|texel| {
        let (x, y) = ((texel % DISC_CELL) as f32 + 0.5 - middle, (texel / DISC_CELL) as f32 + 0.5 - middle);
        unorm(0.5 + (DISC - (x * x + y * y).sqrt()) / (2.0 * SPREAD))
    });
    texels.collect()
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
