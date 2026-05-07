//! Pixel-ring consumers for surfaces declared with `Content::Pixels`.
//!
//! A surface declarer (some aipe) allocates a `RingProducer`-backed
//! memfd and hands it to the daemon. The daemon `dup`s the fd to each
//! renderer subscriber. We arrive here once the dup'd fd reaches Bevy
//! via `Evt::SurfaceDeclared { pixel_ring: Some(fd), info }` —
//! [`SurfaceRings`] owns one [`RingConsumer`] per active surface.
//!
//! The bytes-to-Bevy-image step is intentionally not in this commit:
//! getting the consumer side of the IPC contract right (so the
//! mmap'd region matches what the producer wrote) is the bedrock; a
//! follow-up wires per-frame `latest()` reads into a
//! `Handle<Image>` for actual rendering.
//!
//! # Layout contract
//!
//! Every UI pixel ring uses [`PIXEL_RING_CAPACITY`] = 2 (double-
//! buffered). `frame_size = width * height * format.bytes_per_pixel()`.
//! The header layout, atomics, and slot indexing are all
//! [`conduits::stream::ring`]'s responsibility — [`SurfaceRings`]
//! only chooses how to instantiate the consumer.

use std::collections::HashMap;
use std::os::fd::OwnedFd;

use bevy::prelude::*;
use conduits::stream::ring::RingConsumer;
use qdos_system_api::msg::surface::{
    ContentDesc, PIXEL_RING_CAPACITY, PixelFormat, SurfaceId, SurfaceInfo,
};

/// Per-surface ring state held by [`SurfaceRings`].
pub struct SurfaceRingState {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub consumer: RingConsumer,
    /// Last sequence number we've consumed. Compared against the
    /// producer's atomic `sequence` to skip work when nothing new.
    pub last_seq: usize,
}

/// Resource: pixel-ring consumers keyed by surface id.
///
/// Inserted by `process_backend_events` on `Evt::SurfaceDeclared`,
/// removed on `Evt::SurfaceWithdrawn`. A future system iterates these
/// each frame and pumps the latest frame into a Bevy texture.
#[derive(Resource, Default)]
pub struct SurfaceRings {
    rings: HashMap<SurfaceId, SurfaceRingState>,
}

impl SurfaceRings {
    /// Build a `RingConsumer` for the surface and stash it. `info`
    /// must come from the matching `Evt::SurfaceDeclared`. `fd` is
    /// the daemon's `dup` of the declarer's ring memfd, attached via
    /// SCM_RIGHTS — `SurfaceRings` takes ownership.
    pub fn insert(&mut self, info: &SurfaceInfo, fd: OwnedFd) -> Result<(), String> {
        let ContentDesc::Pixels { width, height, format } = info.content else {
            return Err(format!(
                "surface {id:?} content is not Pixels — declarer attached a ring but content disagrees",
                id = info.id
            ));
        };
        let frame_size = (width as usize) * (height as usize) * format.bytes_per_pixel();
        // Move the OwnedFd into a borrowed handle for from_fd, then
        // store the OwnedFd-equivalent inside the consumer is not
        // exposed by conduits today — ring's API takes BorrowedFd
        // and mmaps. The fd can drop after mmap because the kernel
        // keeps the mapping alive.
        let consumer = {
            use std::os::fd::AsFd;
            RingConsumer::from_fd(fd.as_fd(), PIXEL_RING_CAPACITY, frame_size)
                .map_err(|e| format!("ring map for {:?}: {e}", info.id))?
        };
        // fd drops here, mmap survives.
        drop(fd);
        self.rings.insert(
            info.id,
            SurfaceRingState {
                width,
                height,
                format,
                consumer,
                last_seq: 0,
            },
        );
        Ok(())
    }

    /// Drop the consumer for `id`. No-op if not registered.
    pub fn remove(&mut self, id: SurfaceId) -> bool {
        self.rings.remove(&id).is_some()
    }

    /// Number of active rings.
    pub fn len(&self) -> usize {
        self.rings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rings.is_empty()
    }

    /// Iterate all ring states mutably — used by the per-frame pump
    /// system once it lands.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&SurfaceId, &mut SurfaceRingState)> {
        self.rings.iter_mut()
    }
}

// `SurfaceRings` is initialised by `BackendPlugin` so it's
// guaranteed to exist whenever `process_backend_events` runs. No
// standalone plugin needed.

#[cfg(test)]
mod tests {
    use super::*;
    use conduits::stream::ring::RingProducer;
    use qdos_system_api::msg::surface::{Hints, Role};
    use qdos_system_api::AipeId;
    use std::os::fd::OwnedFd;

    fn dup_fd(fd: std::os::fd::BorrowedFd<'_>) -> OwnedFd {
        // Rebuild an OwnedFd via try_clone_to_owned (std since 1.74).
        fd.try_clone_to_owned().expect("dup")
    }

    #[test]
    fn insert_wraps_a_real_pixel_ring() {
        // Producer side: emulates what an aipe declarer would do.
        let width: u32 = 64;
        let height: u32 = 48;
        let format = PixelFormat::Bgra8;
        let frame_size = (width as usize) * (height as usize) * format.bytes_per_pixel();
        let producer = RingProducer::new(PIXEL_RING_CAPACITY, frame_size).expect("producer");

        // Daemon would dup this for each subscriber; mimic with one dup.
        let dup = dup_fd(producer.fd());

        let info = SurfaceInfo {
            id: SurfaceId(7),
            aipe: AipeId(1),
            role: Role::RawScene,
            hints: Hints::default_for(Role::RawScene),
            content: ContentDesc::Pixels { width, height, format },
        };
        let mut rings = SurfaceRings::default();
        rings.insert(&info, dup).expect("insert ok");

        assert_eq!(rings.len(), 1);

        // Producer pushes one frame; consumer should now see it.
        let frame: Vec<u8> = (0..frame_size).map(|i| i as u8).collect();
        producer.push(&frame);

        let state = rings.iter_mut().next().unwrap().1;
        let (got, seq) = state.consumer.latest().expect("frame visible");
        assert_eq!(seq, 1);
        assert_eq!(got.len(), frame_size);
        assert_eq!(&got[..16], &frame[..16]);
    }

    #[test]
    fn insert_rejects_non_pixels_content() {
        let info = SurfaceInfo {
            id: SurfaceId(1),
            aipe: AipeId(1),
            role: Role::StatusBadge,
            hints: Hints::default_for(Role::StatusBadge),
            content: ContentDesc::Procedural(
                qdos_system_api::msg::surface::ProceduralKind::AipeAvatar,
            ),
        };
        // Build a throwaway fd to feed in; we expect insert to reject
        // before doing anything with it.
        let fd = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
        let mut rings = SurfaceRings::default();
        let err = rings.insert(&info, fd).expect_err("expected error");
        assert!(err.contains("not Pixels"), "got: {err}");
        assert_eq!(rings.len(), 0);
    }

    #[test]
    fn remove_drops_ring() {
        let producer = RingProducer::new(PIXEL_RING_CAPACITY, 64).expect("producer");
        let dup = dup_fd(producer.fd());
        let info = SurfaceInfo {
            id: SurfaceId(42),
            aipe: AipeId(1),
            role: Role::Hud,
            hints: Hints::default_for(Role::Hud),
            content: ContentDesc::Pixels {
                width: 4,
                height: 4,
                format: PixelFormat::Rgba8,
            },
        };
        let mut rings = SurfaceRings::default();
        rings.insert(&info, dup).unwrap();
        assert!(rings.remove(SurfaceId(42)));
        assert!(!rings.remove(SurfaceId(42))); // idempotent
        assert!(rings.is_empty());
    }
}
