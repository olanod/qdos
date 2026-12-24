//! Apps' pictures: a frame that first shows one gives its file to a thread that reads them, one at a
//! time, and lays the pixels out for the GPU; and the frames after that copy those a part each, as
//! all at once would hold a frame up. Until it is there, what is in its place shows. It takes the
//! GPU's memory for as long as a view, or a frame that is being drawn, has it.

use std::{
    fmt, mem,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
};

use ash::vk;
use s4_conduit::{File, VIEW_PIXELS, s4_protocol::PictureRef};

use super::{Staging, Texture, descriptor_set, staged, wait};
use crate::{Result, failed};

/// The most pixels that are kept of all views' pictures, 85 MiB with their smaller levels: as much as
/// four views have at most. One past them waits for room.
const MOST: u64 = 4 * VIEW_PIXELS;
/// The most bytes that a frame copies.
pub(super) const PART: u64 = 1 << 20;

/// The pixels of all that were given to be read and are still there.
static HELD: AtomicU64 = AtomicU64::new(0);

const _: () = assert!(s4_conduit::MAX_SIDE == pictures::MAX_SIDE && VIEW_PIXELS == pictures::MAX_PIXELS as u64);

/// A picture that an app sent.
pub struct Picture {
    pub of: PictureRef,
    /// Its file, until that is given to be read.
    file: Mutex<Option<File>>,
    /// What was read; none if the file is no picture of its size.
    read: OnceLock<Option<Read>>,
}

/// A picture in an image of the GPU's, as a fragment shader's descriptor set; and what is left to copy
/// there.
struct Read {
    texture: Texture,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    left: Mutex<Option<Staging>>,
}

impl Picture {
    pub fn new(of: PictureRef, file: File) -> Picture {
        Picture { of, file: Mutex::new(Some(file)), read: OnceLock::new() }
    }

    /// Whether it is on its way: a frame soon after one that is to show it can.
    pub fn comes(&self) -> bool {
        match self.read.get() {
            Some(read) => read.as_ref().is_some_and(|read| lock(&read.left).is_some()),
            None => lock(&self.file).is_none() || self.has_room(),
        }
    }

    /// The descriptor set that samples it, once it is there.
    pub(super) fn set(&self) -> Option<vk::DescriptorSet> {
        self.read.get()?.as_ref().filter(|read| lock(&read.left).is_none()).map(|read| read.set)
    }

    /// Whether it is there to be drawn.
    pub(crate) fn is_there(&self) -> bool {
        self.set().is_some()
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. What it was copied from, once that was the last of it: no longer to be used once
    /// the commands are done.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) -> Option<Staging> {
        let mut left = lock(&self.read.get()?.as_ref()?.left);
        // SAFETY: as the caller ensures.
        let all = unsafe { left.as_mut()?.copy(commands, most) };
        left.take_if(|_| all)
    }

    fn pixels(&self) -> u64 {
        u64::from(self.of.width) * u64::from(self.of.height)
    }

    fn has_room(&self) -> bool {
        HELD.load(Ordering::Relaxed) + self.pixels() <= MOST
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        // SAFETY: it is no longer in use: the last frame that used it is drawn (`Used`).
        unsafe { self.texture.device.destroy_descriptor_pool(self.pool, None) };
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        if lock(&self.file).is_none() {
            HELD.fetch_sub(self.pixels(), Ordering::Relaxed);
        }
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

/// The thread that reads pictures, given each and its file.
pub(super) struct Reader(Sender<(Weak<Picture>, File)>);

impl Reader {
    /// One for `device`, whose memory is `memory` and whose descriptor sets are of `layout`. It ends
    /// with this.
    pub fn new(
        device: Arc<ash::Device>,
        memory: vk::PhysicalDeviceMemoryProperties,
        layout: vk::DescriptorSetLayout,
    ) -> Result<Reader> {
        let (give, files) = mpsc::channel::<(Weak<Picture>, File)>();
        let read = move |file: &File, of: PictureRef| -> Result<Read> {
            let size = [of.width, of.height];
            let picture = pictures::read(&file.0, size)?;
            let levels: Vec<_> = picture.levels.iter().map(|level| level.as_flattened()).collect();
            // SAFETY: the device is valid for good, and the rest its.
            unsafe {
                let (texture, left) = staged(&device, &memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                let (pool, set) = descriptor_set(&device, layout, &[texture.view])?;
                Ok(Read { texture, pool, set, left: Mutex::new(Some(left)) })
            }
        };
        let reads = move || {
            for (picture, file) in files {
                // Unless its view went on without it.
                let Some(picture) = picture.upgrade() else { continue };
                let read = read(&file, picture.of).inspect_err(|e| eprintln!("An app's picture is not shown: {e}"));
                let _ = picture.read.set(read.ok());
            }
        };
        thread::Builder::new().name("pictures".into()).spawn(reads).map_err(failed("no thread to read pictures"))?;
        Ok(Reader(give))
    }

    /// Has `picture` read, if it was not given to it yet and there is room.
    pub fn read(&self, picture: &Arc<Picture>) {
        if picture.has_room()
            && let Some(file) = lock(&picture.file).take()
        {
            HELD.fetch_add(picture.pixels(), Ordering::Relaxed);
            // The thread ends only after this.
            let _ = self.0.send((Arc::downgrade(picture), file));
        }
    }
}

/// What the last frame of a target used of pictures: kept until that is drawn.
pub(super) struct Used {
    pub device: Arc<ash::Device>,
    /// Signalled then.
    pub drawn: vk::Fence,
    pub pictures: Vec<Arc<Picture>>,
    pub copied: Vec<Staging>,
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
