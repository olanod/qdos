//! `rusty-input` — kernel-API input handling for Linux.
//!
//! Direct evdev + netlink uevent, no `libudev` / `libinput` / `udevd`.
//!
//! This crate intentionally exposes raw, untranslated events. Higher layers
//! (the qdos system daemon's `InputActor`) handle keymapping, modifier
//! tracking, hotkey routing, and similar policy.
//!
//! # Layering
//!
//! - [`Device`] — open `/dev/input/eventN`, query capabilities, read events
//! - [`UeventSocket`] — kernel hotplug notifications
//! - [`enumerate_input_devices`] — discover currently-present devices
//!
//! All file descriptors are non-blocking and exposed via `AsFd`, so the
//! consumer integrates them with whatever async reactor it uses.

#![no_std]
#![cfg_attr(not(feature = "std"), allow(unused_imports))]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod codes;
mod device;
mod error;
mod sys;
#[cfg(feature = "uinput")]
pub mod uinput;
mod uevent;

pub use device::{Device, DeviceId, DeviceInfo, DeviceKind};
pub use error::{Error, Result};
pub use sys::{INPUT_EVENT_SIZE, InputEvent};
pub use uevent::{
    Uevent, UeventAction, UeventSocket, enumerate_input_devices, input_device_id,
    trigger_input_coldplug,
};

/// Event-value semantics for an `EV_KEY` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Released,
    Pressed,
    Repeat,
}

impl KeyState {
    /// Decode the `value` field of an `EV_KEY` [`InputEvent`]. Returns
    /// `None` for any value the kernel shouldn't produce — callers should
    /// typically drop the event.
    pub fn from_value(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Released),
            1 => Some(Self::Pressed),
            2 => Some(Self::Repeat),
            _ => None,
        }
    }
}
