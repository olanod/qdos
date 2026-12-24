//! The most a model may have. An app that sends more is refused, so that what the shell
//! holds and draws of one is bounded before any of it is.

use core::ops::RangeInclusive;

use crate::TICKS;

/// The bytes of a [`Model`](crate::Model)'s file, nearly all of them its clips' keys; and of a
/// [`Group`](crate::Group)'s, which has room for the most corners and triangles. A model with
/// all its groups is then under 4 MB.
pub const MODEL_BYTES: usize = 2 << 20;
pub const GROUP_BYTES: usize = 640 << 10;
/// A model's parts, and how many of them are in a row from one without a parent.
pub const PARTS: usize = 32;
pub const DEPTH: usize = 8;
/// A model's groups, in both details, and its screens.
pub const GROUPS: usize = 64;
pub const SCREENS: usize = 4;
/// The corners and triangles of a model in high detail, and in low. A group used twice counts
/// twice.
pub const HIGH: [usize; 2] = [32_768, 24_000];
pub const LOW: [usize; 2] = [8_192, 6_000];
/// The corners and triangles of one group.
pub const GROUP_CORNERS: usize = 16_384;
pub const GROUP_TRIANGLES: usize = 24_000;
/// A model's clips; how long one is, in ticks: 20 seconds; and the keys of a part in one, so
/// that the longest can have 30 a second.
pub const CLIPS: usize = 32;
pub const LENGTH: u16 = 20 * TICKS;
pub const KEYS: usize = LENGTH as usize * 30 / TICKS as usize + 1;
/// The bytes of the name of a clip or a screen.
pub const NAME: usize = 32;
/// How far from its part's origin anything is along each axis, in metres.
pub const FAR: f32 = 20.0;
/// How small and how large a part is scaled.
pub const SCALE: RangeInclusive<f32> = 0.01..=100.0;
/// The things in a world, and the corners and triangles of all of them together, as drawn: 33,000
/// and 48,000 take the A733's GPU 2.3 ms a frame at the most, of the 4 it has left beside the
/// panels and the rest of a world.
pub const THINGS: usize = 32;
pub const WORLD: [usize; 2] = [40_000, 50_000];
