//! Models: the 3D models an app sends the shell, as files each named by the hash of its bytes
//! ([`name`]). The app writes them, off qdos too; the shell reads them, as untrusted input.
//!
//! **A [`Group`]** is a file of its own: corners and the triangles between them, all of one
//! material and moved by one part. **A [`Model`]** is a small file that names its groups, and
//! has the parts that move them, the screens on it and its clips. So an edit sends anew only
//! the model's file and the groups that changed, and models can share groups.
//!
//! **In a document** a model is named by the [`name`] of its file, and its clips and screens
//! by their own names, not their numbers, so that they stay as a model is edited. A clip that
//! the model doesn't have leaves it at rest, and a view for a screen it doesn't have is not
//! shown.
//!
//! **The frame** is glTF's: metres, right-handed, x right, y up, and what faces ahead faces z.
//! Triangles are counter-clockwise as seen from outside, and those seen from behind are not
//! drawn, so the groups together are to be closed; that is not checked, as it only looks wrong.
//!
//! **The bytes:** the version, one byte, then [`Group`] or [`Model`] in [postcard]'s format,
//! field by field as declared here, each number as short as it can be, with nothing after it:
//! so a file has one name. A corner is 28 bytes. A change of the format is a new version, and a
//! reader refuses those it doesn't know. One more [`Material`] after the last is none:
//! what was written before is read as ever, and a reader that doesn't know it refuses a model
//! that has it.
//!
//! **What was read holds:** each file is within the [`limits`], its numbers finite, its
//! directions and turns of unit length within 1 %, and all that is named by a number is there.
//! What needs a model's groups as well, [`Model::check`] tells once they came. Writing checks
//! the same, by reading what was written.
//!
//! **What is left to who draws it:**
//! - To ask for a file by its name, compare [`name`] of what came with that, and read it as the
//!   kind it was asked for: a file doesn't say which it is.
//! - To read off the frame's thread. A model that is all keys takes 1.8 times its file's bytes.
//! - To count corners and triangles as groups come: [`Model::check`] is for when all have.
//! - To make turns and normals of unit length where that matters.
//! - To bound what is drawn: the scales of parts in a row multiply, to 100 to the 8th at most,
//!   and no file tells how much of the picture a model covers.
//! - To take a model with no parts, or no groups: there is nothing to draw.
//!
//! [postcard]: https://postcard.jamesmunns.com/wire-format

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

extern crate alloc;

mod few;
pub mod limits;
#[cfg(test)]
mod tests;

use alloc::{string::String, vec, vec::Vec};
use core::f32::consts::{FRAC_PI_2, SQRT_2};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use few::few;

/// The version of the format, the first byte of each file.
const VERSION: u8 = 1;
/// How many ticks a second has: a clip's length and its keys are in these, so that keys
/// 24, 30 or 60 times a second are all at whole ones.
pub const TICKS: u16 = 120;
/// How far the square of a unit length may be from 1.
const UNIT: f32 = 0.01;
/// How far off a screen's rectangle its corners may be, in metres.
const FLAT: f32 = 0.001;
/// How far apart each number of two poses that are the same may be.
const SAME: f32 = 1e-4;

/// The SHA-256 of a file's bytes.
pub type Name = [u8; 32];

/// The name of the file that is `bytes`.
pub fn name(bytes: &[u8]) -> Name {
    Sha256::digest(bytes).into()
}

/// Why a file is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(&'static str);

pub type Result<T> = core::result::Result<T, Error>;

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for Error {}

fn ensure(holds: bool, or: &'static str) -> Result<()> {
    if holds { Ok(()) } else { Err(Error(or)) }
}

/// Corners, and the triangles between them, each by the numbers of its three corners.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    #[serde(deserialize_with = "few::<_, _, { limits::GROUP_CORNERS }>")]
    pub corners: Vec<Corner>,
    #[serde(deserialize_with = "few::<_, _, { limits::GROUP_TRIANGLES }>")]
    pub triangles: Vec<[u16; 3]>,
}

/// A corner, in the frame of its group's part.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Corner {
    pub at: [f32; 3],
    /// The direction its surface faces.
    pub normal: [f32; 3],
    /// In sRGB.
    pub color: [u8; 3],
    /// How open it is to its surroundings: 0 where no light from around gets, as deep in a
    /// fold, and 255 where nothing is in its way.
    pub open: u8,
}

/// The parts of a model, the groups they move, its screens and its clips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// Each after its parent.
    #[serde(deserialize_with = "few::<_, _, { limits::PARTS }>")]
    pub parts: Vec<Part>,
    #[serde(deserialize_with = "few::<_, _, { limits::GROUPS }>")]
    pub groups: Vec<Placed>,
    #[serde(deserialize_with = "few::<_, _, { limits::SCREENS }>")]
    pub screens: Vec<Screen>,
    #[serde(deserialize_with = "few::<_, _, { limits::CLIPS }>")]
    pub clips: Vec<Clip>,
}

/// What moves as one, about its origin.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// The number of the part it moves with, if any.
    pub parent: Option<u8>,
    pub rest: Pose,
    pub role: Option<Role>,
}

/// Where a part is in its parent's frame, or in the model's: scaled, turned, then moved.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub at: [f32; 3],
    /// A unit quaternion: x, y, z, w.
    pub turn: [f32; 4],
    pub scale: [f32; 3],
}

/// What a part is, for the shell to move it by itself, with all that is under it, over the clip
/// that plays.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Role {
    /// Has the model's face, as a head has, or a body without one: it turns to who looks at it,
    /// at most `within` radians, up to a quarter turn, from where the clip has it. A model has
    /// one at most.
    Face { within: f32 },
    /// Turns as a face does, by itself, and blinks: for a moment its height, along y, is `shut`
    /// of what the clip has, from 0.01 to 1.
    Eye { within: f32, shut: f32 },
}

/// A group as a model has it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub group: Name,
    /// The number of the part that moves it.
    pub part: u8,
    pub material: Material,
    pub detail: Detail,
}

/// How a group takes the light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Material {
    Satin,
    Metal,
    /// Its own colour, whatever the light.
    Glows,
    /// What the screen of this number shows.
    Screen(u8),
    /// Its colour under a smooth, clear coat, such as ceramic has; over a dark one it is as glass.
    Glazed,
}

/// How near a model is when a group is drawn: one with groups in one detail only is drawn in
/// that, however near.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Detail {
    High,
    Low,
}

/// A rectangle, in the frame of its groups' part, that shows a view as seen from in front. It
/// has groups, all on one part, that lie flat in it, and their outline cuts the view; in a detail
/// without any of them no view shows. Its sides, in metres, are what the view is laid out for.
///
/// The view is in its middle, with some room around it: [`screen_around`] says how large a screen is for a view
/// of some size. How round its corners are is taken from that outline: an outline that has the corners of the
/// rectangle leaves them square. The view is at most 2.6 times as high as it is wide, and lies behind the screen
/// by some 17th of its width, or by less if more text goes across it than usual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub name: String,
    /// The top left corner, and from there the top and the left side.
    pub corner: [f32; 3],
    pub across: [f32; 3],
    pub down: [f32; 3],
}

/// How large a [`Screen`] is to be, across and down, for the view on it to have the size `view`, in metres both, if
/// its corners are `round` by this radius. The shell has it so to about a pixel, a 280th of the width.
pub fn screen_around(view: [f32; 2], round: f32) -> [f32; 2] {
    let [width, height] = view;
    let free = width / 14.0;
    // The view goes across from where the corners at one side, `free` from the edge, are half round.
    [width + SQRT_2 * free + (2.0 - SQRT_2) * round, height + 2.0 * free]
}

/// A movement, by the poses of some parts; the others rest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    /// In ticks, [`TICKS`] a second.
    pub length: u16,
    /// Whether it begins anew at its end, each part moving on from its last key to its first in
    /// the time from the one to the other. If they are at its end and its start there is none:
    /// both have the same pose then, and the one is passed over for the other.
    pub repeats: bool,
    /// In the order of their parts.
    #[serde(deserialize_with = "few::<_, _, { limits::PARTS }>")]
    pub tracks: Vec<Track>,
}

/// The poses of a part, each in place of its pose at rest. Between two, the place and the scale
/// change evenly, and it turns the shorter way; before the first and after the last it stays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub part: u8,
    #[serde(deserialize_with = "few::<_, _, { limits::KEYS }>")]
    pub keys: Vec<Key>,
}

/// The pose of a part at a moment of a clip.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    /// In ticks since the clip began, [`TICKS`] a second, later than the key before.
    pub tick: u16,
    pub pose: Pose,
}

impl Group {
    /// Fails unless `bytes` are a group within the limits.
    pub fn read(bytes: &[u8]) -> Result<Group> {
        ensure(bytes.len() <= limits::GROUP_BYTES, "a group of too many bytes")?;
        let group: Group = decode(bytes)?;
        ensure(!group.triangles.is_empty(), "a group without a triangle")?;
        for corner in &group.corners {
            ensure(near(corner.at), "a corner too far away, or nowhere")?;
            ensure(unit(&corner.normal), "a normal that is not of unit length")?;
        }
        let there = |&corner: &u16| usize::from(corner) < group.corners.len();
        ensure(group.triangles.iter().flatten().all(there), "a triangle with a corner that the group doesn't have")?;
        Ok(group)
    }

    /// Fails if [`Group::read`] would.
    pub fn write(&self) -> Result<Vec<u8>> {
        ensure(self.corners.len() <= limits::GROUP_CORNERS, "a group of too many corners")?;
        ensure(self.triangles.len() <= limits::GROUP_TRIANGLES, "a group of too many triangles")?;
        let bytes = encode(self)?;
        Group::read(&bytes).map(|_| bytes)
    }
}

impl Model {
    /// Fails unless `bytes` are a model within the limits.
    pub fn read(bytes: &[u8]) -> Result<Model> {
        ensure(bytes.len() <= limits::MODEL_BYTES, "a model of too many bytes")?;
        let model: Model = decode(bytes)?;
        let mut depths = Vec::new();
        for part in &model.parts {
            let above = part.parent.map_or(Some(&0), |parent| depths.get(usize::from(parent)));
            let depth = above.ok_or(Error("a part that is not after its parent"))? + 1;
            ensure(depth <= limits::DEPTH, "parts too many in a row")?;
            depths.push(depth);
            part.check()?;
        }
        let faces = model.parts.iter().filter(|part| matches!(part.role, Some(Role::Face { .. })));
        ensure(faces.count() <= 1, "a second face")?;
        let has_part = |part: u8| ensure(usize::from(part) < model.parts.len(), "a part that the model doesn't have");
        for placed in &model.groups {
            has_part(placed.part)?;
            if let Material::Screen(screen) = placed.material {
                ensure(usize::from(screen) < model.screens.len(), "a screen that the model doesn't have")?;
            }
        }
        named(model.screens.iter().map(|screen| &screen.name))?;
        for (n, screen) in (0..).zip(&model.screens) {
            screen.check()?;
            let mut on = model.groups.iter().filter(|placed| placed.material == Material::Screen(n)).map(|p| p.part);
            let first = on.next().ok_or(Error("a screen without a group"))?;
            ensure(on.all(|part| part == first), "a screen with groups on two parts")?;
        }
        for clip in &model.clips {
            clip.check()?;
            clip.tracks.iter().try_for_each(|track| has_part(track.part))?;
        }
        named(model.clips.iter().map(|clip| &clip.name))?;
        Ok(model)
    }

    /// Fails if [`Model::read`] would.
    pub fn write(&self) -> Result<Vec<u8>> {
        let bytes = encode(self)?;
        Model::read(&bytes).map(|_| bytes)
    }

    /// Its clip of this name, if it has one.
    pub fn clip(&self, name: &str) -> Option<&Clip> {
        self.clips.iter().find(|clip| clip.name == name)
    }

    /// The model's file, then those of `groups`. Fails unless these are the ones that it names, in its
    /// order, and all of it is within the limits.
    pub fn files(&self, groups: &[&Group]) -> Result<Vec<Vec<u8>>> {
        self.check(groups)?;
        let mut files = vec![self.write()?];
        for (placed, group) in self.groups.iter().zip(groups) {
            let file = group.write()?;
            ensure(placed.group == name(&file), "a group that the model doesn't name there")?;
            files.push(file);
        }
        Ok(files)
    }

    /// Fails unless `groups`, those that the model names, in its order, are within its limits
    /// together, and its screens' lie flat in them.
    pub fn check(&self, groups: &[&Group]) -> Result<()> {
        ensure(groups.len() == self.groups.len(), "not as many groups as the model names")?;
        for (detail, [corners, triangles]) in [(Detail::High, limits::HIGH), (Detail::Low, limits::LOW)] {
            let of = || self.groups.iter().zip(groups).filter(|(placed, _)| placed.detail == detail);
            let has = |count: fn(&Group) -> usize| of().map(|(_, group)| count(group)).sum::<usize>();
            ensure(has(|group| group.corners.len()) <= corners, "a model of too many corners")?;
            ensure(has(|group| group.triangles.len()) <= triangles, "a model of too many triangles")?;
        }
        for (placed, group) in self.groups.iter().zip(groups) {
            if let Material::Screen(screen) = placed.material {
                let screen = self.screens.get(usize::from(screen));
                let flat = screen.is_some_and(|screen| group.corners.iter().all(|corner| screen.has(corner.at)));
                ensure(flat, "a screen's group that is not flat within its rectangle")?;
            }
        }
        Ok(())
    }
}

impl Part {
    fn check(&self) -> Result<()> {
        self.rest.check()?;
        let turns = |within: f32| {
            ensure((0.0..=FRAC_PI_2).contains(&within), "a part that turns by itself further than to its side")
        };
        match self.role {
            None => Ok(()),
            Some(Role::Face { within }) => turns(within),
            Some(Role::Eye { within, shut }) => {
                turns(within)?;
                ensure(
                    (*limits::SCALE.start()..=1.0).contains(&shut),
                    "an eye that shuts to nothing, or opens to blink",
                )
            }
        }
    }
}

impl Pose {
    /// As its parent, or the model, is.
    pub const IDENTITY: Pose = Pose { at: [0.0; 3], turn: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };

    /// Whether it looks as `other` does: opposite quaternions turn alike.
    fn is_as(&self, other: &Pose) -> bool {
        let same = |a: &[f32], b: &[f32], sign: f32| a.iter().zip(b).all(|(a, b)| (a - sign * b).abs() <= SAME);
        let turned = [1.0, -1.0].into_iter().any(|sign| same(&self.turn, &other.turn, sign));
        turned && same(&self.at, &other.at, 1.0) && same(&self.scale, &other.scale, 1.0)
    }

    fn check(&self) -> Result<()> {
        ensure(near(self.at), "a part too far away, or nowhere")?;
        ensure(unit(&self.turn), "a turn that is not of unit length")?;
        ensure(self.scale.iter().all(|scale| limits::SCALE.contains(scale)), "a part too small or too large")
    }
}

impl Screen {
    /// Where `at` is on it, across and down, from 0 to 1: what is past an edge is on it.
    pub fn place(&self, at: [f32; 3]) -> [f32; 2] {
        let from = zip(at, self.corner, |at, corner| at - corner);
        [self.across, self.down].map(|side| (dot(&from, &side) / dot(&side, &side)).clamp(0.0, 1.0))
    }

    /// Whether `at` is in its rectangle.
    fn has(&self, at: [f32; 3]) -> bool {
        let [x, y] = self.place(at);
        let along = zip(self.across, self.down, |across, down| x * across + y * down);
        let off = zip(at, zip(self.corner, along, |corner, along| corner + along), |at, there| at - there);
        dot(&off, &off) <= FLAT * FLAT
    }

    fn check(&self) -> Result<()> {
        let (across, down) = (&self.across, &self.down);
        ensure([self.corner, *across, *down].into_iter().all(near), "a screen too far away, too large, or nowhere")?;
        let sides = [dot(across, across), dot(down, down)];
        ensure(sides.iter().all(|&side| side >= 0.01 * 0.01), "a screen with a side under a centimetre")?;
        let [wide, high] = sides;
        let square = dot(across, down);
        ensure(square * square <= 1e-6 * wide * high, "a screen whose sides are not at right angles")
    }
}

impl Clip {
    fn check(&self) -> Result<()> {
        ensure((1..=limits::LENGTH).contains(&self.length), "a clip too long, or of no length")?;
        ensure(self.tracks.is_sorted_by(|a, b| a.part < b.part), "a clip's parts out of order, or twice")?;
        for Track { keys, .. } in &self.tracks {
            ensure(keys.is_sorted_by(|a, b| a.tick < b.tick), "keys out of order, or two at once")?;
            let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
                return Err(Error("a part without a key"));
            };
            ensure(last.tick <= self.length, "a key after the end of its clip")?;
            keys.iter().try_for_each(|key| key.pose.check())?;
            let at_once = self.repeats && first.tick == 0 && last.tick == self.length;
            ensure(!at_once || first.pose.is_as(&last.pose), "a clip that jumps as it begins anew")?;
        }
        Ok(())
    }
}

/// Fails unless each of `names` can be one, and there is none twice.
fn named<'a>(names: impl Iterator<Item = &'a String> + Clone) -> Result<()> {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    for (n, name) in names.clone().enumerate() {
        ensure((1..=limits::NAME).contains(&name.len()), "a name too long, or none")?;
        ensure(name.bytes().all(plain), "a name not of small letters, digits and dashes")?;
        ensure(names.clone().take(n).all(|before| before != name), "a name twice")?;
    }
    Ok(())
}

fn near(at: [f32; 3]) -> bool {
    at.iter().all(|along| along.abs() <= limits::FAR)
}

fn unit(direction: &[f32]) -> bool {
    (dot(direction, direction) - 1.0).abs() <= UNIT
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn zip([ax, ay, az]: [f32; 3], [bx, by, bz]: [f32; 3], with: impl Fn(f32, f32) -> f32) -> [f32; 3] {
    [with(ax, bx), with(ay, by), with(az, bz)]
}

fn encode(file: &impl Serialize) -> Result<Vec<u8>> {
    postcard::to_extend(file, Vec::from([VERSION])).map_err(|_| Error("not to be written"))
}

fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    let Some((&VERSION, fields)) = bytes.split_first() else {
        return Err(Error("not a version this reads"));
    };
    let read = postcard::take_from_bytes(fields).map_err(|e| match e {
        postcard::Error::SerdeDeCustom => Error("more of something than there may be, or of a kind not known"),
        _ => Error("cut short, or not such a file"),
    });
    let (file, rest) = read?;
    ensure(rest.is_empty(), "more after its end")?;
    ensure(encode(&file)? == bytes, "longer than it is written").map(|()| file)
}
