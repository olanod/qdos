//! Pictures: the PNG files an app sends the shell, read as untrusted input into pixels a GPU can
//! take.
//!
//! **Which PNG a picture may be:** grey or RGB, with alpha or not, or with a palette, not
//! interlaced, each side at most [`MAX_SIDE`] pixels and [`MAX_PIXELS`] in all. A channel has 8
//! bits, and so has the number of a palette's colour, which tools that shrink a PNG pack in fewer.
//! A palette's colours may be see-through; a single colour that stands for it (`tRNS` without a
//! palette) may not be there. Its colours are taken as sRGB, whatever it says of them.
//!
//! No checksum in it is reckoned, neither PNG's own nor that of its compressed data: whoever sent the
//! file said its hash, which is for the caller to compare. A chunk between two of its data's is
//! skipped and they are joined, which PNG does not allow, and other readers refuse.
//!
//! `miniz_oxide` inflates it, whose own code may index and panic. It is held good as it has no
//! `unsafe`, writes only into the rows it is given, of a length known before, and came through two
//! million files with random harm; a short form of that run is in the tests.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(test)]
mod tests;

use std::{fmt, iter};

use miniz_oxide::inflate::decompress_slice_iter_to_slice;

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The most pixels a side has: every GPU with Vulkan takes as many.
pub const MAX_SIDE: u32 = 4096;
/// The most pixels a picture has, 16 MiB of them.
pub const MAX_PIXELS: u32 = 1 << 22;

/// Red, green, blue and how opaque it is, by which the others are multiplied, so that a mean of
/// pixels is right where some are see-through.
pub type Pixel = [u8; 4];

/// A picture's pixels, row by row from the top: in its own size, then its smaller [`levels`].
pub struct Picture {
    pub levels: Vec<Vec<Pixel>>,
}

/// Why a file is not read.
#[derive(Debug)]
pub struct Refused(&'static str);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "the picture {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// The size that `file` says it has, if it starts as a PNG does.
pub fn size(file: &[u8]) -> Option<[u32; 2]> {
    let Some((b"IHDR", &[w0, w1, w2, w3, h0, h1, h2, h3, ..])) = chunk(&mut file.strip_prefix(SIGNATURE)?) else {
        return None;
    };
    Some([[w0, w1, w2, w3], [h0, h1, h2, h3]].map(u32::from_be_bytes))
}

/// Reads `file`, a PNG that is to be `width` and `height` pixels large. What it takes of memory is
/// bounded by that size and the file's own, and nothing is inflated of a file that says another.
pub fn read(file: &[u8], [width, height]: [u32; 2]) -> Result<Picture, Refused> {
    let mut rest = file.strip_prefix(SIGNATURE).ok_or(Refused("is no PNG"))?;
    let Some((b"IHDR", &[_, _, _, _, _, _, _, _, depth, color, packed, filtered, interlaced])) = chunk(&mut rest)
    else {
        return Err(Refused("has no header"));
    };
    if size(file) != Some([width, height]) {
        return Err(Refused("has not the size it was said to have"));
    }
    if [width, height].iter().any(|side| !(1..=MAX_SIDE).contains(side)) || width * height > MAX_PIXELS {
        return Err(Refused("is empty, or too large"));
    }
    if depth != 8 {
        return Err(Refused("has not 8 bits a channel"));
    }
    if interlaced != 0 {
        return Err(Refused("is interlaced"));
    }
    if [packed, filtered] != [0, 0] {
        return Err(Refused("is packed or filtered as no PNG is"));
    }
    // How many bytes a pixel has.
    let bytes = match color {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err(Refused("is of no kind that PNG has")),
    };

    let (mut colors, mut opaque, mut data) = (None, None, Vec::new());
    loop {
        match chunk(&mut rest).ok_or(Refused("is cut short"))? {
            (b"PLTE", all) => colors = Some(all),
            (b"tRNS", all) => opaque = Some(all),
            (b"IDAT", part) => data.push(part),
            (b"IEND", _) => break,
            // A small letter says that a file can be read without it.
            ([b'a'..=b'z', ..], _) => {}
            _ => return Err(Refused("has a chunk that is not known")),
        }
    }
    let palette: Vec<Pixel> = match (color, colors, opaque) {
        (3, Some(colors), opaque) => {
            let opaque = opaque.unwrap_or_default().iter().copied().chain(iter::repeat(255));
            colors.as_chunks().0.iter().zip(opaque).map(|(&[r, g, b], a)| multiplied([r, g, b, a])).collect()
        }
        (3, None, _) => return Err(Refused("has no palette")),
        (_, _, Some(_)) => return Err(Refused("has a colour that stands for see-through")),
        _ => Vec::new(),
    };

    // Each row, after a byte that says by what it was filtered; and a byte to spare, as with no room
    // left `miniz_oxide` asks for no more input, though the stream may end only in the next part.
    let (width, height) = (width as usize, height as usize);
    let mut rows = vec![0; (1 + bytes * width) * height + 1];
    if decompress_slice_iter_to_slice(&mut rows, data.into_iter(), true, true) != Ok(rows.len() - 1) {
        return Err(Refused("does not inflate to its size"));
    }
    let mut pixels = Vec::with_capacity(width * height);
    let first = vec![0; bytes * width];
    let mut above = &first[..];
    for row in rows.chunks_exact_mut(1 + bytes * width) {
        let [filter, row @ ..] = row else { break };
        unfilter(*filter, row, above, bytes)?;
        match color {
            0 => pixels.extend(row.iter().map(|&grey| [grey, grey, grey, 255])),
            2 => pixels.extend(row.as_chunks().0.iter().map(|&[r, g, b]| [r, g, b, 255])),
            4 => pixels.extend(row.as_chunks().0.iter().map(|&[grey, a]| multiplied([grey, grey, grey, a]))),
            6 => pixels.extend(row.as_chunks().0.iter().map(|&rgba| multiplied(rgba))),
            _ => {
                for &nth in &*row {
                    pixels.push(*palette.get(usize::from(nth)).ok_or(Refused("has a colour its palette has not"))?);
                }
            }
        }
        above = row;
    }
    Ok(Picture { levels: levels(pixels, width).collect() })
}

/// `pixels`, `width` in a row, then the levels after them, each half as wide and high as the last, down
/// to one that is a single pixel wide or high.
pub fn levels(pixels: Vec<Pixel>, width: usize) -> impl Iterator<Item = Vec<Pixel>> {
    let levels = iter::successors(Some((pixels, width)), |(last, width)| {
        let half = half(last, *width);
        (!half.is_empty()).then_some((half, width / 2))
    });
    levels.map(|(level, _)| level)
}

/// The next chunk of a file: what it is, and what is in it.
fn chunk<'a>(rest: &mut &'a [u8]) -> Option<(&'a [u8; 4], &'a [u8])> {
    let (length, after) = rest.split_first_chunk()?;
    let (kind, after) = after.split_first_chunk()?;
    let (data, after) = after.split_at_checked(u32::from_be_bytes(*length) as usize)?;
    let (_crc, after) = after.split_first_chunk::<4>()?;
    *rest = after;
    Some((kind, data))
}

/// Undoes the `filter` of `row`, under the row `above`. A pixel has so many `bytes`.
fn unfilter(filter: u8, row: &mut [u8], above: &[u8], bytes: usize) -> Result<(), Refused> {
    match filter {
        0 => {}
        1 => add(row, above, bytes, |left, _, _| left),
        2 => add(row, above, bytes, |_, up, _| up),
        3 => add(row, above, bytes, |left, up, _| left.midpoint(up)),
        4 => add(row, above, bytes, |left, up, corner| {
            let [a, b, c] = [left, up, corner].map(i16::from);
            let [to_left, to_up, to_corner] = [b - c, a - c, a + b - 2 * c].map(i16::abs);
            if to_left <= to_up && to_left <= to_corner {
                left
            } else if to_up <= to_corner {
                up
            } else {
                corner
            }
        }),
        _ => return Err(Refused("has a filter that PNG has not")),
    }
    Ok(())
}

/// Adds to each byte of `row` what was taken from it: a `guess` by the same byte of the pixel to the
/// left, of the one above, and of the one above that to the left.
fn add(row: &mut [u8], above: &[u8], bytes: usize, guess: impl Fn(u8, u8, u8) -> u8) {
    let (mut left, mut corner) = ([0; 4], [0; 4]);
    for (pixel, up) in row.chunks_exact_mut(bytes).zip(above.chunks_exact(bytes)) {
        for (((byte, &up), left), corner) in pixel.iter_mut().zip(up).zip(&mut left).zip(&mut corner) {
            *byte = byte.wrapping_add(guess(*left, up, *corner));
            (*left, *corner) = (*byte, up);
        }
    }
}

/// A pixel of a file, its colours multiplied by how opaque it is.
fn multiplied([r, g, b, a]: Pixel) -> Pixel {
    let [r, g, b] = [r, g, b].map(|c| ((u16::from(c) * u16::from(a) + 127) / 255) as u8);
    [r, g, b, a]
}

/// The level after `level`, which is `width` pixels wide: none if that is one pixel wide or high. Of an
/// odd side the last pixels are left out.
fn half(level: &[Pixel], width: usize) -> Vec<Pixel> {
    let mut half = Vec::with_capacity(level.len() / 4);
    for rows in level.chunks_exact(2 * width) {
        let (above, below) = rows.split_at(width);
        half.extend(above.as_chunks().0.iter().zip(below.as_chunks().0).map(|(&[a, b], &[c, d])| {
            let mut sum = [0; 4];
            for pixel in [a, b, c, d] {
                sum.iter_mut().zip(pixel).for_each(|(sum, of)| *sum += u16::from(of));
            }
            sum.map(|sum| ((sum + 2) / 4) as u8)
        }));
    }
    half
}
