use rkyv::Archive;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum Msg {
    Event(Event),
}

impl From<Event> for Msg {
    fn from(e: Event) -> Self {
        Self::Event(e)
    }
}

/// Stable identifier for an input device, unique within this daemon instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub struct DeviceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Touchpad,
    Touchscreen,
    Gamepad,
    Buttons,
    Other,
}

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum KeyState {
    Released,
    Pressed,
    Repeat,
}

/// Modifier mask. Use the `MOD_*` constants below.
pub type Modifiers = u8;

pub const MOD_SHIFT: Modifiers = 0b0000_0001;
pub const MOD_CTRL: Modifiers = 0b0000_0010;
pub const MOD_ALT: Modifiers = 0b0000_0100;
pub const MOD_META: Modifiers = 0b0000_1000;

/// A translated key event ready for consumption by UI / shell layers.
///
/// `code` is the raw evdev keycode (`KEY_*` from `linux/input-event-codes.h`).
/// `text` is the keymap-translated UTF-8 representation, empty for non-text
/// keys (arrows, function keys, modifiers, etc.).
#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub struct KeyEvent {
    pub device: DeviceId,
    pub code: u16,
    pub text: String,
    pub mods: Modifiers,
    pub state: KeyState,
}

#[derive(Clone, Debug, Archive, rkyv::Serialize, rkyv::Deserialize, Serialize, Deserialize)]
pub enum Event {
    DeviceAdded(DeviceInfo),
    DeviceRemoved(DeviceId),
    Key(KeyEvent),
}
