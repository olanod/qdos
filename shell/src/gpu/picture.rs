//! Apps' pictures: a frame that first shows one gives its file to a thread that reads them, one at a
//! time, and lays the pixels out for the GPU; and the frames after that copy those a part each, as
//! all at once would hold a frame up. Until it is there, what is in its place shows. It takes the
//! GPU's memory for as long as a view, or a frame that is being drawn, has it.

use std::{
    collections::{BTreeMap, VecDeque},
    fmt, mem,
    ops::Bound,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
    time::Instant,
};

use ash::vk;
use s4_conduit::{Bytes, VIEW_PIXELS, s4_protocol::PictureRef};

use super::{Staging, Texture, descriptor_set, staged, wait};
use crate::{Result, failed};

/// The most pixels that are kept of all views' pictures, 85 MiB with their smaller levels: as much as
/// four views have at most. One past them waits for room.
const MOST: u64 = 4 * VIEW_PIXELS;
/// The most bytes that a frame copies.
pub(super) const PART: u64 = 1 << 20;

// The conduit takes no more than the reader reads.
const _: () = assert!(s4_conduit::MAX_SIDE == pictures::MAX_SIDE && VIEW_PIXELS == pictures::MAX_PIXELS as u64);

/// A picture that an app sent.
pub struct Picture {
    pub of: PictureRef,
    state: Mutex<State>,
}

/// Where a picture is on its way from its file to the GPU.
enum State {
    /// No frame was to show it yet, or there was no room.
    Sent(Bytes),
    /// The reader is to read it, once it is its turn.
    Given(Bytes, Room),
    /// The reader has it.
    Reading,
    /// It could not be read.
    Refused,
    /// In an image of the GPU's, since it was read; and what is left to copy there, until it is there.
    Read(Image, Instant, Option<Staging>),
}

/// An image of the GPU's, as a fragment shader's descriptor set.
struct Image {
    texture: Texture,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    _room: Room,
}

impl Picture {
    /// The picture of the file `bytes`, of the hash in `of`. Its size is what the file says, whatever
    /// the document says; none if it says none.
    pub fn new(of: PictureRef, bytes: Bytes) -> Option<Picture> {
        let [width, height] = pictures::size(&bytes.0)?;
        Some(Picture { of: PictureRef { width, height, ..of }, state: Mutex::new(State::Sent(bytes)) })
    }

    /// Whether it is on its way: a frame that shows it has it read, or copies a part, or waits for it. So
    /// frames go on also while it waits for room, which only they give back.
    pub fn comes(&self) -> bool {
        matches!(*lock(&self.state), State::Sent(_) | State::Given(..) | State::Reading | State::Read(.., Some(_)))
    }

    /// The descriptor set that samples it, once it is there.
    pub(super) fn set(&self) -> Option<vk::DescriptorSet> {
        if let State::Read(image, _, None) = &*lock(&self.state) { Some(image.set) } else { None }
    }

    /// Whether it is there to be drawn.
    pub(crate) fn is_there(&self) -> bool {
        self.set().is_some()
    }

    /// Since when there is something to copy, if there is.
    pub(super) fn since(&self) -> Option<Instant> {
        if let State::Read(_, since, Some(_)) = &*lock(&self.state) { Some(*since) } else { None }
    }

    /// How many bytes its file has, until it is read.
    pub(crate) fn unread(&self) -> u64 {
        if let State::Sent(file) | State::Given(file, _) = &*lock(&self.state) { file.0.len() as u64 } else { 0 }
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. It has only once these are `submitted`.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) {
        if let State::Read(.., Some(left)) = &mut *lock(&self.state) {
            // SAFETY: as the caller ensures.
            unsafe { left.copy(commands, most) };
        }
    }

    /// Told that the commands which copy are submitted. What it was copied from, if that was the last of
    /// it: no longer to be used once they are done.
    pub(super) fn submitted(&self) -> Option<Staging> {
        let State::Read(.., left) = &mut *lock(&self.state) else { return None };
        left.take_if(Staging::submitted)
    }

    pub(crate) fn pixels(&self) -> u64 {
        u64::from(self.of.width) * u64::from(self.of.height)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: it is no longer in use: the last frame that used it is drawn (`Used`).
        unsafe { self.texture.device.destroy_descriptor_pool(self.pool, None) };
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Picture) -> bool {
        self.of == other.of
    }
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.of.fmt(f)
    }
}

/// What a picture takes of `MOST`, from when it is given to be read until this is dropped: at once if it
/// is refused.
struct Room {
    held: Arc<AtomicU64>,
    pixels: u64,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.held.fetch_sub(self.pixels, Ordering::Relaxed);
    }
}

/// What the reader's thread is given.
enum Given {
    /// A picture to read, on the panel of that place.
    Read(usize, Weak<Picture>),
    /// What no frame uses any more, to free: so much memory at once would hold a frame up.
    Done(Vec<Picture>, Vec<Staging>),
}

/// The thread that reads pictures, and frees them.
pub(super) struct Reader {
    give: Sender<Given>,
    /// The pixels of all that have room.
    held: Arc<AtomicU64>,
}

impl Reader {
    /// One for `device`, whose memory is `memory` and whose descriptor sets are of `layout`. It ends
    /// with this.
    pub fn new(
        device: Arc<ash::Device>,
        memory: vk::PhysicalDeviceMemoryProperties,
        layout: vk::DescriptorSetLayout,
    ) -> Result<Reader> {
        Reader::with(move |file, of, room| {
            let size = [of.width, of.height];
            let picture = pictures::read(&file.0, size)?;
            let levels: Vec<_> = picture.levels.iter().map(|level| level.as_flattened()).collect();
            // SAFETY: the device is valid for good, and the rest its.
            unsafe {
                let (texture, left) = staged(&device, &memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                let (pool, set) = descriptor_set(&device, layout, &[texture.view])?;
                Ok(State::Read(Image { texture, pool, set, _room: room }, Instant::now(), Some(left)))
            }
        })
    }

    /// One that has `read` read each.
    fn with(read: impl Fn(&Bytes, PictureRef, Room) -> Result<State> + Send + 'static) -> Result<Reader> {
        let (give, given) = mpsc::channel();
        let reads = move || {
            let mut turns = Turns::default();
            loop {
                while let Some(one) = if turns.is_empty() { given.recv().ok() } else { given.try_recv().ok() } {
                    match one {
                        Given::Read(panel, one) => turns.give(panel, one),
                        Given::Done(pictures, copied) => drop((pictures, copied)),
                    }
                }
                // None only once this ended.
                let Some(picture): Option<Weak<Picture>> = turns.next() else { return };
                // Unless its view went on without it.
                let Some(picture) = picture.upgrade() else { continue };
                let given = mem::replace(&mut *lock(&picture.state), State::Reading);
                let State::Given(file, room) = given else { continue };
                let read = read(&file, picture.of, room);
                let read = read.inspect_err(|e| eprintln!("An app's picture is not shown: {e}"));
                *lock(&picture.state) = read.unwrap_or(State::Refused);
            }
        };
        thread::Builder::new().name("pictures".into()).spawn(reads).map_err(failed("no thread to read pictures"))?;
        Ok(Reader { give, held: Arc::default() })
    }

    /// Has `picture`, on the panel of that place, read, if it was not given to it yet and there is room.
    pub fn read(&self, panel: usize, picture: &Arc<Picture>) {
        let mut state = lock(&picture.state);
        if let State::Sent(file) = &mut *state
            && self.held.load(Ordering::Relaxed) + picture.pixels() <= MOST
        {
            self.held.fetch_add(picture.pixels(), Ordering::Relaxed);
            let room = Room { held: self.held.clone(), pixels: picture.pixels() };
            *state = State::Given(Bytes(mem::take(&mut file.0)), room);
            // The thread ends only after this.
            let _ = self.give.send(Given::Read(panel, Arc::downgrade(picture)));
        }
    }
}

/// What waits, by its panel: one of each in turn, so that a panel with many keeps no other waiting for
/// more than one.
struct Turns<T> {
    waiting: BTreeMap<usize, VecDeque<T>>,
    last: usize,
}

impl<T> Default for Turns<T> {
    fn default() -> Self {
        Turns { waiting: BTreeMap::new(), last: 0 }
    }
}

impl<T> Turns<T> {
    fn give(&mut self, panel: usize, one: T) {
        self.waiting.entry(panel).or_default().push_back(one);
    }

    fn is_empty(&self) -> bool {
        self.waiting.values().all(VecDeque::is_empty)
    }

    fn next(&mut self) -> Option<T> {
        self.waiting.retain(|_, waiting| !waiting.is_empty());
        let after = (Bound::Excluded(self.last), Bound::Unbounded);
        self.last = *self.waiting.range(after).chain(&self.waiting).next()?.0;
        self.waiting.get_mut(&self.last)?.pop_front()
    }
}

/// What the last frame of a target used of pictures: kept until that is drawn.
pub(super) struct Used {
    pub device: Arc<ash::Device>,
    /// Signalled then.
    pub drawn: vk::Fence,
    pub pictures: Vec<Arc<Picture>>,
    /// Whether it copies a part of one.
    pub copies: bool,
    pub copied: Vec<Staging>,
}

impl Used {
    /// Lets go of it, as that is drawn: what nothing else uses, the thread of `reader` frees.
    pub fn done(&mut self, reader: &Reader) {
        let pictures: Vec<_> = self.pictures.drain(..).filter_map(Arc::into_inner).collect();
        let copied = mem::take(&mut self.copied);
        if !(pictures.is_empty() && copied.is_empty()) {
            // The thread ends only after this.
            let _ = reader.give.send(Given::Done(pictures, copied));
        }
    }
}

impl Drop for Used {
    fn drop(&mut self) {
        // SAFETY: both are valid for good.
        if unsafe { wait(&self.device, self.drawn) }.is_err() {
            // The GPU hangs, and may still use them.
            mem::forget((mem::take(&mut self.pictures), mem::take(&mut self.copied)));
        }
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of a panel with many and others with one, each has its turn after one of any other.
    #[test]
    fn each_panel_has_its_turn() {
        let mut turns = Turns::default();
        for (panel, one) in [(3, "a"), (3, "b"), (3, "c"), (0, "d"), (7, "e")] {
            turns.give(panel, one);
        }
        assert_eq!([(); 2].map(|()| turns.next()), [Some("a"), Some("e")]);
        turns.give(0, "f");
        assert_eq!([(); 5].map(|()| turns.next()), [Some("d"), Some("b"), Some("f"), Some("c"), None]);
        turns.give(3, "g");
        assert_eq!(turns.next(), Some("g"));
    }

    /// The largest picture there may be, as its file says, which is none otherwise.
    fn largest() -> Arc<Picture> {
        let side = VIEW_PIXELS.isqrt() as u32;
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
            &side.to_be_bytes(),
            &side.to_be_bytes(),
            &[8, 6, 0, 0, 0, 0, 0, 0, 0],
        ];
        let picture = Picture::new(PictureRef { digest: [7; 32], width: 1, height: 1 }, Bytes(png.concat())).unwrap();
        assert_eq!(picture.pixels(), VIEW_PIXELS);
        Arc::new(picture)
    }

    fn waits(picture: &Picture) -> bool {
        matches!(*lock(&picture.state), State::Sent(_))
    }

    /// One past what all views have waits, and frames go on for it; it is read once another went.
    #[test]
    fn a_picture_waits_for_room() {
        let (keep, kept) = mpsc::channel();
        let reader = Reader::with(move |_, _, room| {
            keep.send(room)?;
            Ok(State::Refused)
        });
        let reader = reader.unwrap();
        let pictures = [(); 5].map(|()| largest());
        pictures.iter().for_each(|picture| reader.read(0, picture));
        assert_eq!(pictures.each_ref().map(|picture| waits(picture)), [false, false, false, false, true]);
        assert!(pictures[4].comes());
        let mut rooms: Vec<_> = kept.iter().take(4).collect();
        reader.read(0, &pictures[4]);
        assert!(waits(&pictures[4]));
        rooms.pop();
        reader.read(0, &pictures[4]);
        assert!(!waits(&pictures[4]) && kept.recv().is_ok());
    }

    /// One that can't be read takes no room from others, though its page still names it.
    #[test]
    fn a_refused_picture_has_no_room() {
        let reader = Reader::with(|_, _, _| Err("no picture".into())).unwrap();
        let refused = [(); 4].map(|()| largest());
        refused.iter().for_each(|picture| reader.read(0, picture));
        while refused.iter().any(|picture| picture.comes()) {
            thread::yield_now();
        }
        assert!(refused.iter().all(|picture| picture.unread() == 0));
        let next = largest();
        assert!(next.unread() > 0);
        reader.read(1, &next);
        assert!(!waits(&next));
    }
}
