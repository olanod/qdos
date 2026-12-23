//! The most a model may have. An app that sends more is refused, so that what the shell
//! holds and draws of one is bounded before any of it is.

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
pub const GROUP: [usize; 2] = [16_384, 24_000];
/// A model's clips, and how long one is, in [`TICKS`](crate::TICKS): 20 seconds.
pub const CLIPS: usize = 32;
pub const LENGTH: u16 = 600;
/// The bytes of the name of a clip or a screen.
pub const NAME: usize = 32;
/// How far from its part's origin anything is along each axis, in metres.
pub const FAR: f32 = 20.0;
/// How small and how large a part is scaled.
pub const SCALE: [f32; 2] = [0.01, 100.0];
