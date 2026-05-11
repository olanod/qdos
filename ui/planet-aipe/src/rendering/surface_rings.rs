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
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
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
    /// Bevy texture, lazily created on the first frame the pump
    /// system services this ring (so test harnesses without
    /// `Assets<Image>` don't need to provide one). Once present,
    /// every subsequent `latest()` copies into this image's `data`.
    pub image: Option<Handle<Image>>,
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
                image: None,
            },
        );
        Ok(())
    }

    /// Look up a surface's texture handle (e.g. for a renderer system
    /// that wants to bind it to a quad). Returns `None` until the
    /// pump system has serviced this ring at least once.
    pub fn image(&self, id: SurfaceId) -> Option<&Handle<Image>> {
        self.rings.get(&id).and_then(|s| s.image.as_ref())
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

/// Bevy plugin: per-frame texture pump.
///
/// Owns the [`SurfaceRings`] resource so the headless test harness
/// (which doesn't load this plugin) can still run `BackendPlugin`
/// without dragging in `Assets<Image>`.
///
/// For each registered surface ring:
/// - On first sight, create a zero-filled [`Image`] of the right
///   dims/format and stash its [`Handle`].
/// - Pull the latest frame via [`RingConsumer::latest`]; if there is
///   one, copy it into the image's `data` (Bevy uploads to GPU on the
///   next render).
///
/// Drops frames silently when the consumer falls behind — that's the
/// whole point of the seqno-based ring.
pub struct SurfaceRingsRenderPlugin;

impl Plugin for SurfaceRingsRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SurfaceRings>()
            .add_systems(Update, pump_surface_textures);
    }
}

fn pump_surface_textures(
    mut rings: ResMut<SurfaceRings>,
    mut images: ResMut<Assets<Image>>,
) {
    for (_id, state) in rings.iter_mut() {
        if state.image.is_none() {
            let bpp = state.format.bytes_per_pixel();
            let bytes = vec![0u8; state.width as usize * state.height as usize * bpp];
            let img = Image::new(
                Extent3d {
                    width: state.width,
                    height: state.height,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                bytes,
                texture_format_for(state.format),
                bevy::asset::RenderAssetUsages::all(),
            );
            state.image = Some(images.add(img));
        }

        let Some((frame, seq)) = state.consumer.latest() else {
            continue;
        };
        if seq == state.last_seq {
            continue;
        }
        state.last_seq = seq;

        let Some(handle) = state.image.as_ref() else {
            continue;
        };
        let Some(img) = images.get_mut(handle) else {
            continue;
        };
        match &mut img.data {
            Some(d) if d.len() == frame.len() => d.copy_from_slice(frame),
            slot => {
                // Either no buffer yet (shouldn't happen — we put
                // one in at insert) or a mismatched size from a
                // resize that's not supported yet. Reseat.
                *slot = Some(frame.to_vec());
            }
        }
    }
}

fn texture_format_for(format: PixelFormat) -> TextureFormat {
    match format {
        // UI surfaces are presented as sRGB on screen, and the
        // declarer is expected to write sRGB-correct bytes. (When/if
        // an aipe writes linear pixels we'll need a `colourspace`
        // hint on Content::Pixels — defer.)
        PixelFormat::Rgba8 => TextureFormat::Rgba8UnormSrgb,
        PixelFormat::Bgra8 => TextureFormat::Bgra8UnormSrgb,
    }
}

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
    fn pump_creates_handle_and_copies_frame_bytes() {
        // Build a real producer + consumer pair, push a frame, then
        // run a one-tick Bevy app with AssetPlugin to verify the pump
        // creates a Handle<Image> and fills its data with the pushed
        // bytes.
        let width: u32 = 16;
        let height: u32 = 8;
        let format = PixelFormat::Bgra8;
        let frame_size = (width as usize) * (height as usize) * format.bytes_per_pixel();
        let producer = RingProducer::new(PIXEL_RING_CAPACITY, frame_size).unwrap();
        let dup = dup_fd(producer.fd());
        let info = SurfaceInfo {
            id: SurfaceId(1),
            aipe: AipeId(1),
            role: Role::RawScene,
            hints: Hints::default_for(Role::RawScene),
            content: ContentDesc::Pixels { width, height, format },
        };

        let mut app = App::new();
        app.add_plugins(bevy::MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.add_plugins(SurfaceRingsRenderPlugin);

        app.world_mut()
            .resource_mut::<SurfaceRings>()
            .insert(&info, dup)
            .unwrap();

        // First tick: pump creates the Handle. No frames pushed yet,
        // so the image stays zero-filled.
        app.update();
        let handle = app
            .world()
            .resource::<SurfaceRings>()
            .image(SurfaceId(1))
            .cloned()
            .expect("handle created on first tick");

        // Push a frame; second tick should copy it in.
        let frame: Vec<u8> = (0..frame_size).map(|i| (i % 251) as u8).collect();
        producer.push(&frame);
        app.update();

        let images = app.world().resource::<Assets<Image>>();
        let img = images.get(&handle).expect("image asset present");
        let data = img.data.as_ref().expect("image has data");
        assert_eq!(data.len(), frame_size);
        assert_eq!(&data[..32], &frame[..32]);
    }

    #[test]
    fn pump_drops_frames_when_producer_outpaces_consumer() {
        // Producer pushes 3 distinct frames between two ticks of the
        // pump. With capacity=2, two of them are overwritten before the
        // consumer sees them. The image should end up with the last
        // frame, and consumer.dropped() should report the gap.
        let width: u32 = 4;
        let height: u32 = 4;
        let format = PixelFormat::Bgra8;
        let frame_size = (width as usize) * (height as usize) * format.bytes_per_pixel();
        assert_eq!(PIXEL_RING_CAPACITY, 2, "test assumes double-buffered ring");
        let producer = RingProducer::new(PIXEL_RING_CAPACITY, frame_size).unwrap();
        let dup = dup_fd(producer.fd());
        let info = SurfaceInfo {
            id: SurfaceId(3),
            aipe: AipeId(1),
            role: Role::RawScene,
            hints: Hints::default_for(Role::RawScene),
            content: ContentDesc::Pixels { width, height, format },
        };

        let mut app = App::new();
        app.add_plugins(bevy::MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.add_plugins(SurfaceRingsRenderPlugin);

        app.world_mut()
            .resource_mut::<SurfaceRings>()
            .insert(&info, dup)
            .unwrap();

        // First tick: handle created, no frames pushed yet.
        app.update();

        // Push three frames back-to-back. With capacity=2 the producer
        // overwrites the oldest slot on every push.
        let frame0: Vec<u8> = vec![0xAA; frame_size];
        let frame1: Vec<u8> = vec![0xBB; frame_size];
        let frame2: Vec<u8> = vec![0xCC; frame_size];
        producer.push(&frame0);
        producer.push(&frame1);
        producer.push(&frame2);

        app.update();

        let handle = app
            .world()
            .resource::<SurfaceRings>()
            .image(SurfaceId(3))
            .cloned()
            .unwrap();
        let images = app.world().resource::<Assets<Image>>();
        let data = images
            .get(&handle)
            .and_then(|i| i.data.as_ref())
            .expect("image data");
        assert_eq!(&data[..], &frame2[..], "pump should land on the latest frame");

        // The consumer has surfaced seq=3 (the third push). dropped()
        // reports frames written but not yet consumed past the current
        // last_seq — with last_seq=3 and seq=3, nothing further is
        // pending, but the *previous* state shows the gap.
        let rings = app.world().resource::<SurfaceRings>();
        let state = rings.rings.get(&SurfaceId(3)).unwrap();
        assert_eq!(state.last_seq, 3, "consumer should have advanced to seq 3");
        // Push more to verify dropped() reflects the next-read gap.
        producer.push(&vec![0xDD; frame_size]);
        producer.push(&vec![0xEE; frame_size]);
        assert!(
            state.consumer.dropped() >= 1,
            "expected at least one drop, got {}",
            state.consumer.dropped()
        );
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
