//! An image written to a card, which keeps its `data` if it is laid out as the image is.
//! The card is any disk that can be taken out of this PC, or a file in its place.

use crate::image::{DISK_SIZE, MODELS_SIZE, SECTOR, TABLE_END, gpt::last_usable};
use color_eyre::eyre::{Report, Result, eyre};
use gpt::Partition;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    ops::Range,
    os::unix::fs::MetadataExt,
    path::Path,
};
use udisks::{Device, Disk, UDisks};

/// How much is compared, and written if it differs, at a time.
const PIECE: usize = 1 << 20;
/// How much is written before it has to be on the card: memory takes it many times as fast, and
/// the progress would seem to hang at the end.
const UNFLUSHED: u64 = 16 << 20;

/// Writes `image` to the disk named `to`, or to the only one that can be taken out, once
/// the person has seen what is on it and agreed. With `empty` nothing on it is kept.
/// False if they did not agree.
pub fn run(image: &Path, to: Option<&str>, empty: bool) -> Result<bool> {
    let named = image.display();
    let mut image = File::open(image).map_err(|e| eyre!("{named}: {e}"))?;
    let size = image.metadata()?.len();
    let (disk, mut card, medium) = match to.map(Path::new).filter(|path| path.is_file()) {
        Some(path) => {
            let [from, onto] = [image.metadata()?, path.metadata()?].map(|file| (file.dev(), file.ino()));
            if from == onto {
                return Err(eyre!("{named} is the image itself, not a card: nothing was written"));
            }
            let (disk, card) = file(path)?;
            (disk, card, Medium::File)
        }
        None => {
            let numbers = numbers();
            let mut udisks = UDisks::connect().map_err(|e| eyre!("UDisks2 isn't reached: {e}"))?;
            let disks = udisks.disks().map_err(|e| eyre!("{e}"))?;
            let disk = chosen(disks, to)?;
            fits(&disk, size)?;
            let name = disk.name.clone();
            let before = *numbers.get(&name).ok_or_else(|| {
                eyre!("Linux has no number for what is in {name}, so another card wouldn't be noticed: nothing was written")
            })?;
            let card = udisks.open(&disk.name, disk.size).map_err(|e| eyre!("{e}"))?;
            // Opening it can wait for a password.
            if !udisks.disks().map_err(|e| eyre!("{e}"))?.contains(&disk) {
                return Err(changed(&disk));
            }
            (disk, card, Medium::Disk { before, now: Box::new(move || number(&name)) })
        }
    };
    replace(&mut image, &disk, &mut card, &medium, empty, |question| {
        print!("{question}");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer)?;
        Ok(answer)
    })
}

/// What is written to, and how it is told whether it is still the same.
enum Medium {
    /// Nobody takes a file out of a reader.
    File,
    /// A disk, with the [`number`] it had before it was looked at, and what reads it now.
    Disk { before: u64, now: Box<dyn Fn() -> Option<u64>> },
}

impl Medium {
    fn is_same(&self) -> bool {
        match self {
            Medium::File => true,
            Medium::Disk { before, now } => now() == Some(*before),
        }
    }
}

/// The number Linux gives what is in the disk `name`: another one, never used before, each time
/// it notices that it was changed.
fn number(name: &str) -> Option<u64> {
    fs::read_to_string(format!("/sys/class/block/{name}/diskseq")).ok()?.trim().parse().ok()
}

/// The [`number`] of each disk, by name.
fn numbers() -> HashMap<String, u64> {
    let names = fs::read_dir("/sys/class/block").into_iter().flatten().flatten();
    let names = names.filter_map(|disk| disk.file_name().into_string().ok());
    names.filter_map(|name| number(&name).map(|number| (name, number))).collect()
}

/// Writes `image` to `card`, which is `disk`, once the answer to the question that `ask` is
/// given agrees. False if it doesn't.
fn replace(
    image: &mut (impl Read + Seek),
    disk: &Disk,
    card: &mut (impl Read + Write + Seek),
    medium: &Medium,
    empty: bool,
    ask: impl FnOnce(&str) -> io::Result<String>,
) -> Result<bool> {
    fits(disk, image.seek(SeekFrom::End(0))?)?;
    let asked_of = front(card)?;
    let keep = kept(image, card)?.filter(|_| !empty);
    let answer = ask(&told(disk, keep.is_some()))?;
    if !agreed(&answer, &disk.name, keep.is_some()) {
        println!("Nothing was written.");
        return Ok(false);
    }
    // Another card may be in the reader by now, which an open disk doesn't tell. What was
    // read of the first is forgotten by a flush. Two cards can look the same, as blank ones do,
    // and Linux can be late to notice a change, so both are asked.
    card.flush()?;
    if front(card)? != asked_of || !medium.is_same() {
        return Err(changed(disk));
    }

    let mut shown = 0;
    let mut progress = |done: usize, of: usize| {
        let percent = done * 100 / of;
        if percent > shown {
            shown = percent;
            print!("\r{percent} %");
            let _ = io::stdout().flush();
        }
    };
    let written = write(image, card, keep.clone(), &mut progress);
    println!();
    let written = written.map_err(|e| {
        let data = if keep.is_some() { " Its `data` is as it was." } else { "" };
        eyre!("{e}\n{} is written only in part and doesn't start: write it again.{data}", disk.name)
    })?;
    println!("{} holds the image: {} differed and were written, and all was read back.", disk.name, bytes(written));
    Ok(true)
}

fn changed(disk: &Disk) -> Report {
    eyre!("{} isn't the card any more that was asked about: nothing was written", disk.name)
}

/// The size of `card` and its table. Cards with the same image have the same, and so can two of
/// one model that a camera formatted, or that hold nothing.
fn front(card: &mut (impl Read + Seek)) -> io::Result<(u64, Vec<u8>)> {
    Ok((card.seek(SeekFrom::End(0))?, read(card, &(0..TABLE_END))?))
}

/// The file at `path` as a card.
fn file(path: &Path) -> Result<(Disk, Device)> {
    let mut file = File::options().read(true).write(true).open(path)?;
    let size = file.metadata()?.len();
    let partitions = gpt::partitions(&mut file, &backups(size)).unwrap_or_default();
    let partitions = partitions.into_iter().zip(1..).map(|(Partition { name, first, last, .. }, number)| {
        let size = last.saturating_sub(first).saturating_add(1).saturating_mul(SECTOR);
        udisks::Partition { name: number.to_string(), size, label: name, mounted: false }
    });
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok((Disk { name, model: "a file".into(), size, partitions: partitions.collect() }, file.into()))
}

/// The disk named `name`, or the only one.
fn chosen(mut disks: Vec<Disk>, name: Option<&str>) -> Result<Disk> {
    let all: String = disks.iter().map(|disk| format!("\n  {}", title(disk))).collect();
    if disks.is_empty() {
        return Err(eyre!("no card is in this PC, nor any other disk that can be taken out"));
    }
    match name.map(|name| name.strip_prefix("/dev/").unwrap_or(name)) {
        Some(name) => disks.retain(|disk| disk.name == name),
        None if disks.len() > 1 => return Err(eyre!("which of these? Name it after the image:{all}")),
        None => {}
    }
    disks.pop().ok_or_else(|| eyre!("the disk isn't one of those that can be taken out:{all}"))
}

/// Refuses a disk too small for an image of `size` bytes, or in use.
fn fits(disk: &Disk, size: u64) -> Result<()> {
    if disk.size < size {
        let Disk { name, size: holds, .. } = disk;
        return Err(eyre!("{name} holds {holds} bytes, and the image has {size}: nothing was written"));
    }
    match disk.partitions.iter().find(|partition| partition.mounted) {
        Some(partition) => Err(eyre!("{} is mounted: unmount it first. Nothing was written", partition.name)),
        None => Ok(()),
    }
}

fn title(disk: &Disk) -> String {
    format!("{}, {}, {}", disk.name, bytes(disk.size), disk.model.escape_debug())
}

/// What is on `disk`, what becomes of it, and the question. What the disk says of itself is
/// escaped, as it could tell the terminal to show something else.
fn told(disk: &Disk, kept: bool) -> String {
    let mut text = title(disk) + "\n";
    for udisks::Partition { name, size, label, .. } in &disk.partitions {
        text += &format!("  {name:<12} {:>9}  {}\n", bytes(*size), label.escape_debug());
    }
    if disk.partitions.is_empty() {
        text += "  no partitions\n";
    }
    text += &match kept {
        true => "Its `data` is kept, and all else written anew. Go on? [y/N] ".to_owned(),
        false => format!("Nothing on it is kept: all its files are lost. Type {} to go on: ", disk.name),
    };
    text
}

/// Whether `answer` is a yes to [`told`]'s question: a disk that loses all is named.
fn agreed(answer: &str, name: &str, kept: bool) -> bool {
    let answer = answer.trim();
    if kept { ["y", "yes"].contains(&&*answer.to_lowercase()) } else { answer == name }
}

/// `n` bytes as disks are sold, in powers of ten.
fn bytes(n: u64) -> String {
    match n {
        1_000_000_000.. => format!("{:.1} GB", n as f64 / 1e9),
        _ => format!("{} MB", n.div_ceil(1_000_000)),
    }
}

/// The sectors where a card can have its table's copy: at the end of any image, of which a
/// write that was cut short may have left it.
fn backups(size: u64) -> [u64; 3] {
    [size, DISK_SIZE, DISK_SIZE + MODELS_SIZE].map(|size| (size / SECTOR).saturating_sub(1))
}

/// Where the card's `data` lies, if the card is laid out as the image is: it has the same
/// `data`, and no partition that the image doesn't have, except `models`.
fn kept(image: &mut (impl Read + Seek), card: &mut (impl Read + Seek)) -> Result<Option<Range<u64>>> {
    let size = image.seek(SeekFrom::End(0))?;
    let data = place(image, "data")?;
    let image = gpt::partitions(image, &[]).unwrap_or_default();
    let card = gpt::partitions(card, &backups(size)).unwrap_or_default();
    let known = card.iter().all(|partition| partition.name == "models" || image.contains(partition));
    Ok((known && card.iter().any(|partition| partition.name == "data")).then_some(data))
}

/// The bytes of the partition `name` of the image.
fn place(image: &mut (impl Read + Seek), name: &str) -> Result<Range<u64>> {
    let sectors = image.seek(SeekFrom::End(0))? / SECTOR;
    let mut partitions = gpt::partitions(image, &[]).unwrap_or_default().into_iter();
    let found = partitions.find(|partition| partition.name == name);
    let Partition { first, last, .. } = found
        .filter(|partition| partition.first <= partition.last && partition.last < sectors)
        .ok_or_else(|| eyre!("this is no image of qdboot's: it has no `{name}`"))?;
    Ok(first * SECTOR..(last + 1) * SECTOR)
}

/// Writes `image` to the start of `card`, except what `keep` spans, and reads it back.
/// Gives how many bytes were written: what the card holds already isn't.
///
/// Wherever it is cut short, the next run knows what to do with the card, and the card
/// doesn't start in between: what it can't start without is wiped first, and written last,
/// once all else is read back. For one that keeps its `data` that is the first block of
/// `boot`, without which U-Boot finds no filesystem; its new table follows the wipe, the copy
/// before the primary, so one of the two is always whole. For any other it is the table: until
/// that is there, there is no `data` to keep.
fn write(
    image: &mut (impl Read + Seek),
    card: &mut (impl Read + Write + Seek),
    keep: Option<Range<u64>>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<u64> {
    let size = image.seek(SeekFrom::End(0))?;
    let (table, backup) = (0..TABLE_END, (last_usable(size) + 1) * SECTOR..size);
    let (last, first) = match keep {
        Some(_) => {
            let boot = place(image, "boot")?.start;
            (boot..boot + 4096, vec![backup, table])
        }
        None => (table, vec![]),
    };
    card.seek(SeekFrom::Start(last.start))?;
    card.write_all(&vec![0; (last.end - last.start) as usize])?;
    card.flush()?;

    let mut written = 0;
    for part in first {
        written += copy(image, card, part)?;
        card.flush()?;
    }
    let rest = pieces(size, [Some(last.clone()), keep]);
    let of = 2 * rest.len();
    let mut flushed = written;
    for (part, done) in rest.iter().zip(1..) {
        written += copy(image, card, part.clone())?;
        if written - flushed >= UNFLUSHED {
            card.flush()?;
            flushed = written;
        }
        progress(done, of);
    }
    card.flush()?;
    for (part, done) in rest.iter().zip(rest.len() + 1..) {
        check(image, card, part)?;
        progress(done, of);
    }
    written += copy(image, card, last.clone())?;
    card.flush()?;
    check(image, card, &last)?;
    Ok(written)
}

/// Refuses a card that doesn't hold `part` of the image.
fn check(image: &mut (impl Read + Seek), card: &mut (impl Read + Seek), part: &Range<u64>) -> Result<()> {
    if read(image, part)? != read(card, part)? {
        return Err(eyre!("what was read back at byte {} isn't what was written: the card may be broken", part.start));
    }
    Ok(())
}

/// `0..size` without the parts `without`, which don't overlap, in pieces.
fn pieces(size: u64, without: [Option<Range<u64>>; 2]) -> Vec<Range<u64>> {
    let mut without: Vec<_> = without.into_iter().flatten().chain(Some(size..size)).collect();
    without.sort_by_key(|part| part.start);
    let mut at = 0;
    let mut pieces = Vec::new();
    for part in without {
        pieces.extend((at..part.start).step_by(PIECE).map(|at| at..part.start.min(at + PIECE as u64)));
        at = part.end;
    }
    pieces
}

/// Writes `part` of the image to the card if it differs there, and gives how much it wrote.
fn copy(image: &mut (impl Read + Seek), card: &mut (impl Read + Write + Seek), part: Range<u64>) -> io::Result<u64> {
    let new = read(image, &part)?;
    if new == read(card, &part)? {
        return Ok(0);
    }
    card.seek(SeekFrom::Start(part.start))?;
    card.write_all(&new)?;
    Ok(new.len() as u64)
}

fn read(disk: &mut (impl Read + Seek), part: &Range<u64>) -> io::Result<Vec<u8>> {
    disk.seek(SeekFrom::Start(part.start))?;
    let mut bytes = vec![0; (part.end - part.start) as usize];
    disk.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::gpt::{BASIC_DATA, LINUX, Partition as New, write as write_table};
    use std::{
        cell::{Cell, RefCell},
        io::Cursor,
        rc::Rc,
    };

    const MIB: u64 = 1 << 20;
    /// Of an image without models, and with them.
    const SIZES: [u64; 2] = [6 * MIB, 8 * MIB];
    const DATA: Range<u64> = 3 * MIB..(6 * MIB / SECTOR - 33) * SECTOR;

    /// An image as qdboot lays one out, only small, every byte outside its tables made of `seed`.
    fn image(size: u64, seed: u64) -> Vec<u8> {
        let mut bytes: Vec<u8> = (0..size).map(|i| ((i + seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8).collect();
        let part = |name, kind, bytes: Range<u64>| New { name, kind, first: bytes.start / SECTOR, last: bytes.end / SECTOR - 1 };
        let mut parts = vec![part("boot", BASIC_DATA, MIB..2 * MIB), part("slot-a", BASIC_DATA, 2 * MIB..3 * MIB)];
        parts.push(part("data", LINUX, DATA));
        if size == SIZES[1] {
            parts.push(New { name: "models", kind: BASIC_DATA, first: SIZES[0] / SECTOR, last: last_usable(size) });
        }
        write_table(&mut Cursor::new(&mut bytes), size, &parts).unwrap();
        bytes
    }

    /// `image` on a card that is larger than it.
    fn card(image: &[u8]) -> Vec<u8> {
        [image, &[0x11; 3 * MIB as usize]].concat()
    }

    fn find(image: &[u8], card: &[u8]) -> Option<Range<u64>> {
        kept(&mut Cursor::new(image), &mut Cursor::new(card)).unwrap()
    }

    fn at(range: Range<u64>) -> Range<usize> {
        range.start as usize..range.end as usize
    }

    /// Writes `image` to `card` until `left` writes are done: half of the next one arrives.
    fn write_until(image: &[u8], card: &mut Vec<u8>, keep: Option<Range<u64>>, left: usize) -> Result<u64> {
        write(&mut Cursor::new(image), &mut Pulled { left, ..pulled(card) }, keep, &mut |_, _| ())
    }

    fn pulled(card: &mut Vec<u8>) -> Pulled<'_> {
        Pulled { card: Cursor::new(card), left: usize::MAX, broken: None, unflushed: 0, most: 0 }
    }

    struct Pulled<'a> {
        card: Cursor<&'a mut Vec<u8>>,
        left: usize,
        /// A byte of it that is always this.
        broken: Option<(usize, u8)>,
        /// How much was written since the last flush, and before any.
        unflushed: usize,
        most: usize,
    }

    impl Read for Pulled<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.card.read(buf)
        }
    }

    impl Seek for Pulled<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.card.seek(to)
        }
    }

    impl Write for Pulled<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let Some(left) = self.left.checked_sub(1) else {
                self.card.write_all(&buf[..buf.len() / 2])?;
                return Err(io::Error::other("the card is gone"));
            };
            self.left = left;
            let taken = self.card.write(buf)?;
            if let Some((at, byte)) = self.broken {
                self.card.get_mut()[at] = byte;
            }
            self.unflushed += taken;
            self.most = self.most.max(self.unflushed);
            Ok(taken)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.unflushed = 0;
            Ok(())
        }
    }

    /// The card is `image` but for its `data`, which is that of `files`; what follows the
    /// image is as it was.
    fn is_written(card: &[u8], image: &[u8], files: &[u8], why: &str) {
        let (before, after) = (0..at(DATA).start, at(DATA).end..image.len());
        assert!(card[before.clone()] == image[before], "{why}: before `data`");
        assert!(card[at(DATA)] == files[at(DATA)], "{why}: `data`");
        assert!(card[after.clone()] == image[after], "{why}: after `data`");
        assert!(card[image.len()..].iter().all(|&b| b == 0x11), "{why}: past the image");
    }

    /// Cut short at any write and written again, a card laid out without models or with them
    /// keeps its `data` at every step, whichever image it gets.
    #[test]
    fn a_card_keeps_its_data_wherever_a_write_is_cut_short() {
        for (old, new) in [(0, 1), (1, 1), (1, 0), (0, 0)] {
            let (old, new) = (image(SIZES[old], 1), image(SIZES[new], 2));
            let mut writes = 0;
            loop {
                let why = format!("{} to {} bytes, cut at write {writes}", old.len(), new.len());
                let mut card = [&old[..], &vec![0x11; 9 * MIB as usize - old.len()]].concat();
                let keep = find(&new, &card);
                assert_eq!(keep, Some(DATA), "{why}");
                let done = write_until(&new, &mut card, keep, writes);
                assert!(card[at(DATA)] == old[at(DATA)], "{why}: `data` after the cut");
                if let Err(e) = &done {
                    assert_eq!(e.to_string(), "the card is gone");
                    // With the first sector of `boot` it starts. The old one is there only while
                    // nothing was written, and the new one once all but its block was.
                    let boot = |disk: &[u8]| disk[MIB as usize..][..512].to_vec();
                    let rest = [0..MIB as usize, MIB as usize + 4096..at(DATA).start, at(DATA).end..new.len()];
                    let is_whole = rest.into_iter().all(|part| card[part.clone()] == new[part]);
                    assert!(boot(&card) != boot(&old), "{why}: it starts as it did");
                    assert!(boot(&card) != boot(&new) || is_whole, "{why}: it starts");
                }
                let keep = find(&new, &card);
                assert_eq!(keep, Some(DATA), "{why}: after the cut");
                write_until(&new, &mut card, keep, usize::MAX).unwrap();
                let written = at(DATA).end..new.len();
                assert!(card[..at(DATA).start] == new[..at(DATA).start] && card[written.clone()] == new[written], "{why}");
                assert!(card[at(DATA)] == old[at(DATA)], "{why}: `data` after all");
                if done.is_ok() {
                    break;
                }
                writes += 1;
            }
            assert!(writes > 5, "{writes} writes");
        }
    }

    /// A card that loses all is not taken for one with `data` to keep until it has the image's
    /// whole, though it was laid out as the image is before (`--empty`).
    #[test]
    fn an_emptied_card_has_no_data_until_it_is_whole() {
        let (old, new) = (image(SIZES[1], 1), image(SIZES[1], 2));
        for writes in 0.. {
            let mut card = card(&old);
            let done = write_until(&new, &mut card, None, writes);
            if find(&new, &card).is_some() && writes > 0 {
                assert!(card[at(DATA)] == new[at(DATA)], "cut at write {writes}");
            }
            if done.is_ok() {
                return is_written(&card, &new, &new, "emptied");
            }
        }
    }

    /// A card that doesn't keep what is written doesn't start, nor has it a table if it lost all.
    #[test]
    fn a_broken_card_does_not_start() {
        let (old, new) = (image(SIZES[0], 1), image(SIZES[1], 2));
        let at = 5 * MIB as usize / 2;
        for (keep, wiped) in [(Some(DATA), MIB as usize), (None, 0)] {
            let mut card = card(&old);
            let mut broken = Pulled { broken: Some((at, !new[at])), ..pulled(&mut card) };
            let error = write(&mut Cursor::new(&new), &mut broken, keep, &mut |_, _| ()).unwrap_err().to_string();
            assert!(error.starts_with("what was read back"), "{error}");
            assert!(card[wiped..][..512].iter().all(|&byte| byte == 0));
        }
    }

    /// Little waits in memory, so that the progress is the card's.
    #[test]
    fn what_is_written_is_soon_on_the_card() {
        let new = vec![7; 3 * UNFLUSHED as usize];
        let mut card = vec![0; new.len()];
        let mut slow = pulled(&mut card);
        write(&mut Cursor::new(&new), &mut slow, None, &mut |_, _| ()).unwrap();
        assert!(slow.most <= UNFLUSHED as usize + PIECE, "{} bytes", slow.most);
        assert!(card == new);
    }

    /// What the card holds already is not written again: neither the models nor, the second
    /// time, more than the block that is wiped first.
    #[test]
    fn only_what_differs_is_written() {
        let (old, mut new) = (image(SIZES[1], 1), image(SIZES[1], 2));
        let models = at(DATA).end..((last_usable(SIZES[1]) + 1) * SECTOR) as usize;
        new[models.clone()].copy_from_slice(&old[models]);
        let mut card = card(&old);
        let written = write_until(&new, &mut card, Some(DATA), usize::MAX).unwrap();
        assert!((2 * MIB..3 * MIB + 40_000).contains(&written), "{written} bytes");
        is_written(&card, &new, &old, "written");
        assert_eq!(write_until(&new, &mut card, Some(DATA), usize::MAX).unwrap(), 4096);
        is_written(&card, &new, &old, "written twice");
    }

    #[test]
    fn a_card_that_keeps_nothing_is_told_from_one_that_does() {
        let new = image(SIZES[1], 2);
        let known = card(&image(SIZES[0], 1));
        assert_eq!(find(&new, &known), Some(DATA));
        let mut later = known.clone();
        later[450] = 0x0C;
        assert_eq!(find(&new, &later), None, "partitioned for a camera since");
        later[512] = 0;
        assert_eq!(find(&new, &later), None, "and its first table gone");
        assert_eq!(find(&new, &vec![0; 9 * MIB as usize]), None, "blank");
        let moved = New { name: "data", kind: LINUX, first: DATA.start / SECTOR + 1, last: DATA.end / SECTOR - 1 };
        let other = New { name: "data", kind: BASIC_DATA, first: DATA.start / SECTOR, last: DATA.end / SECTOR - 1 };
        let data = || New { name: "data", kind: LINUX, first: DATA.start / SECTOR, last: DATA.end / SECTOR - 1 };
        let photos = New { name: "photos", kind: LINUX, first: 9 * MIB / SECTOR - 99, last: 9 * MIB / SECTOR - 50 };
        for (parts, keep) in [(vec![data()], Some(DATA)), (vec![moved], None), (vec![other], None), (vec![data(), photos], None)] {
            let mut partitioned = known.clone();
            write_table(&mut Cursor::new(&mut partitioned), 9 * MIB, &parts).unwrap();
            assert_eq!(find(&new, &partitioned), keep);
        }
        assert!(kept(&mut Cursor::new(&[0; 4096]), &mut Cursor::new(&known)).is_err(), "no image");
    }

    #[test]
    fn a_card_that_loses_all_is_named_to_go_on() {
        let boot = udisks::Partition { name: "sdb1".into(), size: 67_108_864, label: "boot".into(), mounted: false };
        let sdb = Disk { name: "sdb".into(), model: "A reader".into(), size: 15_938_355_200, partitions: vec![boot] };
        let text = "sdb, 15.9 GB, A reader\n  sdb1             68 MB  boot\n";
        assert_eq!(told(&sdb, true), format!("{text}Its `data` is kept, and all else written anew. Go on? [y/N] "));
        let lost = "Nothing on it is kept: all its files are lost. Type sdb to go on: ";
        assert_eq!(told(&sdb, false), format!("{text}{lost}"));
        let sly = Disk { model: "A\x1b[2Jreader".into(), partitions: vec![], ..sdb };
        assert!(told(&sly, false).starts_with("sdb, 15.9 GB, A\\u{1b}[2Jreader\n  no partitions\n"));
        for (answer, kept, yes) in [("y\n", true, true), ("Yes\n", true, true), ("sdb\n", false, true)] {
            assert_eq!(agreed(answer, "sdb", kept), yes);
        }
        for (answer, kept) in [("", true), ("\n", true), ("n\n", true), ("", false), ("y\n", false), ("sdc\n", false)] {
            assert!(!agreed(answer, "sdb", kept), "{answer:?}");
        }
    }

    /// What is in a reader, which can change while its disk is open.
    struct Reader<'a>(&'a RefCell<Cursor<Vec<u8>>>);

    impl Read for Reader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.borrow_mut().read(buf)
        }
    }

    impl Seek for Reader<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.borrow_mut().seek(to)
        }
    }

    impl Write for Reader<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A card put in while the question waits is not written, be it one of ours or as empty as
    /// the first but larger; the card that was asked about is.
    #[test]
    fn only_the_card_that_was_asked_about_is_written() {
        let (ours, theirs, new) = (card(&image(SIZES[0], 1)), card(&image(SIZES[0], 2)), image(SIZES[1], 3));
        let blank = |size: u64| vec![0; size as usize];
        for (first, then, answer) in [(&ours, &theirs, "y\n"), (&blank(9 * MIB), &blank(10 * MIB), "sdb\n")] {
            let disk = Disk { name: "sdb".into(), size: first.len() as u64, ..Disk::default() };
            let reader = RefCell::new(Cursor::new(first.clone()));
            let write = |then: &Vec<u8>| {
                replace(&mut Cursor::new(&new), &disk, &mut Reader(&reader), &Medium::File, false, |_| {
                    *reader.borrow_mut() = Cursor::new(then.clone());
                    Ok(answer.into())
                })
            };
            let refused = write(then).unwrap_err().to_string();
            assert_eq!(refused, "sdb isn't the card any more that was asked about: nothing was written");
            assert!(reader.borrow().get_ref() == then, "it was written");
            *reader.borrow_mut() = Cursor::new(first.clone());
            assert!(write(first).unwrap());
            assert!(reader.borrow().get_ref()[..MIB as usize] == new[..MIB as usize]);
        }
    }

    /// Two blank cards look the same: only the number that Linux gives them tells them apart, and
    /// a disk whose number can't be read any more is refused too. A file has none.
    #[test]
    fn a_card_like_the_one_asked_about_is_told_by_its_number() {
        let (new, blank) = (image(SIZES[1], 1), vec![0; 9 * MIB as usize]);
        let disk = Disk { name: "sdb".into(), size: blank.len() as u64, ..Disk::default() };
        let number = Rc::new(Cell::new(None));
        let now = number.clone();
        let numbered = Medium::Disk { before: 7, now: Box::new(move || now.get()) };
        let cases = [(&numbered, Some(7), true), (&numbered, Some(8), false), (&numbered, None, false)];
        for (medium, after, is_written) in cases.into_iter().chain([(&Medium::File, None, true)]) {
            number.set(Some(7));
            let mut card = Cursor::new(blank.clone());
            let done = replace(&mut Cursor::new(&new), &disk, &mut card, medium, false, |_| {
                number.set(after);
                Ok("sdb".into())
            });
            assert_eq!(done.is_ok(), is_written, "{after:?}");
            assert_eq!(card.get_ref() != &blank, is_written, "{after:?}");
        }
    }

    #[test]
    fn an_image_is_not_its_own_card() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/qdboot-test-card");
        fs::create_dir_all(&dir).unwrap();
        let (path, link) = (dir.join("qdos.img"), dir.join("card.img"));
        fs::write(&path, image(SIZES[0], 1)).unwrap();
        let _ = fs::remove_file(&link);
        fs::hard_link(&path, &link).unwrap();
        for card in [&path, &link] {
            let refused = run(&path, card.to_str(), false).unwrap_err().to_string();
            assert!(refused.ends_with("is the image itself, not a card: nothing was written"), "{refused}");
        }
    }

    #[test]
    fn a_disk_too_small_in_use_or_not_named_is_refused() {
        let disk = |name: &str| Disk { name: name.into(), size: 2_000_000_000, ..Disk::default() };
        let said = |result: Result<()>| result.unwrap_err().to_string();
        assert!(fits(&disk("sdb"), 1_610_612_736).is_ok());
        let small = said(fits(&Disk { size: 1_000_000_000, ..disk("sdb") }, 1_610_612_736));
        assert_eq!(small, "sdb holds 1000000000 bytes, and the image has 1610612736: nothing was written");
        let boot = udisks::Partition { name: "sdb1".into(), mounted: true, ..udisks::Partition::default() };
        let used = said(fits(&Disk { partitions: vec![boot], ..disk("sdb") }, 1));
        assert_eq!(used, "sdb1 is mounted: unmount it first. Nothing was written");

        let two = || vec![disk("sdb"), disk("sdc")];
        assert_eq!(chosen(two(), Some("/dev/sdc")).unwrap().name, "sdc");
        assert_eq!(chosen(vec![disk("sdb")], None).unwrap().name, "sdb");
        assert!(chosen(vec![], None).is_err() && chosen(two(), None).is_err());
        assert!(chosen(two(), Some("nvme0n1")).is_err());
        assert!(chosen(vec![disk("sdb")], Some("sdc")).is_err());
    }
}
