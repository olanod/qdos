//! Shared ring buffer for zero-copy frame passing between producers and consumers.
//!
//! Uses anonymous shared memory (memfd) so buffers can be passed to other
//! processes (aipes) by fd. The producer writes frames, consumers read at
//! their own pace. Slow consumers see frame drops, not backpressure — this
//! is the right trade-off for real-time media.

use core::sync::atomic::{AtomicUsize, Ordering};
use rustix::fd::OwnedFd;

use crate::{Error, Result};

/// Header stored at the start of the shared memory region.
/// Producer and consumers coordinate through atomic indices.
#[repr(C)]
struct RingHeader {
    /// Total number of frame slots.
    capacity: usize,
    /// Size of each frame slot in bytes.
    frame_size: usize,
    /// Write cursor — index of the next slot to write (mod capacity).
    /// Only the producer advances this.
    write_pos: AtomicUsize,
    /// Monotonic frame counter (total frames written).
    sequence: AtomicUsize,
}

/// Producer side of a shared ring buffer.
pub struct RingProducer {
    fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
}

// Safety: the mmap'd region is process-private until fd is shared.
// Synchronization is via atomics in the header.
unsafe impl Send for RingProducer {}

impl RingProducer {
    /// Create a new ring buffer with `capacity` slots of `frame_size` bytes each.
    ///
    /// `capacity` must be at least 2: the consumer reads the slot one
    /// behind `write_pos`, so the producer needs a separate slot to
    /// write into. Capacity 0 would divide-by-zero in `push`/`latest`;
    /// capacity 1 would let the producer overwrite the same slot the
    /// consumer is reading, which the `unsafe Sync` impl rests on
    /// *not* happening.
    pub fn new(capacity: usize, frame_size: usize) -> Result<Self> {
        if capacity < 2 {
            return Err(Error::InvalidConfig(format!(
                "ring capacity must be >= 2, got {capacity}"
            )));
        }
        let header_size = core::mem::size_of::<RingHeader>();
        let total = header_size + capacity * frame_size;

        let fd = rustix::fs::memfd_create("conduit-ring", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(Error::from)?;
        rustix::fs::ftruncate(&fd, total as u64).map_err(Error::from)?;

        let ptr = unsafe {
            rustix::mm::mmap(
                core::ptr::null_mut(),
                total,
                rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
                rustix::mm::MapFlags::SHARED,
                &fd,
                0,
            )
            .map_err(Error::from)?
        } as *mut u8;

        // Initialize header
        let header = unsafe { &mut *(ptr as *mut RingHeader) };
        header.capacity = capacity;
        header.frame_size = frame_size;
        header.write_pos = AtomicUsize::new(0);
        header.sequence = AtomicUsize::new(0);

        Ok(RingProducer {
            fd,
            ptr,
            len: total,
        })
    }

    /// Write a frame into the next slot. Returns the sequence number.
    ///
    /// # Panics
    /// Panics if `data.len()` exceeds the frame size configured at creation.
    pub fn push(&self, data: &[u8]) -> usize {
        let header = unsafe { &*(self.ptr as *const RingHeader) };
        assert!(
            data.len() <= header.frame_size,
            "frame too large: {} > {}",
            data.len(),
            header.frame_size,
        );
        let pos = header.write_pos.load(Ordering::Relaxed);
        let slot_offset =
            core::mem::size_of::<RingHeader>() + (pos % header.capacity) * header.frame_size;

        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr.add(slot_offset), data.len());
        }

        let seq = header.sequence.fetch_add(1, Ordering::Release) + 1;
        header.write_pos.store(pos + 1, Ordering::Release);
        seq
    }

    /// Borrow the underlying fd for sharing with consumers.
    pub fn fd(&self) -> rustix::fd::BorrowedFd<'_> {
        use rustix::fd::AsFd;
        self.fd.as_fd()
    }
}

impl Drop for RingProducer {
    fn drop(&mut self) {
        unsafe {
            let _ = rustix::mm::munmap(self.ptr as *mut _, self.len);
        }
    }
}

/// Consumer side of a shared ring buffer. Tracks its own read position.
pub struct RingConsumer {
    ptr: *const u8,
    len: usize,
    last_seq: usize,
}

unsafe impl Send for RingConsumer {}
// Safety: `&self` methods (e.g. `dropped`) only load via the header's
// atomics — no aliased writes. The one piece of plain (non-atomic)
// state, `last_seq`, is mutated exclusively through `&mut self` in
// `latest`, so the borrow checker rules out concurrent reads.
unsafe impl Sync for RingConsumer {}

impl RingConsumer {
    /// Map an existing ring buffer fd for reading.
    ///
    /// Validates that the producer's header dims match the caller's
    /// `(capacity, frame_size)`. A mismatch means the producer and
    /// consumer disagree about the layout — every `latest()` would
    /// return either out-of-bounds bytes or garbage — so we refuse to
    /// build the consumer.
    pub fn from_fd(
        fd: rustix::fd::BorrowedFd<'_>,
        capacity: usize,
        frame_size: usize,
    ) -> Result<Self> {
        let header_size = core::mem::size_of::<RingHeader>();
        let total = header_size + capacity * frame_size;

        let ptr = unsafe {
            rustix::mm::mmap(
                core::ptr::null_mut(),
                total,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::SHARED,
                fd,
                0,
            )
            .map_err(Error::from)?
        } as *const u8;

        let header = unsafe { &*(ptr as *const RingHeader) };
        let producer_cap = header.capacity;
        let producer_fsz = header.frame_size;
        if producer_cap != capacity || producer_fsz != frame_size {
            unsafe {
                let _ = rustix::mm::munmap(ptr as *mut _, total);
            }
            return Err(Error::InvalidConfig(format!(
                "ring header mismatch: caller=({capacity},{frame_size}) header=({producer_cap},{producer_fsz})"
            )));
        }

        Ok(RingConsumer {
            ptr,
            len: total,
            last_seq: 0,
        })
    }

    /// Try to read the latest frame. Returns `None` if no new frame since last read.
    /// Returns the frame data and sequence number. Frames may be skipped if the
    /// consumer is slower than the producer.
    pub fn latest(&mut self) -> Option<(&[u8], usize)> {
        let header = unsafe { &*(self.ptr as *const RingHeader) };
        let seq = header.sequence.load(Ordering::Acquire);
        if seq <= self.last_seq {
            return None;
        }
        let pos = header.write_pos.load(Ordering::Acquire);
        // Read the most recently completed slot (one behind write_pos)
        let slot = if pos == 0 {
            header.capacity - 1
        } else {
            (pos - 1) % header.capacity
        };
        let slot_offset = core::mem::size_of::<RingHeader>() + slot * header.frame_size;
        let data =
            unsafe { core::slice::from_raw_parts(self.ptr.add(slot_offset), header.frame_size) };
        self.last_seq = seq;
        Some((data, seq))
    }

    /// Number of frames dropped (skipped) since the last read.
    pub fn dropped(&self) -> usize {
        let header = unsafe { &*(self.ptr as *const RingHeader) };
        let seq = header.sequence.load(Ordering::Relaxed);
        seq.saturating_sub(self.last_seq + 1)
    }
}

impl Drop for RingConsumer {
    fn drop(&mut self) {
        unsafe {
            let _ = rustix::mm::munmap(self.ptr as *mut _, self.len);
        }
    }
}
