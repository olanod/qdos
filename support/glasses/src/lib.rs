//! Glasses: the models qdos knows, each a USB device, and the fusion of what their
//! motion sensors measure into the head's orientation.
//!
//! A [`Model`] is found in [`MODELS`] by its USB ids. The system gives the glasses
//! to the app granted `glasses`, which starts the reports of the model's motion
//! sensor and turns each into a [`Sample`], and reads its controller's as
//! [`Event`]s: of the protocol, only the model's module knows anything. Another
//! model is another module and another entry of `MODELS`; [`Fusion`] knows only
//! samples. A model with a picture for each eye says so, as its [`Stereo`] mode.
//!
//! [`Fusion`] gives the head's orientation, [`Steady`] that without its small tremble, and
//! [`NECK`] where that puts the eyes: the wearer's neck and eyes, the same whichever glasses
//! they wear.
//!
//! What glasses send, and the descriptors their device gives ([`usb`]), are read by
//! this crate, held to the rules for untrusted input.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{fmt, time::Duration};

mod fusion;
mod neck;
mod quat;
mod steady;
pub mod usb;
mod xreal;

pub use fusion::Fusion;
pub use neck::{NECK, Neck};
pub use quat::Quat;
pub use steady::Steady;

/// Standard gravity, in m/s².
const G: f32 = 9.806_65;

/// What a motion sensor measured at one instant, in the head's frame: x to the
/// right, y up, z backwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// When, by the sensor's clock, in nanoseconds.
    pub time: u64,
    /// The angular velocity, in radians a second, right-handed: turning left is +y.
    pub gyro: [f32; 3],
    /// The acceleration felt, in m/s²: upright and at rest, (0, 9.81, 0).
    pub accel: [f32; 3],
}

/// A model of glasses: its USB device, its optics, its motion sensor and its
/// controller, which tells the display's mode and what the wearer asks.
pub struct Model {
    pub name: &'static str,
    /// The USB device's ids.
    pub vendor: u16,
    pub product: u16,
    /// The maker and the product in the EDID of its display.
    pub edid: [u8; 4],
    /// The diagonal field of view of each eye, in radians: of one picture, and of
    /// each half side by side.
    pub fov: f32,
    /// The USB interface of the motion sensor (the IMU).
    pub imu: u8,
    /// The report that starts the sensor's reports, written to its interface.
    pub start: &'static [u8],
    /// The length of the reports of the sensor and of the controller, in bytes: a
    /// transfer of this length ends at each, however long its endpoint's packets.
    pub report: usize,
    /// A report the sensor sent, as a sample; none for any other it sends, such as
    /// the answer to `start`.
    pub sample: fn(&[u8]) -> Option<Sample>,
    /// The USB interface of the controller.
    pub controller: u8,
    /// The report that asks the controller the display's mode: an [`Event::Mode`]
    /// answers it.
    pub ask_mode: &'static [u8],
    /// The report that sets the display to one picture, [`Mode::Mono`].
    pub set_mono: &'static [u8],
    /// Its display's mode with a picture for each eye, if it has one.
    pub stereo: Option<Stereo>,
    /// How long their sound card is there before anything that plays on it is heard.
    pub silent: Duration,
    /// What a report the controller sent tells, if anything, and the report to
    /// answer it with, if any.
    pub event: fn(&[u8]) -> (Option<Event>, Answer),
}

/// A display's mode with a picture for each eye, [`Mode::Stereo`]: side by side,
/// the left half the left eye's, each seen through the model's `fov`.
pub struct Stereo {
    /// The report that sets the display to it.
    pub set: &'static [u8],
    /// The width and height of both halves together, in pixels: not one picture's,
    /// as the shell tells by a display's size whether it shows the two.
    pub size: [u32; 2],
}

/// The report to answer a report of the controller with, if any.
pub type Answer = Option<&'static [u8]>;

impl Model {
    /// The interfaces of the device an app is given: the motion sensor's and the
    /// controller's.
    pub fn interfaces(&self) -> [u8; 2] {
        [self.imu, self.controller]
    }

    /// Whether the display that has this `edid` is the model's, and not a monitor beside the glasses.
    pub fn is_display(&self, edid: &[u8]) -> bool {
        edid.get(8..12) == Some(&self.edid)
    }
}

/// What the controller of glasses tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The wearer asks that ahead be where the head faces.
    Recenter,
    /// The wearer selects, by the model's button for it: once a press, with no
    /// release.
    Select,
    /// The display's mode, as asked, and again whenever it changes.
    Mode(Mode),
    /// Whether their picture is on, as that changes: off, nobody sees what is drawn.
    Picture(bool),
    /// Something the model does not act on, for the log: a press of no use, a
    /// message not known, or one framed or sealed wrong.
    Note(String),
}

/// A mode of the glasses' display: one picture of the model's own size to both
/// eyes, the one it starts in; the model's [`Stereo`], side by side; or another,
/// by the model's number for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Mono,
    Stereo,
    Other(u8),
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Mode::Mono => write!(f, "one picture"),
            Mode::Stereo => write!(f, "side by side"),
            Mode::Other(number) => write!(f, "mode {number}"),
        }
    }
}

/// The models known, each a USB device of its own.
pub const MODELS: &[Model] = &[xreal::AIR_2_PRO];

/// The model of the USB device `vendor`:`product`, if any.
pub fn model(vendor: u16, product: u16) -> Option<&'static Model> {
    MODELS.iter().find(|model| (model.vendor, model.product) == (vendor, product))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_found_by_its_ids() {
        let model = model(0x3318, 0x0432).unwrap();
        assert_eq!((model.name, model.interfaces()), ("XREAL Air 2 Pro", [3, 4]));
        assert!(super::model(0x3318, 0x0433).is_none());
        assert!(super::model(0x303a, 0x1001).is_none());
    }
}
