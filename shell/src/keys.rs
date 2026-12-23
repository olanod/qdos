//! Keys, from the keyboards the system gives the shell (the `input` grant), each
//! as its device's file, read-only. They go to the view on the panel ahead, as the
//! glasses' select does (`device`), whose thread does what they ask (`views`,
//! `panels::Key`).
//!
//! Tab, the arrows and the keys that edit repeat as the kernel repeats them; Enter and
//! Space press once a press. With Ctrl, Alt or Meta down, no key is one of these, so
//! Alt+Tab is not Tab.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use panels::Key;
use qdos::input::{DeviceId, DeviceInfo, DeviceKind};
use rusty_input::{InputEvent, KeyState, codes};

/// The keyboards given, each its device's file, and which of its modifiers are
/// down.
#[derive(Default)]
pub struct Keyboards(Vec<Keyboard>);

struct Keyboard {
    id: DeviceId,
    file: OwnedFd,
    /// The `MODIFIERS` down.
    held: u8,
}

impl Keyboards {
    /// Takes `file`, the device `info`'s, if it is a keyboard: in place of the
    /// one of its id, which was taken back.
    pub fn add(&mut self, info: &DeviceInfo, file: OwnedFd) {
        if info.kind == DeviceKind::Keyboard {
            self.remove(info.id);
            eprintln!("Keyboard {:?}: its keys go to the panel ahead", info.name);
            self.0.push(Keyboard { id: info.id, file, held: 0 });
        }
    }

    pub fn remove(&mut self, id: DeviceId) {
        self.0.retain(|keyboard| keyboard.id != id);
    }

    /// Each keyboard's file, to poll.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.0.iter().map(|keyboard| keyboard.file.as_fd())
    }

    /// The keys typed on the keyboards `ready` says, in the order of `files`: of
    /// each, what one read gives. A keyboard whose file fails, as one taken back
    /// does, is dropped.
    pub fn read(&mut self, ready: impl IntoIterator<Item = bool>) -> Vec<Key> {
        let (mut keys, mut ready) = (Vec::new(), ready.into_iter());
        self.0.retain_mut(|keyboard| {
            if !ready.next().unwrap_or_default() {
                return true;
            }
            match rusty_input::read(&keyboard.file) {
                Ok(events) => {
                    keys.extend(events.into_iter().filter_map(|event| keyboard.key(event)));
                    true
                }
                Err(e) => {
                    eprintln!("Keyboard {}: {e}: dropped", keyboard.id.0);
                    false
                }
            }
        });
        keys
    }
}

/// The modifiers a keyboard keeps, each a bit of [`Keyboard::held`] at its
/// place: the two Shifts first, then Ctrl, Alt and Meta.
const MODIFIERS: [u16; 8] = [
    codes::KEY_LEFTSHIFT,
    codes::KEY_RIGHTSHIFT,
    codes::KEY_LEFTCTRL,
    codes::KEY_RIGHTCTRL,
    codes::KEY_LEFTALT,
    codes::KEY_RIGHTALT,
    codes::KEY_LEFTMETA,
    codes::KEY_RIGHTMETA,
];
const SHIFT: u8 = 0b11;

impl Keyboard {
    /// What `event` asks for, if anything, with the modifiers down.
    fn key(&mut self, event: InputEvent) -> Option<Key> {
        // Events were lost, a modifier's release among them maybe.
        if (event.kind, event.code) == (codes::EV_SYN, codes::SYN_DROPPED) {
            self.held = 0;
        }
        if event.kind != codes::EV_KEY {
            return None;
        }
        let state = KeyState::from_value(event.value)?;
        if let Some(at) = MODIFIERS.iter().position(|&modifier| modifier == event.code) {
            let bit = 1 << at;
            self.held = if state == KeyState::Released { self.held & !bit } else { self.held | bit };
            return None;
        }
        match (event.code, state) {
            _ if state == KeyState::Released || self.held & !SHIFT != 0 => None,
            (codes::KEY_TAB, _) => Some(if self.held & SHIFT != 0 { Key::BackTab } else { Key::Tab }),
            (codes::KEY_DOWN, _) => Some(Key::Down),
            (codes::KEY_UP, _) => Some(Key::Up),
            (codes::KEY_LEFT, _) => Some(Key::Left),
            (codes::KEY_RIGHT, _) => Some(Key::Right),
            (codes::KEY_HOME, _) => Some(Key::Home),
            (codes::KEY_END, _) => Some(Key::End),
            (codes::KEY_BACKSPACE, _) => Some(Key::Backspace),
            (codes::KEY_DELETE, _) => Some(Key::Delete),
            (codes::KEY_ESC, KeyState::Pressed) => Some(Key::Escape),
            (codes::KEY_ENTER | codes::KEY_KPENTER, KeyState::Pressed) => Some(Key::Enter),
            (codes::KEY_SPACE, KeyState::Pressed) => Some(Key::Char(' ')),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::pipe::{PipeFlags, pipe_with};

    fn event(kind: u16, code: u16, value: i32) -> InputEvent {
        InputEvent { kind, code, value, ..InputEvent::default() }
    }

    /// The two ends of a pipe that does not wait.
    fn pipe() -> (OwnedFd, OwnedFd) {
        pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).unwrap()
    }

    fn keyboard() -> Keyboard {
        Keyboard { id: DeviceId(1), file: pipe().0, held: 0 }
    }

    /// What a keyboard makes of key `events`: presses (1), repeats (2) and
    /// releases (0).
    fn typed(keyboard: &mut Keyboard, events: &[(u16, i32)]) -> Vec<Key> {
        events.iter().filter_map(|&(code, value)| keyboard.key(event(codes::EV_KEY, code, value))).collect()
    }

    /// Tab, the arrows and the like count on a press and on each repeat, Enter, Space
    /// and Escape on a press alone; Tab with either Shift down goes back. Anything else, or a
    /// value no key has, is no key.
    #[test]
    fn keys_are_read_as_the_model_has_them() {
        let mut keyboard = keyboard();
        let (tab, enter) = (codes::KEY_TAB, codes::KEY_ENTER);
        assert_eq!(typed(&mut keyboard, &[(tab, 1), (tab, 2), (tab, 0)]), [Key::Tab, Key::Tab]);
        for (code, key) in [
            (enter, Key::Enter),
            (codes::KEY_KPENTER, Key::Enter),
            (codes::KEY_SPACE, Key::Char(' ')),
            (codes::KEY_ESC, Key::Escape),
        ] {
            assert_eq!(typed(&mut keyboard, &[(code, 1), (code, 2), (code, 0)]), [key]);
        }
        for (code, key) in [
            (codes::KEY_DOWN, Key::Down),
            (codes::KEY_UP, Key::Up),
            (codes::KEY_LEFT, Key::Left),
            (codes::KEY_RIGHT, Key::Right),
            (codes::KEY_HOME, Key::Home),
            (codes::KEY_END, Key::End),
            (codes::KEY_BACKSPACE, Key::Backspace),
            (codes::KEY_DELETE, Key::Delete),
        ] {
            assert_eq!(typed(&mut keyboard, &[(code, 1), (code, 2), (code, 0)]), [key; 2]);
        }
        for shift in [codes::KEY_LEFTSHIFT, codes::KEY_RIGHTSHIFT] {
            let events = [(shift, 1), (tab, 1), (shift, 2), (tab, 2), (shift, 0), (tab, 1)];
            assert_eq!(typed(&mut keyboard, &events), [Key::BackTab, Key::BackTab, Key::Tab]);
        }
        // One Shift let go, the other still down.
        let both = [(codes::KEY_LEFTSHIFT, 1), (codes::KEY_RIGHTSHIFT, 1), (codes::KEY_LEFTSHIFT, 0), (tab, 1)];
        assert_eq!(typed(&mut keyboard, &both), [Key::BackTab]);
        // Its release lost, as the device's buffer overran.
        assert_eq!(keyboard.key(event(codes::EV_SYN, codes::SYN_DROPPED, 0)), None);
        assert_eq!(typed(&mut keyboard, &[(tab, 1), (codes::KEY_A, 1), (tab, 3), (tab, i32::MIN)]), [Key::Tab]);
        assert_eq!(keyboard.key(event(u16::MAX, tab, 1)), None);
        // With Ctrl, Alt or Meta down, no key, Shift or not.
        for modifier in [codes::KEY_LEFTCTRL, codes::KEY_RIGHTALT, codes::KEY_LEFTMETA] {
            let events = [(modifier, 1), (tab, 1), (enter, 1), (codes::KEY_DOWN, 1), (modifier, 0), (tab, 1)];
            assert_eq!(typed(&mut keyboard, &events), [Key::Tab]);
        }
    }

    fn info(kind: DeviceKind) -> DeviceInfo {
        DeviceInfo { id: DeviceId(7), name: "keys".into(), kind }
    }

    /// Records of key events, as a keyboard's file gives them.
    fn records(events: &[(u16, i32)]) -> Vec<u8> {
        events.iter().flat_map(|&(code, value)| event(codes::EV_KEY, code, value).to_bytes()).collect()
    }

    /// Keys are read from each keyboard given that is ready; one whose file ends,
    /// or gives what is not whole events, is dropped. A device that is no
    /// keyboard is not taken.
    #[test]
    fn keyboards_are_read_until_they_fail() {
        let mut keyboards = Keyboards::default();
        keyboards.add(&info(DeviceKind::Mouse), pipe().0);
        assert_eq!(keyboards.files().count(), 0);
        let (file, writer) = pipe();
        keyboards.add(&info(DeviceKind::Keyboard), file);
        let typed = records(&[(codes::KEY_TAB, 1), (codes::KEY_TAB, 0), (codes::KEY_ENTER, 1)]);
        rustix::io::write(&writer, &typed).unwrap();
        assert_eq!(keyboards.read([false]), []);
        assert_eq!(keyboards.read([true]), [Key::Tab, Key::Enter]);
        assert_eq!(keyboards.read([true]), [], "none waiting");
        rustix::io::write(&writer, &records(&[(codes::KEY_UP, 1)])[..10]).unwrap();
        assert_eq!(keyboards.read([true]), []);
        assert_eq!(keyboards.files().count(), 0, "a short read drops it");
        let (file, writer) = pipe();
        keyboards.add(&info(DeviceKind::Keyboard), file);
        drop(writer);
        assert_eq!(keyboards.read([true]), []);
        assert_eq!(keyboards.files().count(), 0, "an ended file drops it");
    }

    #[test]
    fn a_keyboard_given_again_replaces_the_last() {
        let mut keyboards = Keyboards::default();
        for _ in 0..2 {
            keyboards.add(&info(DeviceKind::Keyboard), pipe().0);
        }
        assert_eq!(keyboards.files().count(), 1);
        keyboards.remove(DeviceId(7));
        assert_eq!(keyboards.files().count(), 0);
    }
}
