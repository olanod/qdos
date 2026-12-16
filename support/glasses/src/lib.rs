//! Glasses: the models qdos knows, each a USB device, and the fusion of what their
//! motion sensors measure into the head's orientation.
//!
//! A [`Model`] is found in [`MODELS`] by its USB ids. The system gives the glasses
//! to the app granted `glasses`, which starts the reports of the model's motion
//! sensor and turns each into a [`Sample`]: of the protocol, only the model's
//! module knows anything. Another model is another module and another entry of
//! `MODELS`; [`Fusion`] knows only samples.
//!
//! What glasses send, and the descriptors their device gives ([`usb`]), are read by
//! this crate, held to the rules for untrusted input.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod fusion;
mod quat;
pub mod usb;
mod xreal;

pub use fusion::Fusion;
pub use quat::Quat;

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

/// A model of glasses: its USB device, its optics and its motion sensor.
pub struct Model {
    pub name: &'static str,
    /// The USB device's ids.
    pub vendor: u16,
    pub product: u16,
    /// The diagonal field of view, in radians.
    pub fov: f32,
    /// The USB interface of the motion sensor (the IMU).
    pub imu: u8,
    /// The report that starts the sensor's reports, written to its interface.
    pub start: &'static [u8],
    /// The length of the sensor's reports, in bytes: a transfer of this length ends
    /// at each, however long its endpoint's packets.
    pub report: usize,
    /// A report the sensor sent, as a sample; none for any other it sends, such as
    /// the answer to `start`.
    pub sample: fn(&[u8]) -> Option<Sample>,
}

impl Model {
    /// The interfaces of the device an app is given: the motion sensor's, for now. A
    /// model's controller (its display's mode, its buttons) is another interface,
    /// which joins it here.
    pub fn interfaces(&self) -> [u8; 1] {
        [self.imu]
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
        assert_eq!((model.name, model.interfaces()), ("XREAL Air 2 Pro", [3]));
        assert!(super::model(0x3318, 0x0433).is_none());
        assert!(super::model(0x303a, 0x1001).is_none());
    }
}
