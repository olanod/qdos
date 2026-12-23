//! Keys, from the keyboards the system gives the shell (the `input` grant), each
//! as its device's file, read-only. They go to the view on the panel ahead, or
//! the one typed in, whose thread does what they ask (`views`, `panels::Key`).
//!
//! Those that move the focus, scroll or type repeat as the kernel repeats them; Enter and
//! Escape count once a press, and so does Space where it presses. The characters are those
//! of a layout, US or Colemak-DH, which Meta+Space switches for all keyboards at once. With
//! Ctrl, Alt or Meta down, no other key is one of these, so Alt+Tab is not Tab.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use panels::Key;
use qdos::input::{DeviceId, DeviceInfo, DeviceKind};
use rusty_input::{InputEvent, KeyState, codes};

/// The keyboards given, and what their keys type.
#[derive(Default)]
pub struct Keyboards {
    keyboards: Vec<Keyboard>,
    keymap: Keymap,
}

/// A keyboard, its device's file, and which of its modifiers are down.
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
            self.keyboards.push(Keyboard { id: info.id, file, held: 0 });
        }
    }

    pub fn remove(&mut self, id: DeviceId) {
        self.keyboards.retain(|keyboard| keyboard.id != id);
    }

    /// Each keyboard's file, to poll.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.keyboards.iter().map(|keyboard| keyboard.file.as_fd())
    }

    /// The keys typed on the keyboards `ready` says, in the order of `files`: of
    /// each, what one read gives, and whether it is the repeat of a key held. A
    /// keyboard whose file fails, as one taken back does, is dropped.
    pub fn read(&mut self, ready: impl IntoIterator<Item = bool>) -> Vec<(Key, bool)> {
        let (mut keys, mut ready) = (Vec::new(), ready.into_iter());
        self.keyboards.retain_mut(|keyboard| {
            if !ready.next().unwrap_or_default() {
                return true;
            }
            match rusty_input::read(&keyboard.file) {
                Ok(events) => {
                    keys.extend(events.into_iter().filter_map(|event| {
                        let held = KeyState::from_value(event.value) == Some(KeyState::Repeat);
                        Some((keyboard.key(event, &mut self.keymap)?, held))
                    }));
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
const META: u8 = 0b1100_0000;

/// The keys that type a character: the code of the first of each row, the others' following
/// it, and what they type as US has it, and as `us(colemak_dh_ortho)`, xkb's for keyboards of
/// straight columns. The last is the keypad, whatever Num Lock says.
const ROWS: [(u16, &str, &str); 5] = [
    (codes::KEY_1, "1234567890-=", "1234567890-="),
    (codes::KEY_Q, "qwertyuiop[]", "qwfpbjluy;[]"),
    (codes::KEY_A, "asdfghjkl;'`", "arstgmneio'`"),
    (codes::KEY_BACKSLASH, r"\zxcvbnm,./", r"\zxcdvkh,./"),
    (codes::KEY_KP7, "789-456+1230.", "789-456+1230."),
];
/// What is no letter, and what Shift makes of each: the same in both.
const SHIFTED: [&str; 2] = [r"1234567890-=[];'`\,./", "!@#$%^&*()_+{}:\"~|<>?"];

/// What the keys of every keyboard type.
#[derive(Default)]
struct Keymap {
    /// Whether they are Colemak-DH's, or else US.
    colemak_dh: bool,
}

impl Keymap {
    /// What the key `code` types, if a character.
    fn character(&self, code: u16, shift: bool) -> Option<char> {
        let plain = ROWS.iter().find_map(|&(first, us, colemak_dh)| {
            let row = if self.colemak_dh { colemak_dh } else { us };
            row.chars().nth(code.checked_sub(first)?.into())
        })?;
        if !shift || code >= codes::KEY_KP7 {
            return Some(plain);
        }
        let mut others = SHIFTED[0].chars().zip(SHIFTED[1].chars());
        Some(others.find(|&(other, _)| other == plain).map_or(plain.to_ascii_uppercase(), |(_, shifted)| shifted))
    }
}

impl Keyboard {
    /// What `event` asks for, if anything, with the modifiers down and `keymap`, which it
    /// may change.
    fn key(&mut self, event: InputEvent, keymap: &mut Keymap) -> Option<Key> {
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
        let shift = self.held & SHIFT != 0;
        match (event.code, state) {
            (codes::KEY_SPACE, KeyState::Pressed) if self.held & META != 0 && self.held & !META == 0 => {
                keymap.colemak_dh ^= true;
                None
            }
            _ if state == KeyState::Released || self.held & !SHIFT != 0 => None,
            (codes::KEY_TAB, _) => Some(if shift { Key::BackTab } else { Key::Tab }),
            (codes::KEY_DOWN, _) => Some(Key::Down),
            (codes::KEY_UP, _) => Some(Key::Up),
            (codes::KEY_LEFT, _) => Some(Key::Left),
            (codes::KEY_RIGHT, _) => Some(Key::Right),
            (codes::KEY_HOME, _) => Some(Key::Home),
            (codes::KEY_END, _) => Some(Key::End),
            (codes::KEY_PAGEUP, _) => Some(Key::PageUp),
            (codes::KEY_PAGEDOWN, _) => Some(Key::PageDown),
            (codes::KEY_ENTER | codes::KEY_KPENTER, KeyState::Pressed) => Some(Key::Enter),
            (codes::KEY_SPACE, KeyState::Pressed) => Some(Key::Space),
            // Held, it types, and presses nothing again.
            (codes::KEY_SPACE, _) => Some(Key::Char(' ')),
            (codes::KEY_ESC, KeyState::Pressed) => Some(Key::Escape),
            (codes::KEY_BACKSPACE, _) => Some(Key::Backspace),
            (codes::KEY_DELETE, _) => Some(Key::Delete),
            (code, _) => keymap.character(code, shift).map(Key::Char),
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

    /// What a keyboard makes of key `events`, presses (1), repeats (2) and releases (0),
    /// with `keymap`.
    fn typed_with(keymap: &mut Keymap, keyboard: &mut Keyboard, events: &[(u16, i32)]) -> Vec<Key> {
        events.iter().filter_map(|&(code, value)| keyboard.key(event(codes::EV_KEY, code, value), keymap)).collect()
    }

    fn typed(keyboard: &mut Keyboard, events: &[(u16, i32)]) -> Vec<Key> {
        typed_with(&mut Keymap::default(), keyboard, events)
    }

    /// Tab, the arrows and the like count on a press and on each repeat, Enter and Escape on a
    /// press alone, and Space types on a repeat; Tab with either Shift down goes back. Anything
    /// else, or a value no key has, is no key.
    #[test]
    fn keys_are_read_as_the_model_has_them() {
        let mut keyboard = keyboard();
        let (tab, enter) = (codes::KEY_TAB, codes::KEY_ENTER);
        assert_eq!(typed(&mut keyboard, &[(tab, 1), (tab, 2), (tab, 0)]), [Key::Tab, Key::Tab]);
        for (code, key) in [(enter, Key::Enter), (codes::KEY_KPENTER, Key::Enter), (codes::KEY_ESC, Key::Escape)] {
            assert_eq!(typed(&mut keyboard, &[(code, 1), (code, 2), (code, 0)]), [key]);
        }
        let space = [1, 2, 0].map(|value| (codes::KEY_SPACE, value));
        assert_eq!(typed(&mut keyboard, &space), [Key::Space, Key::Char(' ')]);
        for (code, key) in [
            (codes::KEY_DOWN, Key::Down),
            (codes::KEY_UP, Key::Up),
            (codes::KEY_LEFT, Key::Left),
            (codes::KEY_RIGHT, Key::Right),
            (codes::KEY_HOME, Key::Home),
            (codes::KEY_END, Key::End),
            (codes::KEY_PAGEUP, Key::PageUp),
            (codes::KEY_PAGEDOWN, Key::PageDown),
            (codes::KEY_BACKSPACE, Key::Backspace),
            (codes::KEY_DELETE, Key::Delete),
            (codes::KEY_A, Key::Char('a')),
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
        assert_eq!(keyboard.key(event(codes::EV_SYN, codes::SYN_DROPPED, 0), &mut Keymap::default()), None);
        assert_eq!(typed(&mut keyboard, &[(tab, 1), (codes::KEY_F1, 1), (tab, 3), (tab, i32::MIN)]), [Key::Tab]);
        assert_eq!(keyboard.key(event(u16::MAX, tab, 1), &mut Keymap::default()), None);
        // With Ctrl, Alt or Meta down, no key, Shift or not.
        for modifier in [codes::KEY_LEFTCTRL, codes::KEY_RIGHTALT, codes::KEY_LEFTMETA] {
            let events = [(modifier, 1), (tab, 1), (enter, 1), (codes::KEY_A, 1), (modifier, 0), (tab, 1)];
            assert_eq!(typed(&mut keyboard, &events), [Key::Tab]);
        }
    }

    /// The same keys, every letter's among them, in each layout, and Meta+Space between.
    #[test]
    fn a_sentence_is_typed_in_each_layout() {
        use codes::*;
        // Shift is let go after one key.
        let keys = [
            [KEY_LEFTSHIFT, KEY_F, KEY_M, KEY_K, KEY_SPACE].as_slice(),
            &[KEY_Q, KEY_I, KEY_L, KEY_C, KEY_N, KEY_SPACE, KEY_T, KEY_S, KEY_SEMICOLON, KEY_W, KEY_J, KEY_SPACE],
            &[KEY_E, KEY_SEMICOLON, KEY_X, KEY_LEFTSHIFT, KEY_P, KEY_SPACE, KEY_Y, KEY_I, KEY_H, KEY_R, KEY_D],
            &[KEY_SPACE, KEY_SEMICOLON, KEY_B, KEY_K, KEY_S, KEY_SPACE, KEY_LEFTSHIFT, KEY_4, KEY_2, KEY_SPACE],
            &[KEY_U, KEY_A, KEY_Z, KEY_O, KEY_SPACE, KEY_V, KEY_SEMICOLON, KEY_G, KEY_D, KEY_COMMA, KEY_SPACE],
            &[KEY_LEFTSHIFT, KEY_L, KEY_APOSTROPHE, KEY_U, KEY_U, KEY_SPACE, KEY_LEFTBRACE, KEY_LEFTSHIFT, KEY_SLASH],
        ];
        let mut shift = false;
        let events = keys.concat().into_iter().flat_map(|key| {
            let up = std::mem::replace(&mut shift, key == KEY_LEFTSHIFT).then_some((KEY_LEFTSHIFT, 0));
            [(key, 1)].into_iter().chain(up)
        });
        let events: Vec<_> = events.collect();
        let (mut keymap, mut one, mut other) = (Keymap::default(), keyboard(), keyboard());
        let mut sentence = |keymap: &mut Keymap| -> String {
            let keys = typed_with(keymap, &mut one, &events);
            keys.into_iter().map(|key| if let Key::Char(c) = key { c } else { ' ' }).collect()
        };
        let us = "Fmk qilcn ts;wj e;xP yihrd ;bks $2 uazo v;gd, L'uu [?";
        assert_eq!(sentence(&mut keymap), us);
        // Switched on another keyboard, once a press, and typing nothing.
        let switch = [(KEY_LEFTMETA, 1), (KEY_SPACE, 1), (KEY_SPACE, 2), (KEY_SPACE, 0), (KEY_LEFTMETA, 0)];
        assert_eq!(typed_with(&mut keymap, &mut other, &switch), []);
        assert_eq!(sentence(&mut keymap), "The quick brown fox: jumps over $2 lazy dogs, I'll [?");
        assert_eq!(typed_with(&mut keymap, &mut other, &switch), []);
        assert_eq!(sentence(&mut keymap), us);
    }

    /// Shift makes of each sign and digit what it does on a US keyboard, in both layouts, and
    /// changes nothing on the keypad.
    #[test]
    fn signs_and_digits_are_typed() {
        for colemak_dh in [false, true] {
            let keymap = Keymap { colemak_dh };
            let typed = |code| Some((keymap.character(code, false)?, keymap.character(code, true)?));
            let mut signs: Vec<_> = (2..=53).filter_map(typed).filter(|(plain, _)| !plain.is_alphabetic()).collect();
            signs.sort();
            let mut us: Vec<_> = r"`1234567890-=[]\;',./".chars().zip(r#"~!@#$%^&*()_+{}|:"<>?"#.chars()).collect();
            us.sort();
            assert_eq!(signs, us);
            let keypad: Vec<_> = (71..=83).filter_map(typed).collect();
            assert_eq!(keypad, "789-456+1230.".chars().map(|c| (c, c)).collect::<Vec<_>>());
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
        let tab = [1, 2, 0].map(|value| (codes::KEY_TAB, value));
        let typed = records(&[&tab[..], &[(codes::KEY_ENTER, 1)]].concat());
        rustix::io::write(&writer, &typed).unwrap();
        assert_eq!(keyboards.read([false]), []);
        assert_eq!(keyboards.read([true]), [(Key::Tab, false), (Key::Tab, true), (Key::Enter, false)]);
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
