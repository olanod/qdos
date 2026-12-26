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
    /// The glasses it is part of, by their [`GlassesInfo::name`](crate::glasses::GlassesInfo). What is
    /// pressed there their own messages can tell too.
    pub glasses: Option<String>,
}

/// The devices themselves, and so their keys, reach an app only as
/// descriptors.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// An app is sent it as [`Update::Input`](crate::Update::Input), with the
    /// device's descriptor.
    DeviceAdded(DeviceInfo),
    /// Its descriptor, and every copy of it, was revoked before this was sent.
    DeviceRemoved(DeviceId),
}
