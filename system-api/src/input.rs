use serde::{Deserialize, Serialize};

/// Stable identifier for an input device, unique within this daemon instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Touchpad,
    Touchscreen,
    Gamepad,
    Buttons,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
}

/// The devices themselves, and so their keys, reach the user process only as
/// descriptors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// Comes with the device's descriptor, opened read-only and non-blocking.
    /// No message but this and a display's `Ready` carries one.
    DeviceAdded(DeviceInfo),
    /// Its descriptor, and every copy of it, was revoked before this was sent.
    DeviceRemoved(DeviceId),
}
