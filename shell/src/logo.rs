//! The image's logo, which the shell shows alone on black until the wearer is to see more.

use std::{fs, io::ErrorKind, sync::Arc, time::Duration};

use glasses::Quat;
use panels::{Pictured, Quad};
use qdos::apps;
use s4_conduit::{Bytes, s4_protocol::PictureRef};

use crate::{
    gpu::Picture,
    scene::{self, Level, PANELS, Scene, Shown, Stand, VIEWPORT},
};

/// How many lines a screen has on which the logo is as large as its file: on any other it is as large a part of the
/// screen. One of 1080 lines has half as many, and so its first smaller level.
const LINES: f32 = 2160.0;

/// The logo, for a frame to have it read, copied and drawn.
pub struct Logo {
    shown: [Option<Shown>; PANELS],
}

impl Logo {
    /// The one that the image has, if any. The log says of one that can't be read why.
    pub fn read() -> Option<Logo> {
        let file = fs::read(apps::LOGO);
        if let Err(e) = &file
            && e.kind() != ErrorKind::NotFound
        {
            eprintln!("{}: {e}", apps::LOGO);
        }
        Logo::new(file.ok()?)
    }

    /// Of `file`, if that is a PNG.
    pub(crate) fn new(file: Vec<u8>) -> Option<Logo> {
        let picture = Picture::new(PictureRef { digest: [0; 32], width: 0, height: 0 }, Bytes(file))?;
        let of = picture.of;
        let size = [of.width, of.height].map(|side| side as f32);
        let half = size.map(|side| side / 2.0);
        let place =
            Quad { rect: [half.map(|side| -side), half], slant: [0.0; 2], uv: [[0.0; 2], [1.0; 2]], color: [255; 4] };
        let ink = scene::straight_ahead(&[place]);
        let pictures = vec![(Pictured { of, instead: 0..0, size, radius: 0.0 }, Some(Arc::new(picture)))];
        let mut shown = [const { None }; PANELS];
        shown[0] = Some(Shown {
            levels: [Level { ink, pictures, ..Level::empty(Stand::default(), VIEWPORT) }].into(),
            ..Shown::default()
        });
        Some(Logo { shown })
    }

    /// The logo alone, in the middle of a screen of this `size`, however the head turns.
    pub fn scene(&self, time: Duration, [width, height]: [u32; 2]) -> Scene<'_> {
        let [width, height] = [width, height].map(|side| side as f32);
        let fov = scene::fov_of(width.hypot(height) * LINES / height);
        Scene {
            background: [0.0, 0.0, 0.0, 1.0],
            reticle: None,
            ..Scene::new(time, Quat::IDENTITY, fov, None, &self.shown)
        }
    }
}
