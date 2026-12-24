use std::io::Cursor;

use miniz_oxide::deflate::compress_to_vec_zlib;
use png::{ColorType, Decoder, Encoder, Filter, Transformations};

use super::*;

const KINDS: [ColorType; 5] =
    [ColorType::Grayscale, ColorType::GrayscaleAlpha, ColorType::Rgb, ColorType::Rgba, ColorType::Indexed];
const FILTERS: [Filter; 6] = [Filter::NoFilter, Filter::Sub, Filter::Up, Filter::Avg, Filter::Paeth, Filter::Adaptive];

/// Numbers as good as random, the same in each run: each below the one asked.
fn numbers(mut seed: u64) -> impl FnMut(usize) -> usize {
    move |below| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as usize % below
    }
}

/// A picture as `png` writes it: its pixels partly alike, as only then its filters differ.
fn written(
    kind: ColorType,
    filter: Filter,
    [width, height]: [u32; 2],
    mut random: impl FnMut(usize) -> usize,
) -> Vec<u8> {
    let mut file = Vec::new();
    let mut encoder = Encoder::new(&mut file, width, height);
    encoder.set_color(kind);
    encoder.set_filter(filter);
    if kind == ColorType::Indexed {
        encoder.set_palette((0..3 * 256).map(|_| random(256) as u8).collect::<Vec<_>>());
        encoder.set_trns((0..random(256)).map(|_| random(256) as u8).collect::<Vec<_>>());
    }
    let mut writer = encoder.write_header().unwrap();
    let of = width as usize * height as usize * kind.samples();
    let pixels: Vec<u8> = (0..of).map(|n| (n / 3 + random(9) * random(9)) as u8).collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    file
}

/// The pixels that `png` reads, multiplied.
fn known(file: &[u8]) -> Result<Vec<Pixel>, png::DecodingError> {
    let mut decoder = Decoder::new(Cursor::new(file));
    decoder.ignore_checksums(true);
    decoder.set_transformations(Transformations::EXPAND | Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut bytes)?;
    let bytes = &bytes[..frame.buffer_size()];
    Ok(match frame.color_type {
        ColorType::Rgba => bytes.as_chunks().0.iter().map(|&rgba| multiplied(rgba)).collect(),
        ColorType::GrayscaleAlpha => bytes.as_chunks().0.iter().map(|&[g, a]| multiplied([g, g, g, a])).collect(),
        kind => panic!("{kind:?} was not expanded"),
    })
}

/// Why a file is refused.
fn refused(file: &[u8], size: [u32; 2]) -> &'static str {
    read(file, size).err().expect("read").0
}

fn part(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [&(data.len() as u32).to_be_bytes(), kind, data, &[0; 4]].concat()
}

/// A file of these `parts`, 8 bits a channel.
fn made([width, height]: [u32; 2], color: u8, parts: &[Vec<u8>]) -> Vec<u8> {
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, color, 0, 0, 0]].concat();
    [b"\x89PNG\r\n\x1a\n".to_vec(), part(b"IHDR", &header), parts.concat(), part(b"IEND", &[])].concat()
}

/// The part with these `rows`, each after its filter.
fn rows(rows: &[u8]) -> Vec<u8> {
    part(b"IDAT", &compress_to_vec_zlib(rows, 6))
}

#[test]
fn each_kind_is_read_as_png_reads_it() {
    let mut random = numbers(1);
    for kind in KINDS {
        for filter in FILTERS {
            for size in [[1, 1], [1, 9], [7, 1], [33, 20], [300, 200]] {
                let file = written(kind, filter, size, &mut random);
                let picture = read(&file, size).unwrap();
                assert!(picture.levels[0] == known(&file).unwrap(), "{kind:?} by {filter:?}, {size:?}");
            }
        }
    }
}

/// A file is read wherever its pixels are cut in two, also where the first part ends after the last
/// of them, but before the stream does.
#[test]
fn a_file_is_read_wherever_it_is_cut() {
    let mut random = numbers(2);
    for (level, size) in [(0, [5, 40]), (1, [40, 40]), (6, [40, 40]), (9, [1, 3])] {
        let all: Vec<u8> =
            (0..size[1]).flat_map(|_| [vec![0], vec![random(256) as u8 / 8; size[0] as usize]].concat()).collect();
        let packed = compress_to_vec_zlib(&all, level);
        let whole = read(&made(size, 0, &[part(b"IDAT", &packed)]), size).unwrap();
        for at in 0..=packed.len() {
            let (one, two) = packed.split_at(at);
            let cut = read(&made(size, 0, &[part(b"IDAT", one), part(b"IDAT", two)]), size);
            assert!(
                cut.is_ok_and(|cut| cut.levels == whole.levels),
                "packed at {level}, cut at {at} of {}",
                packed.len()
            );
        }
    }
}

/// Whatever is done to a file, it is refused, or read as `png` reads it, if that does; and it is read
/// if nothing is, unless a row has no filter, or a pixel no colour. Most have random rows, packed as
/// they should be, as few files harmed once packed still inflate.
#[test]
fn random_bytes_harm_nothing() {
    let mut random = numbers(3);
    let mut count = 0;
    for _ in 0..2_000 {
        let size = [1 + random(20) as u32, 1 + random(20) as u32];
        let mut file = if random(3) == 0 {
            written(KINDS[random(5)], FILTERS[random(6)], size, &mut random)
        } else {
            let (color, bytes) = [(0, 1), (2, 3), (3, 1), (4, 2), (6, 4)][random(5)];
            let mut all = Vec::new();
            for _ in 0..size[1] {
                all.push((random(5) + random(300) / 299) as u8);
                all.extend((0..bytes * size[0]).map(|_| random(256) as u8));
            }
            let packed = compress_to_vec_zlib(&all, random(10) as u8);
            let (one, two) = packed.split_at(random(packed.len()));
            let palette: Vec<u8> = (0..3 * (250 + random(7))).map(|_| random(256) as u8).collect();
            made(size, color, &[part(b"PLTE", &palette), part(b"IDAT", one), part(b"IDAT", two)])
        };
        let harms = random(4);
        for _ in 0..harms {
            let at = random(file.len());
            match random(3) {
                0 => file.truncate(at + 1),
                1 => file.insert(at, random(256) as u8),
                _ => file[at] = random(256) as u8,
            }
        }
        match read(&file, size) {
            Ok(picture) => {
                if let Ok(known) = known(&file) {
                    assert!(picture.levels[0] == known, "read otherwise: {file:?}");
                    count += 1;
                }
            }
            Err(Refused(why)) => {
                let made_so = ["has a filter that PNG has not", "has a colour its palette has not"].contains(&why);
                assert!(harms > 0 || made_so, "{why}: {file:?}");
            }
        }
    }
    assert!(count > 500, "{count} of them were read");
}

/// A colour is multiplied by how opaque it is, to the nearest.
#[test]
fn a_see_through_pixel_is_multiplied() {
    let file = made([1, 1], 6, &[rows(&[0, 255, 128, 1, 128])]);
    assert_eq!(read(&file, [1, 1]).unwrap().levels, [[[128, 64, 1, 128]]]);
}

/// Of a file of another size, or too large a one, nothing is inflated, and one that inflates to more
/// is refused.
#[test]
fn a_file_has_its_size() {
    let file = made([2, 1], 0, &[rows(&[0, 1, 2])]);
    assert_eq!(read(&file, [2, 1]).unwrap().levels, [[[1, 1, 1, 255], [2, 2, 2, 255]]]);
    assert_eq!(refused(&file, [1, 2]), "has not the size it was said to have");
    for size in [[0, 1], [MAX_SIDE + 1, 1], [MAX_SIDE, MAX_SIDE], [u32::MAX, u32::MAX]] {
        assert_eq!(refused(&made(size, 0, &[]), size), "is empty, or too large");
    }
    for inflated in [&[0, 1][..], &[0, 1, 2, 3], &[0; 100_000]] {
        assert_eq!(refused(&made([2, 1], 0, &[rows(inflated)]), [2, 1]), "does not inflate to its size");
    }
    assert_eq!(refused(&made([2, 1], 0, &[]), [2, 1]), "does not inflate to its size");
}

#[test]
fn what_it_may_not_be_is_refused() {
    let one = |color, parts: &[Vec<u8>]| refused(&made([1, 1], color, parts), [1, 1]);
    let whole = made([1, 1], 0, &[rows(&[0, 9])]);
    for at in 0..whole.len() {
        read(&whole[..at], [1, 1]).err().unwrap();
    }
    let with = |at: usize, byte| [&whole[..at], &[byte], &whole[at + 1..]].concat();
    assert_eq!(refused(&with(24, 16), [1, 1]), "has not 8 bits a channel");
    assert_eq!(refused(&with(26, 1), [1, 1]), "is packed or filtered as no PNG is");
    assert_eq!(refused(&with(28, 1), [1, 1]), "is interlaced");
    assert_eq!(refused(b"GIF89a", [1, 1]), "is no PNG");
    assert_eq!(one(5, &[]), "is of no kind that PNG has");
    assert_eq!(one(3, &[]), "has no palette");
    assert_eq!(one(3, &[part(b"PLTE", &[1, 2, 3]), rows(&[0, 1])]), "has a colour its palette has not");
    assert_eq!(one(0, &[part(b"tRNS", &[0, 9]), rows(&[0, 9])]), "has a colour that stands for see-through");
    assert_eq!(one(0, &[rows(&[5, 9])]), "has a filter that PNG has not");
    for kind in [b"NEWS", b"\x85EWS"] {
        assert_eq!(one(0, &[part(kind, &[]), rows(&[0, 9])]), "has a chunk that is not known");
    }
    read(&made([1, 1], 0, &[part(b"tEXt", b"A seed"), rows(&[0, 9])]), [1, 1]).unwrap();
}

/// Each level is half as wide and high as the last, and what it shows is that one's mean: a see-through
/// pixel gives it nothing of its colour.
#[test]
fn levels_are_halves() {
    let row = [255, 0, 0, 255, 0, 255, 0, 0, 9, 9, 9, 255];
    let file = made([3, 2], 6, &[rows(&[&[0][..], &row, &[0], &row].concat())]);
    let levels = read(&file, [3, 2]).unwrap().levels;
    assert_eq!(levels[1..], [[[128, 0, 0, 128]]]);
    let levels = read(&written(ColorType::Rgb, Filter::Sub, [40, 9], numbers(5)), [40, 9]).unwrap().levels;
    assert_eq!(levels.iter().map(Vec::len).collect::<Vec<_>>(), [40 * 9, 20 * 4, 10 * 2, 5]);
}
