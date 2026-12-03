//! A ring of log lines in memory shared with a forked child, so the lines of a
//! system process that failed outlive it. Its header is one count of the bytes
//! ever written, and the data follows it.
//!
//! The writer copies a line, then stores the count that covers it. The reader
//! leaves the longest line's worth of the ring alone, so a line copied but not
//! yet counted, by a writer killed in between, cannot reach what it reads.

use std::{
    io, ptr,
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::mm::{MapFlags, ProtFlags, mmap_anonymous, munmap};

const HEADER: usize = size_of::<AtomicU64>();

pub struct LineRing {
    /// The mapping: the count, then `capacity` bytes of data.
    base: *mut u8,
    capacity: usize,
    /// The longest line kept, terminator included.
    max_line: usize,
}

// SAFETY: the ring owns its mapping, which belongs to no thread in particular.
unsafe impl Send for LineRing {}

impl LineRing {
    /// A ring of `capacity` bytes that keeps lines of up to `max_line` bytes, in
    /// a mapping that a child forked later shares.
    pub fn new(capacity: usize, max_line: usize) -> io::Result<Self> {
        assert!(0 < max_line && max_line < capacity);
        let prot = ProtFlags::READ | ProtFlags::WRITE;
        // SAFETY: a new anonymous mapping aliases no memory of ours.
        let base = unsafe { mmap_anonymous(ptr::null_mut(), HEADER + capacity, prot, MapFlags::SHARED) }?;
        Ok(Self { base: base.cast(), capacity, max_line })
    }

    /// Appends `line`, cut to the longest line kept and with one terminator. A
    /// newline inside `line` would split it in two.
    pub fn append(&mut self, line: &[u8]) {
        let end = self.copy(line);
        self.count().store(end, Ordering::Release);
    }

    /// The whole lines among the newest bytes. The writer may have scribbled on
    /// the count or the data before it died: every index is bounded by the
    /// capacity, and the lines are raw bytes.
    pub fn tail(&self) -> Vec<u8> {
        let count = self.count().load(Ordering::Acquire);
        let len = count.min((self.capacity - self.max_line) as u64) as usize;
        let mut bytes = vec![0; len];
        self.copy_out(count - len as u64, &mut bytes);
        if count > len as u64 {
            // The oldest line may have lost its beginning.
            let cut = bytes.iter().position(|&b| b == b'\n').map_or(len, |i| i + 1);
            bytes.drain(..cut);
        }
        bytes
    }

    /// Copies `line` after the counted bytes and returns the count covering it.
    fn copy(&mut self, line: &[u8]) -> u64 {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        let text = &text[..text.len().min(self.max_line - 1)];
        let start = self.count().load(Ordering::Relaxed);
        let end = start.wrapping_add(text.len() as u64);
        self.copy_in(start, text);
        self.copy_in(end, b"\n");
        end.wrapping_add(1)
    }

    fn count(&self) -> &AtomicU64 {
        // SAFETY: the mapping starts page aligned with the count, which lives as
        // long as `self` and is only accessed atomically.
        unsafe { AtomicU64::from_ptr(self.base.cast()) }
    }

    /// The data's position of the byte that `pos` bytes were written before.
    fn at(&self, pos: u64) -> usize {
        (pos % self.capacity as u64) as usize
    }

    /// Copies `bytes`, shorter than the capacity, to the ring at `pos`.
    fn copy_in(&mut self, pos: u64, bytes: &[u8]) {
        let at = self.at(pos);
        let (head, tail) = bytes.split_at(bytes.len().min(self.capacity - at));
        // SAFETY: `head` fits after `at` and `tail` at the start of the data, as
        // `bytes` is shorter than it; `&mut self` makes us the process's only writer.
        unsafe {
            let data = self.base.add(HEADER);
            ptr::copy_nonoverlapping(head.as_ptr(), data.add(at), head.len());
            ptr::copy_nonoverlapping(tail.as_ptr(), data, tail.len());
        }
    }

    /// Fills `bytes`, no longer than the capacity, from the ring at `pos`.
    fn copy_out(&self, pos: u64, bytes: &mut [u8]) {
        let at = self.at(pos);
        let (head, tail) = bytes.split_at_mut(bytes.len().min(self.capacity - at));
        // SAFETY: as in `copy_in`, both ranges are within the data.
        unsafe {
            let data = self.base.add(HEADER);
            ptr::copy_nonoverlapping(data.add(at), head.as_mut_ptr(), head.len());
            ptr::copy_nonoverlapping(data, tail.as_mut_ptr(), tail.len());
        }
    }
}

impl Drop for LineRing {
    fn drop(&mut self) {
        // SAFETY: the mapping is ours and nothing borrows it past `self`.
        let _ = unsafe { munmap(self.base.cast(), HEADER + self.capacity) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPACITY: usize = 64;
    const MAX_LINE: usize = 16;

    fn ring() -> LineRing {
        LineRing::new(CAPACITY, MAX_LINE).unwrap()
    }

    /// Lines of varying length, so they do not line up with the ring's end.
    fn lines() -> impl Iterator<Item = String> {
        (0..200).map(|i| format!("{i}{}\n", "x".repeat(i % 11)))
    }

    /// The ring holds a non-empty run of whole lines that ends with the last appended.
    fn assert_newest_lines(ring: &LineRing, appended: &[String]) {
        let (all, tail) = (appended.concat().into_bytes(), ring.tail());
        assert!(!tail.is_empty() && all.ends_with(&tail), "{:?}", String::from_utf8_lossy(&tail));
        let start = all.len() - tail.len();
        assert!(start == 0 || all[start - 1] == b'\n', "torn: {:?}", String::from_utf8_lossy(&tail));
    }

    #[test]
    fn appended_lines_come_back() {
        let mut ring = ring();
        assert!(ring.tail().is_empty());
        ring.append(b"one\n");
        ring.append(b"two");
        assert_eq!(ring.tail(), b"one\ntwo\n");
    }

    #[test]
    fn a_wrapped_ring_keeps_only_whole_lines() {
        let mut ring = ring();
        let mut appended = Vec::new();
        for line in lines() {
            ring.append(line.as_bytes());
            appended.push(line);
            assert_newest_lines(&ring, &appended);
        }
    }

    /// The writer died after copying all or part of a line, before counting it,
    /// at every position in the ring.
    #[test]
    fn a_line_copied_but_not_counted_is_not_read() {
        let mut ring = ring();
        let mut appended = Vec::new();
        for line in lines() {
            ring.append(line.as_bytes());
            appended.push(line);
            let before = ring.tail();
            let torn = [b'y'; MAX_LINE - 1];
            ring.copy(&torn);
            assert_eq!(ring.tail(), before);
            ring.copy_in(ring.count().load(Ordering::Relaxed), &torn[..MAX_LINE / 2]);
            assert_eq!(ring.tail(), before);
            assert_newest_lines(&ring, &appended);
        }
    }

    #[test]
    fn a_garbage_count_reads_within_the_ring() {
        let mut ring = ring();
        ring.append(b"line\n");
        for count in [3, 63, 64, 65, u64::MAX - 1, u64::MAX] {
            ring.count().store(count, Ordering::Relaxed);
            assert!(ring.tail().len() <= CAPACITY - MAX_LINE);
        }
    }

    #[test]
    fn a_line_longer_than_kept_is_cut() {
        let mut ring = ring();
        ring.append(&[b'z'; 2 * CAPACITY]);
        assert_eq!(ring.tail(), [&[b'z'; MAX_LINE - 1][..], b"\n"].concat());
    }
}
