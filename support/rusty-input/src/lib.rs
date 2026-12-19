//! `rusty-input` — kernel-API input handling for Linux.
//!
//! Direct evdev, no `libudev` / `libinput` / `udevd`.
//!
//! This crate intentionally exposes raw, untranslated events. Higher layers
//! (a qdos app granted input, which gets each device as a descriptor) handle
//! keymapping, modifier tracking, hotkey routing, and similar policy.
//!
//! [`Device`] opens `/dev/input/eventN`, queries its capabilities and reads
//! its events. Which devices exist is the caller's to find out (the daemon
//! reads sysfs and uevents).
//!
//! All file descriptors are non-blocking and exposed via `AsFd`, so the
//! consumer integrates them with whatever async reactor it uses. [`read`]
//! reads the events of any device's file, such as one an app is given.
//!
//! What a device sends is untrusted input: it is parsed in modules that forbid
//! `unsafe`, and the crate denies indexing, `unwrap`, `expect` and `panic`
//! outside tests. Its ioctls are its only `unsafe`.

#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod codes;
mod device;
mod error;
mod event;
mod sys;
#[cfg(feature = "uinput")]
pub mod uinput;

pub use device::{Device, DeviceId, DeviceInfo, DeviceKind, open, revoke};
pub use error::{Error, Result};
pub use event::{INPUT_EVENT_SIZE, InputEvent, read};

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
