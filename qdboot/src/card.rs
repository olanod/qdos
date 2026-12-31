//! An image written to a card, which keeps its `data` if that begins where the image has it.
//! The card is any disk that can be taken out of this PC, or a file in its place.
//!
//! On a card that is larger than the image, `models` lies at the card's end, and `data` has all
//! that is between. The image stays small, and `data` never moves.

use crate::image::{
    DISK_SIZE, MODELS_SIZE, SECTOR, TABLE_END,
    gpt::{last_usable, refit},
};
use color_eyre::eyre::{Report, Result, eyre};
use gpt::Partition;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    mem,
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
/// What `models` starts at a multiple of.
const ALIGNED: u64 = 1 << 20;

/// How much of the end of a card of `size` bytes is for `models`, whether the image has some or
/// not, as `data` can't be made smaller for them later. So on any but a small card (one sold as
/// 8 GB has a little less) they have room to grow.
fn for_models(size: u64) -> u64 {
    if size >= 7 << 30 { 2 << 30 } else { MODELS_SIZE }
}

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
    let size = asked_of.0;
    let mut image = Fitted::new(image, card, size, for_models(size), empty)?;
    let keep = image.fate == Fate::Kept;
    let answer = ask(&told(disk, image.fate))?;
    if !agreed(&answer, &disk.name, keep) {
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
    let written = write(&mut image, card, keep, &mut progress);
    println!();
    let written = written.map_err(|e| {
        let data = if keep { " Its `data` is as it was." } else { "" };
        eyre!("{e}\n{} is written only in part and doesn't start: write it again.{data}", disk.name)
    })?;
    println!("{} holds the image: {} differed and were written, and all was read back.", disk.name, bytes(written));
    let data = bytes(image.data.end - image.data.start);
    println!("Its `data` has {data} of the card, which the system uses from its next start.");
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
fn told(disk: &Disk, fate: Fate) -> String {
    let mut text = title(disk) + "\n";
    for udisks::Partition { name, size, label, .. } in &disk.partitions {
        text += &format!("  {name:<12} {:>9}  {}\n", bytes(*size), label.escape_debug());
    }
    if disk.partitions.is_empty() {
        text += "  no partitions\n";
    }
    if fate == Fate::Kept {
        return text + "Its `data` is kept, and all else written anew. Go on? [y/N] ";
    }
    if fate == Fate::TooLarge {
        text += "Its `data` is larger than this image leaves room for. ";
    }
    text + &format!("Nothing on it is kept: all its files are lost. Type {} to go on: ", disk.name)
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

/// What becomes of a card's `data` when an image is written to it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Kept,
    /// Lost, as it reaches into what comes after it.
    TooLarge,
    Lost,
}

/// An image laid out for a card.
struct Fitted<I> {
    image: I,
    /// The image's partitions, where it has them.
    partitions: Vec<Partition>,
    /// The tables that the card starts and ends with.
    front: Vec<u8>,
    back: Vec<u8>,
    /// The card's size, in whole sectors.
    size: u64,
    /// Where `data` lies on the card, and to where the image has something for it.
    data: Range<u64>,
    fresh: u64,
    /// Where the image's `models` go on the card, if it has some, and from where in the image.
    models: Option<(Range<u64>, u64)>,
    fate: Fate,
}

impl<I: Read + Seek> Fitted<I> {
    /// `image` for a `card` of `size` bytes, the last `for_models` of them for `models`. If that
    /// leaves less for `data` than the image has, all lies as in the image.
    ///
    /// The card's `data` can stay if it begins where the image has it and doesn't reach into what
    /// is after it, and if the card has no partition that the image doesn't have, except `models`.
    /// If it is to be `empty`, where it ended doesn't matter either.
    fn new(mut image: I, card: &mut (impl Read + Seek), size: u64, for_models: u64, empty: bool) -> Result<Self> {
        let size = size / SECTOR * SECTOR;
        let sectors = image.seek(SeekFrom::End(0))? / SECTOR;
        let partitions = gpt::partitions(&mut image, &[]).unwrap_or_default();
        let place = |name| {
            let found = partitions.iter().find(|partition| partition.name == name);
            let found = found.filter(|partition| partition.first <= partition.last && partition.last < sectors);
            found.map(|Partition { first, last, .. }| first * SECTOR..(last + 1) * SECTOR)
        };
        let mut data = place("data").ok_or_else(|| eyre!("this is no image of qdboot's: it has no `data`"))?;
        let (fresh, models) = (data.end, place("models"));
        let table = size - (last_usable(size) + 1) * SECTOR;
        let needed = models.as_ref().map_or(0, |models| models.end - models.start) + table;
        // Half a step is spare, for a reader that later says the card is some sectors smaller.
        let mut at = size.saturating_sub(for_models.max(needed) + ALIGNED / 2) / ALIGNED * ALIGNED;
        // `data` that has grown stays as it is if the models fit after it.
        let stays = if empty { None } else { data_to_keep(&partitions, card, size) };
        if let Some(end) = stays.map(|end| end.next_multiple_of(ALIGNED)).filter(|end| end + needed <= size) {
            at = at.max(end);
        }
        let mut placed = Vec::new();
        let models = if at < fresh {
            models.map(|models| (models.clone(), models.start))
        } else {
            data.end = at;
            placed.push(("data", data.start / SECTOR, data.end / SECTOR - 1));
            placed.push(("models", at / SECTOR, last_usable(size)));
            models.map(|models| (at..at + models.end - models.start, models.start))
        };
        let [front, back] = refit(&read(&mut image, &(0..TABLE_END))?, size, &placed);
        let fate = match stays {
            Some(end) if end <= data.end => Fate::Kept,
            Some(_) => Fate::TooLarge,
            None => Fate::Lost,
        };
        Ok(Self { image, partitions, front, back, size, data, fresh, models, fate })
    }

    /// The first block of `boot`.
    fn boot(&self) -> Result<Range<u64>> {
        let boot = self.partitions.iter().find(|partition| partition.name == "boot");
        let boot = boot.ok_or_else(|| eyre!("this is no image of qdboot's: it has no `boot`"))?.first * SECTOR;
        Ok(boot..boot + 4096)
    }

    /// The table at the card's end.
    fn backup(&self) -> Range<u64> {
        self.size - self.back.len() as u64..self.size
    }

    /// All that the card gets, by where it lies there: without what `data` has if that is kept,
    /// and in no case what lies between the image's part of `data` and the next partition.
    fn parts(&self, keep: bool) -> Vec<Range<u64>> {
        let models = self.models.as_ref().map(|(models, _)| models.clone());
        let front = 0..if keep { self.data.start } else { self.fresh };
        [Some(front), models, Some(self.backup())].into_iter().flatten().collect()
    }

    /// What the card gets at `part`, which lies in one of the [`parts`](Self::parts).
    fn read(&mut self, part: &Range<u64>) -> io::Result<Vec<u8>> {
        let backup = self.backup();
        if part.start >= backup.start {
            return Ok(self.back[(part.start - backup.start) as usize..][..(part.end - part.start) as usize].to_vec());
        }
        let from = match &self.models {
            Some((models, from)) if part.start >= models.start => part.start - models.start + from,
            _ => part.start,
        };
        let mut bytes = read(&mut self.image, &(from..from + part.end - part.start))?;
        if let Some(front) = self.front.get(part.start as usize..) {
            let len = front.len().min(bytes.len());
            bytes[..len].copy_from_slice(&front[..len]);
        }
        Ok(bytes)
    }
}

/// Where the `data` of a `card` of `size` bytes ends, if it begins where the `image` has it, and
/// the card has no partition that the image doesn't have, except `models`.
fn data_to_keep(image: &[Partition], card: &mut (impl Read + Seek), size: u64) -> Option<u64> {
    let mut card = gpt::partitions(card, &backups(size))?;
    let data = card.iter_mut().find(|partition| partition.name == "data")?;
    let ours = image.iter().find(|partition| partition.name == "data")?;
    let last = mem::replace(&mut data.last, ours.last);
    let is_known = |partition: &Partition| partition.name == "models" || image.contains(partition);
    let is_on_the_card = (ours.first..size / SECTOR).contains(&last);
    (is_on_the_card && card.iter().all(is_known)).then(|| (last + 1) * SECTOR)
}

/// Writes `image` to the `card` that it is laid out for, except its `data` if the card is to
/// `keep` that, and reads it back. Gives how many bytes were written: what the card holds already
/// isn't.
///
/// Wherever it is cut short, the next run knows what to do with the card, and the card
/// doesn't start in between: what it can't start without is wiped first, and written last,
/// once all else is read back. For one that keeps its `data` that is the first block of
/// `boot`, without which U-Boot finds no filesystem; its new table follows the wipe, the copy
/// before the primary, so one of the two is always whole. For any other it is the table: until
/// that is there, there is no `data` to keep.
fn write(
    image: &mut Fitted<impl Read + Seek>,
    card: &mut (impl Read + Write + Seek),
    keep: bool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<u64> {
    let table = 0..TABLE_END;
    let (last, first) = if keep { (image.boot()?, vec![image.backup(), table]) } else { (table, vec![]) };
    card.seek(SeekFrom::Start(last.start))?;
    card.write_all(&vec![0; (last.end - last.start) as usize])?;
    card.flush()?;

    let mut written = 0;
    for part in first {
        written += copy(image, card, part)?;
        card.flush()?;
    }
    let rest = pieces(image.parts(keep), &last);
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
fn check(image: &mut Fitted<impl Read + Seek>, card: &mut (impl Read + Seek), part: &Range<u64>) -> Result<()> {
    if image.read(part)? != read(card, part)? {
        return Err(eyre!("what was read back at byte {} isn't what was written: the card may be broken", part.start));
    }
    Ok(())
}

/// `parts` without `last`, which lies in one of them, in pieces.
fn pieces(parts: Vec<Range<u64>>, last: &Range<u64>) -> Vec<Range<u64>> {
    let parts = parts.into_iter().flat_map(|part| match part.contains(&last.start) {
        true => [part.start..last.start, last.end..part.end],
        false => [part, 0..0],
    });
    parts.flat_map(|part| part.clone().step_by(PIECE).map(move |at| at..part.end.min(at + PIECE as u64))).collect()
}

/// Writes `part` of the image to the card if it differs there, and gives how much it wrote.
fn copy(
    image: &mut Fitted<impl Read + Seek>,
    card: &mut (impl Read + Write + Seek),
    part: Range<u64>,
) -> io::Result<u64> {
    let new = image.read(&part)?;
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
    /// A card, how much of its end is for `models`, and where that begins: `data` has all before.
    const CARD: u64 = 10 * MIB;
    const FOR_MODELS: u64 = 2 * MIB;
    const MODELS: u64 = 7 * MIB;

    /// An image as qdboot lays one out, only small, every byte outside its tables made of `seed`.
    fn image(size: u64, seed: u64) -> Vec<u8> {
        image_of(DATA.end, size, seed)
    }

    /// The same with `data` up to `end`, and then `models` if there is room.
    fn image_of(end: u64, size: u64, seed: u64) -> Vec<u8> {
        let byte = |i: u64| ((i + seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8;
        let mut bytes: Vec<u8> = (0..size).map(byte).collect();
        let part = |name, kind, bytes: Range<u64>| {
            let (first, last) = (bytes.start / SECTOR, bytes.end / SECTOR - 1);
            New { name, kind, first, last }
        };
        let mut parts = vec![part("boot", BASIC_DATA, MIB..2 * MIB), part("slot-a", BASIC_DATA, 2 * MIB..3 * MIB)];
        parts.push(part("data", LINUX, DATA.start..end));
        if end < (last_usable(size) + 1) * SECTOR {
            parts.push(part("models", BASIC_DATA, end.next_multiple_of(MIB)..(last_usable(size) + 1) * SECTOR));
        }
        write_table(&mut Cursor::new(&mut bytes), size, &parts).unwrap();
        bytes
    }

    /// A card as an earlier qdboot left it, which wrote `image` as it is, the table too.
    fn card(image: &[u8]) -> Vec<u8> {
        [image, &vec![0x11; CARD as usize - image.len()]].concat()
    }

    /// A card that `image` was written to.
    fn fitted_card(image: &[u8]) -> Vec<u8> {
        let mut card = vec![0x11; CARD as usize];
        write_until(image, &mut card, false, usize::MAX).unwrap();
        card
    }

    fn fitted<'a>(image: &'a [u8], card: &[u8]) -> Fitted<Cursor<&'a [u8]>> {
        Fitted::new(Cursor::new(image), &mut Cursor::new(card), card.len() as u64, FOR_MODELS, false).unwrap()
    }

    fn fate(image: &[u8], card: &[u8]) -> Fate {
        fitted(image, card).fate
    }

    fn keeps(image: &[u8], card: &[u8]) -> bool {
        fate(image, card) == Fate::Kept
    }

    fn at(range: Range<u64>) -> Range<usize> {
        range.start as usize..range.end as usize
    }

    /// Writes `image` to `card` until `left` writes are done: the start of the next one arrives.
    fn write_until(image: &[u8], card: &mut Vec<u8>, keep: bool, left: usize) -> Result<u64> {
        write(&mut fitted(image, card), &mut Pulled { left, ..pulled(card) }, keep, &mut |_, _| ())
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
                // Of a table that is its header, but not the entries it is the sum of.
                self.card.write_all(&buf[..buf.len().min(1024)])?;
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

    /// The card is `image`, laid out for it: both its tables have `data` up to `models`, which are
    /// at its end. `data` is still that of the card `was`.
    fn is_written(card: &[u8], image: &[u8], was: &[u8], why: &str) {
        let mut parts = gpt::partitions(Cursor::new(image), &[]).unwrap();
        for part in &mut parts {
            match &*part.name {
                "data" => part.last = MODELS / SECTOR - 1,
                "models" => (part.first, part.last) = (MODELS / SECTOR, last_usable(CARD)),
                _ => {}
            }
        }
        assert_eq!(gpt::partitions(Cursor::new(card), &[]).as_ref(), Some(&parts), "{why}");
        let mut second = card.to_vec();
        second[512..1024].fill(0);
        assert_eq!(gpt::partitions(Cursor::new(&second), &[CARD / SECTOR - 1]), Some(parts), "{why}: the second table");
        assert!(card[at(TABLE_END..DATA.start)] == image[at(TABLE_END..DATA.start)], "{why}: before `data`");
        assert!(card[at(DATA)] == was[at(DATA)], "{why}: `data`");
        if image.len() as u64 == SIZES[1] {
            let models = (last_usable(SIZES[1]) + 1) * SECTOR - SIZES[0];
            assert!(card[at(MODELS..MODELS + models)] == image[at(SIZES[0]..SIZES[0] + models)], "{why}: `models`");
        }
    }

    /// Cut short at any write and written again, a card laid out as the image is, or for its own
    /// size, without models or with them, keeps its `data` at every step, whichever image it gets.
    #[test]
    fn a_card_keeps_its_data_wherever_a_write_is_cut_short() {
        let each = [(0, 1), (1, 1), (1, 0), (0, 0)].into_iter();
        for ((old, new), is_fitted) in each.flat_map(|sizes| [(sizes, false), (sizes, true)]) {
            let (old, new) = (image(SIZES[old], 1), image(SIZES[new], 2));
            // All that `data` can have files in.
            let (was, data) = if is_fitted { (fitted_card(&old), DATA.start..MODELS) } else { (card(&old), DATA) };
            let mut writes = 0;
            loop {
                let why = format!("{} to {} bytes, fitted {is_fitted}, cut at write {writes}", old.len(), new.len());
                let mut card = was.clone();
                assert!(keeps(&new, &card), "{why}");
                let done = write_until(&new, &mut card, true, writes);
                assert!(card[at(data.clone())] == was[at(data.clone())], "{why}: `data` after the cut");
                if let Err(e) = &done {
                    assert_eq!(e.to_string(), "the card is gone");
                    // With the first sector of `boot` it starts. The old one is there only while
                    // nothing was written, and the new one once all but its block was.
                    let boot = |disk: &[u8]| disk[MIB as usize..][..512].to_vec();
                    assert!(boot(&card) != boot(&old), "{why}: it starts as it did");
                    if boot(&card) == boot(&new) {
                        let mut whole = card.clone();
                        whole[at(MIB..MIB + 4096)].copy_from_slice(&new[at(MIB..MIB + 4096)]);
                        is_written(&whole, &new, &was, &format!("{why}: it starts"));
                    }
                }
                assert!(keeps(&new, &card), "{why}: after the cut");
                write_until(&new, &mut card, true, usize::MAX).unwrap();
                is_written(&card, &new, &was, &why);
                assert!(card[at(data.clone())] == was[at(data.clone())], "{why}: `data` after all");
                if done.is_ok() {
                    break;
                }
                writes += 1;
            }
            assert!(writes > 5, "{writes} writes");
        }
    }

    /// `data` that has all of its card is kept whole, whatever image comes next. A filesystem that is larger than its
    /// partition can't be mounted, so an image that leaves less for it keeps nothing.
    #[test]
    fn data_that_has_grown_is_never_made_smaller() {
        let first = image(7 * MIB, 1);
        let was = fitted_card(&first);
        let mut card = was.clone();
        for (next, why) in [
            (first, "the same again"),
            (image(SIZES[0], 2), "without models"),
            (image(SIZES[1], 3), "with larger models"),
            (image_of(5 * MIB, SIZES[0], 4), "with less `data`"),
        ] {
            assert!(keeps(&next, &card), "{why}");
            write_until(&next, &mut card, true, usize::MAX).unwrap();
            is_written(&card, &next, &was, why);
            assert!(card[at(DATA.start..MODELS)] == was[at(DATA.start..MODELS)], "{why}");
        }
        assert_eq!(fate(&image(CARD, 5), &card), Fate::TooLarge, "models that need more than their space");
    }

    /// A card that loses all is not taken for one with `data` to keep until it has the image's
    /// whole, though it was laid out as the image is before (`--empty`).
    #[test]
    fn an_emptied_card_has_no_data_until_it_is_whole() {
        let (old, new) = (image(SIZES[1], 1), image(SIZES[1], 2));
        for was in [card(&old), fitted_card(&old)] {
            for writes in 0.. {
                let mut card = was.clone();
                let done = write_until(&new, &mut card, false, writes);
                if keeps(&new, &card) && writes > 0 {
                    assert!(card[at(DATA)] == new[at(DATA)], "cut at write {writes}");
                }
                if done.is_ok() {
                    is_written(&card, &new, &new, "emptied");
                    break;
                }
            }
        }
    }

    /// A card that doesn't keep what is written doesn't start, nor has it a table if it lost all.
    #[test]
    fn a_broken_card_does_not_start() {
        let (old, new) = (image(SIZES[0], 1), image(SIZES[1], 2));
        let at = 5 * MIB as usize / 2;
        for (keep, wiped) in [(true, MIB as usize), (false, 0)] {
            let mut card = card(&old);
            let mut image = fitted(&new, &card);
            let mut broken = Pulled { broken: Some((at, !new[at])), ..pulled(&mut card) };
            let error = write(&mut image, &mut broken, keep, &mut |_, _| ()).unwrap_err().to_string();
            assert!(error.starts_with("what was read back"), "{error}");
            assert!(card[wiped..][..512].iter().all(|&byte| byte == 0));
        }
    }

    /// `models` lie at the end of a card, and the space for them is left to them if the image has
    /// none. A card without room for that is laid out as the image.
    #[test]
    fn data_has_what_the_models_leave_of_the_card() {
        for (models, size, data, at) in [
            (true, CARD, MODELS, MODELS),
            (false, CARD, MODELS, 0),
            (true, CARD - SECTOR, MODELS, MODELS),
            (true, CARD + SECTOR, MODELS, MODELS),
            (true, CARD + 700, MODELS, MODELS),
            (true, SIZES[1], DATA.end, SIZES[0]),
            (false, SIZES[1] - 1, DATA.end, 0),
            (false, SIZES[0], DATA.end, 0),
        ] {
            let image = image(SIZES[usize::from(models)], 1);
            let fitted = fitted(&image, &vec![0; size as usize]);
            assert_eq!(fitted.data, DATA.start..data, "{size}, models: {models}");
            assert_eq!(fitted.models.map_or(0, |(models, _)| models.start), at, "{size}, models: {models}");
        }
        // As cards sold as 4, 8, 16 and 256 GB are.
        let sizes = [3_965_190_144, 7_948_206_080, 15_836_643_328, 249_314_672_640];
        assert_eq!(sizes.map(for_models), [MODELS_SIZE, 2 << 30, 2 << 30, 2 << 30]);
    }

    /// Another tool can have made `data` so large that `models` have next to no room. It stays so
    /// while it is kept, but not on a card that is emptied.
    #[test]
    fn an_emptied_card_has_room_for_models_again() {
        let image = image(SIZES[0], 1);
        let mut card = card(&image);
        let data = New { name: "data", kind: LINUX, first: DATA.start / SECTOR, last: (CARD - MIB) / SECTOR - 1 };
        write_table(&mut Cursor::new(&mut card), CARD, &[data]).unwrap();
        let fitted = |empty| Fitted::new(Cursor::new(&image), &mut Cursor::new(&card), CARD, FOR_MODELS, empty);
        let [kept, emptied] = [false, true].map(|empty| fitted(empty).unwrap());
        assert_eq!((kept.fate, kept.data.end), (Fate::Kept, CARD - MIB));
        assert_eq!((emptied.fate, emptied.data.end), (Fate::Lost, MODELS));
    }

    /// A reader can say that a card is a sector smaller or larger than another one did.
    #[test]
    fn data_that_has_grown_stays_in_another_reader() {
        let image = image(SIZES[1], 1);
        for size in [3_965_190_144, 7_948_206_080, 15_836_643_328, 249_314_672_640] {
            let fitted = |card: &[u8], size| {
                Fitted::new(Cursor::new(&image), &mut Cursor::new(card), size, for_models(size), false).unwrap()
            };
            let first = fitted(&[], size);
            assert!((last_usable(size) + 1) * SECTOR - first.data.end >= for_models(size), "{size}");
            for other in [size - SECTOR, size + SECTOR] {
                let again = fitted(&first.front, other);
                assert_eq!((again.fate, again.data), (Fate::Kept, first.data.clone()), "{size}, {other}");
            }
        }
    }

    /// Little waits in memory, so that the progress is the card's.
    #[test]
    fn what_is_written_is_soon_on_the_card() {
        let size = 3 * UNFLUSHED;
        let new = image_of((last_usable(size) + 1) * SECTOR, size, 1);
        let mut card = vec![0; new.len()];
        let mut image = fitted(&new, &card);
        let mut slow = pulled(&mut card);
        write(&mut image, &mut slow, false, &mut |_, _| ()).unwrap();
        assert!(slow.most <= UNFLUSHED as usize + PIECE, "{} bytes", slow.most);
        assert!(card == new);
    }

    /// What the card holds already is not written again: neither the models nor, the second
    /// time, more than the block that is wiped first.
    #[test]
    fn only_what_differs_is_written() {
        let (old, mut new) = (image(SIZES[1], 1), image(SIZES[1], 2));
        let models = at(SIZES[0]..(last_usable(SIZES[1]) + 1) * SECTOR);
        new[models.clone()].copy_from_slice(&old[models]);
        let mut card = fitted_card(&old);
        let written = write_until(&new, &mut card, true, usize::MAX).unwrap();
        assert!((2 * MIB..3 * MIB + 40_000).contains(&written), "{written} bytes");
        is_written(&card, &new, &old, "written");
        assert_eq!(write_until(&new, &mut card, true, usize::MAX).unwrap(), 4096);
        is_written(&card, &new, &old, "written twice");
    }

    #[test]
    fn a_card_that_keeps_nothing_is_told_from_one_that_does() {
        let new = image(SIZES[1], 2);
        let known = card(&image(SIZES[0], 1));
        assert!(keeps(&new, &known) && keeps(&new, &fitted_card(&new)));
        let mut later = known.clone();
        later[450] = 0x0C;
        assert!(!keeps(&new, &later), "partitioned for a camera since");
        later[512] = 0;
        assert!(!keeps(&new, &later), "and its first table gone");
        assert!(!keeps(&new, &vec![0; CARD as usize]), "blank");
        let data_of = |kind, first, end| New { name: "data", kind, first, last: end / SECTOR - 1 };
        let first = DATA.start / SECTOR;
        let (moved, other) = (data_of(LINUX, first + 1, DATA.end), data_of(BASIC_DATA, first, DATA.end));
        let most = CARD - FOR_MODELS;
        let (whole, too_large) = (data_of(LINUX, first, most), data_of(LINUX, first, most + SECTOR));
        let data = || data_of(LINUX, first, DATA.end);
        let photos = New { name: "photos", kind: LINUX, first: CARD / SECTOR - 99, last: CARD / SECTOR - 50 };
        for (parts, expected) in [
            (vec![data()], Fate::Kept),
            (vec![whole], Fate::Kept),
            (vec![too_large], Fate::TooLarge),
            (vec![moved], Fate::Lost),
            (vec![other], Fate::Lost),
            (vec![data(), photos], Fate::Lost),
            (vec![New { last: CARD / SECTOR, ..data() }], Fate::Lost),
            (vec![New { last: u64::MAX, ..data() }], Fate::Lost),
            (vec![New { last: first - 1, ..data() }], Fate::Lost),
        ] {
            let mut partitioned = known.clone();
            write_table(&mut Cursor::new(&mut partitioned), CARD, &parts).unwrap();
            assert_eq!(fate(&new, &partitioned), expected);
        }
        let none = Fitted::new(Cursor::new(&[0; 4096]), &mut Cursor::new(&known), CARD, FOR_MODELS, false);
        assert!(none.is_err(), "no image");
    }

    #[test]
    fn a_card_that_loses_all_is_named_to_go_on() {
        let boot = udisks::Partition { name: "sdb1".into(), size: 67_108_864, label: "boot".into(), mounted: false };
        let sdb = Disk { name: "sdb".into(), model: "A reader".into(), size: 15_938_355_200, partitions: vec![boot] };
        let text = "sdb, 15.9 GB, A reader\n  sdb1             68 MB  boot\n";
        let kept = "Its `data` is kept, and all else written anew. Go on? [y/N] ";
        assert_eq!(told(&sdb, Fate::Kept), format!("{text}{kept}"));
        let lost = "Nothing on it is kept: all its files are lost. Type sdb to go on: ";
        assert_eq!(told(&sdb, Fate::Lost), format!("{text}{lost}"));
        let why = "Its `data` is larger than this image leaves room for. ";
        assert_eq!(told(&sdb, Fate::TooLarge), format!("{text}{why}{lost}"));
        let sly = Disk { model: "A\x1b[2Jreader".into(), partitions: vec![], ..sdb };
        assert!(told(&sly, Fate::Lost).starts_with("sdb, 15.9 GB, A\\u{1b}[2Jreader\n  no partitions\n"));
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
        for (first, then, answer) in [(&ours, &theirs, "y\n"), (&blank(CARD), &blank(CARD + MIB), "sdb\n")] {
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
            assert!(reader.borrow().get_ref()[at(TABLE_END..DATA.start)] == new[at(TABLE_END..DATA.start)]);
        }
    }

    /// Two blank cards look the same: only the number that Linux gives them tells them apart, and
    /// a disk whose number can't be read any more is refused too. A file has none.
    #[test]
    fn a_card_like_the_one_asked_about_is_told_by_its_number() {
        let (new, blank) = (image(SIZES[1], 1), vec![0; CARD as usize]);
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
