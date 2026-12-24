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
        mpsc::{self, Sender},
    },
    thread,
    time::Instant,
};

use ash::vk;
use s4_conduit::{Bytes, VIEW_PIXELS, s4_protocol::PictureRef};

use super::{Images, Staging, World, images, staged, wait};
use crate::{
    Result, failed,
    rare::{self, Rare},
};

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
    /// No frame was to show it yet.
    Sent(Bytes),
    /// The reader is to read it, once it is its turn, and then has the file.
    Given(Bytes),
    /// It could not be read.
    Refused,
    /// In an image of the GPU's, since it was read; and what is left to copy there, until it is there.
    Read { image: Images, since: Instant, left: Option<Staging> },
}

impl Picture {
    /// The picture of the file `bytes`, of the hash in `of`. Its size is what the file says, whatever
    /// the document says; none if it says none.
    pub fn new(of: PictureRef, bytes: Bytes) -> Option<Picture> {
        let [width, height] = pictures::size(&bytes.0)?;
        Some(Picture { of: PictureRef { width, height, ..of }, state: Mutex::new(State::Sent(bytes)) })
    }

    /// Whether it is on its way: a frame that shows it has it read, or copies a part, or waits for it.
    pub fn comes(&self) -> bool {
        matches!(*lock(&self.state), State::Sent(_) | State::Given(_) | State::Read { left: Some(_), .. })
    }

    /// The descriptor set that samples it, once it is there.
    pub(super) fn set(&self) -> Option<vk::DescriptorSet> {
        if let State::Read { image, left: None, .. } = &*lock(&self.state) { Some(image.set) } else { None }
    }

    /// Whether it is there to be drawn.
    pub(crate) fn is_there(&self) -> bool {
        self.set().is_some()
    }

    /// Since when there is something to copy, if there is.
    pub(super) fn since(&self) -> Option<Instant> {
        if let State::Read { since, left: Some(_), .. } = &*lock(&self.state) { Some(*since) } else { None }
    }

    /// How many bytes its file has, until it is read.
    pub(crate) fn unread(&self) -> u64 {
        if let State::Sent(file) | State::Given(file) = &*lock(&self.state) { file.0.len() as u64 } else { 0 }
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. It is copied only once these are `submitted`.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) {
        if let State::Read { left: Some(left), .. } = &mut *lock(&self.state) {
            // SAFETY: as the caller ensures.
            unsafe { left.copy(commands, most) };
        }
    }

    /// Told that the commands which copy are submitted. What it was copied from, if that was the last of
    /// it: no longer to be used once they are done.
    pub(super) fn submitted(&self) -> Option<Staging> {
        let State::Read { left, .. } = &mut *lock(&self.state) else { return None };
        left.take_if(Staging::submitted)
    }

    /// How many pixels it has.
    pub(crate) fn pixels(&self) -> u64 {
        u64::from(self.of.width) * u64::from(self.of.height)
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

/// What the reader's thread is asked.
enum Asked {
    /// To read a picture, on the panel of that place.
    Read(usize, Weak<Picture>),
    /// To free what no frame uses any more: so much memory at once would hold a frame up.
    Free(Box<dyn Send>),
}

/// The thread that reads pictures, and frees them. It frees all that is done with before it reads the
/// next: however fast views exchange theirs, no more is there beside what they have than their last
/// frames used, which go on while one is read.
pub(super) struct Reader {
    ask: Sender<Asked>,
}

impl Reader {
    /// One for `device`, whose memory is `memory` and whose descriptor sets are of `layout`. It ends
    /// with this.
    pub fn new(
        device: Arc<ash::Device>,
        memory: vk::PhysicalDeviceMemoryProperties,
        layout: vk::DescriptorSetLayout,
    ) -> Result<Reader> {
        let read = move |file: &[u8], of: PictureRef| {
            let size = [of.width, of.height];
            let picture = pictures::read(file, size)?;
            let levels: Vec<_> = picture.levels.iter().map(|level| level.as_flattened()).collect();
            // SAFETY: the device is valid for good, and the rest its.
            unsafe {
                let (texture, left) = staged(&device, &memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                let image = images(&device, layout, vec![texture])?;
                Ok(State::Read { image, since: Instant::now(), left: Some(left) })
            }
        };
        Reader::with(read, |line| eprintln!("{line}"))
    }

    /// One that has `read` read each, and `writes` the log's lines.
    fn with(
        read: impl Fn(&[u8], PictureRef) -> Result<State> + Send + 'static,
        writes: impl Fn(String) + Send + 'static,
    ) -> Result<Reader> {
        let (ask, asked) = mpsc::channel();
        let reads = move || {
            let (mut turns, mut log) = (Turns::<Weak<Picture>>::default(), Rare::default());
            loop {
                let now = Instant::now();
                log.due(now).into_iter().for_each(&writes);
                let first = if turns.is_empty() { rare::next(&asked, log.after(now)) } else { Ok(None) };
                let Ok(first) = first else { return };
                for one in first.into_iter().chain(asked.try_iter()) {
                    match one {
                        Asked::Read(panel, one) => turns.give(panel, one),
                        Asked::Free(done) => drop(done),
                    }
                }
                let Some(picture) = turns.next() else { continue };
                // Unless its view went on without it.
                let Some(picture) = picture.upgrade() else { continue };
                let file = match &mut *lock(&picture.state) {
                    State::Given(Bytes(file)) => mem::take(file),
                    _ => continue,
                };
                let read = read(&file, picture.of)
                    .inspect_err(|e| log.happened(format!("An app's picture is not shown: {e}")));
                *lock(&picture.state) = read.unwrap_or(State::Refused);
            }
        };
        thread::Builder::new().name("pictures".into()).spawn(reads).map_err(failed("no thread to read pictures"))?;
        Ok(Reader { ask })
    }

    /// Has `picture`, on the panel of that place, read, if it was not given to it yet.
    pub fn read(&self, panel: usize, picture: &Arc<Picture>) {
        let mut state = lock(&picture.state);
        if let State::Sent(file) = &mut *state {
            *state = State::Given(Bytes(mem::take(&mut file.0)));
            // The thread ends only after this.
            let _ = self.ask.send(Asked::Read(panel, Arc::downgrade(picture)));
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

/// What the last frame of a target used of pictures, and the world: kept until that is drawn.
pub(super) struct Used {
    pub device: Arc<ash::Device>,
    /// Signalled then.
    pub drawn: vk::Fence,
    pub pictures: Vec<Arc<Picture>>,
    pub world: Option<Arc<World>>,
    /// Whether it copies a part of any.
    pub copies: bool,
    pub copied: Vec<Staging>,
}

impl Used {
    /// Lets go of it, as that is drawn: what nothing else uses, the thread of `reader` frees.
    pub fn done(&mut self, reader: &Reader) {
        let pictures: Vec<_> = self.pictures.drain(..).filter_map(Arc::into_inner).collect();
        let (world, copied) = (self.world.take().and_then(Arc::into_inner), mem::take(&mut self.copied));
        if !(pictures.is_empty() && world.is_none() && copied.is_empty()) {
            // The thread ends only after this.
            let _ = reader.ask.send(Asked::Free(Box::new((pictures, world, copied))));
        }
    }
}

impl Drop for Used {
    fn drop(&mut self) {
        // SAFETY: both are valid for good.
        if unsafe { wait(&self.device, self.drawn) }.is_err() {
            // The GPU hangs, and may still use them.
            mem::forget((mem::take(&mut self.pictures), self.world.take(), mem::take(&mut self.copied)));
        }
    }
}

pub(super) fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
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

    /// The picture that a file says is as large as it gets, which is none otherwise.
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

    /// What no frame uses is freed before the next picture is read, however many wait; and one that can't
    /// be read doesn't come, and nothing of its file is kept.
    #[test]
    fn what_is_done_with_goes_before_the_next_is_read() {
        /// Says when it is dropped.
        struct Old(Sender<&'static str>);

        impl Drop for Old {
            fn drop(&mut self) {
                self.0.send("freed").unwrap();
            }
        }

        let ((say, said), (go, goes)) = (mpsc::channel(), mpsc::channel());
        let old = Old(say.clone());
        let read = move |_: &[u8], _| {
            say.send("read")?;
            goes.recv()?;
            Err("no picture".into())
        };
        let reader = Reader::with(read, |_| {}).unwrap();
        let pictures = [(); 3].map(|()| largest());
        pictures.iter().for_each(|picture| reader.read(0, picture));
        assert_eq!(said.recv(), Ok("read"));
        reader.ask.send(Asked::Free(Box::new(old))).unwrap();
        pictures.iter().for_each(|_| go.send(()).unwrap());
        assert_eq!([(); 3].map(|()| said.recv().unwrap()), ["freed", "read", "read"]);
        while pictures.iter().any(|picture| picture.comes()) {
            thread::yield_now();
        }
        assert!(pictures.iter().all(|picture| picture.unread() == 0 && !picture.is_there()));
    }

    /// However many pictures can't be read, few lines say so.
    #[test]
    fn broken_pictures_do_not_fill_the_log() {
        let (write, written) = mpsc::channel();
        let reader = Reader::with(|_, _| Err("no picture".into()), move |line| write.send(line).unwrap()).unwrap();
        let pictures = [(); 1000].map(|()| largest());
        pictures.iter().for_each(|picture| reader.read(0, picture));
        while pictures.iter().any(|picture| picture.comes()) {
            thread::yield_now();
        }
        assert_eq!(written.try_iter().collect::<Vec<_>>(), ["An app's picture is not shown: no picture"]);
    }
}
