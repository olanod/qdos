//! Keys, from the keyboards the system gives the shell (the `input` grant), each
//! as its device's file, read-only. They go to the view on the panel ahead, or
//! the one typed in, whose thread does what they ask (`views`, `panels::Key`).
//!
//! The kernel repeats a key that is held, which is then what `Key::repeated` says, if its press was that key's
//! too, and not a shortcut whose Ctrl or Meta was let go first. The characters are those of a layout, US or
//! Colemak-DH, which Meta+Space switches for all keyboards at once. With Ctrl, Alt or Meta down, no other key is
//! one of these, so Alt+Tab is not Tab; but Ctrl+Z takes back what the user said last, Ctrl+Space has them speak,
//! with Shift in the other language, and Meta+S opens the shell's own menu, or closes it. The keys for the sound
//! are for that whatever else is held.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use panels::Key;
use qdos::input::{DeviceId, DeviceInfo, DeviceKind};
use qdos_shell::{
    keymap::Keymap,
    views::{Turn, Typed},
};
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
    /// Whether it has letters.
    types: bool,
    /// The `MODIFIERS` down.
    held: u8,
    /// The key pressed last, if that press was a shortcut.
    shortcut: Option<u16>,
}

impl Keyboards {
    /// Takes `file`, the device `info`'s, if it is a keyboard, or some buttons, for those for the sound alone, which
    /// many a keyboard has as a device of their own: in place of the one of its id, which was taken back. None of the
    /// glasses' is taken: they send a volume key too with each press that is their select or recenter.
    pub fn add(&mut self, info: &DeviceInfo, file: OwnedFd) {
        let types = info.kind == DeviceKind::Keyboard;
        if info.glasses.is_none() && (types || info.kind == DeviceKind::Buttons) {
            self.remove(info.id);
            let which = if types { "its keys go to the panel ahead" } else { "only its keys for the sound count" };
            eprintln!("Keyboard {:?}: {which}", info.name);
            self.keyboards.push(Keyboard { id: info.id, file, types, held: 0, shortcut: None });
        }
    }

    pub fn remove(&mut self, id: DeviceId) {
        self.keyboards.retain(|keyboard| keyboard.id != id);
    }

    /// The layout of the keys to show on the screen: none if there is a keyboard to type with.
    pub fn on_screen(&self) -> Option<Keymap> {
        (!self.keyboards.iter().any(|keyboard| keyboard.types)).then_some(self.keymap)
    }

    /// Each keyboard's file, to poll.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.keyboards.iter().map(|keyboard| keyboard.file.as_fd())
    }

    /// The keys typed on the keyboards `ready` says, in the order of `files`: of
    /// each, what one read gives. A keyboard whose file fails, as one taken back does,
    /// is dropped.
    pub fn read(&mut self, ready: impl IntoIterator<Item = bool>) -> Vec<Typed> {
        let (mut keys, mut ready) = (Vec::new(), ready.into_iter());
        self.keyboards.retain_mut(|keyboard| {
            if !ready.next().unwrap_or_default() {
                return true;
            }
            match rusty_input::read(&keyboard.file) {
                Ok(events) => {
                    keys.extend(events.into_iter().filter_map(|event| keyboard.key(event, &mut self.keymap)));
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
const CTRL: u8 = 0b1100;
const META: u8 = 0b1100_0000;

impl Keyboard {
    /// What `event` types, if anything, with the modifiers down and `keymap`, which it may change.
    fn key(&mut self, event: InputEvent, keymap: &mut Keymap) -> Option<Typed> {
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
        let (shift, repeat) = (self.held & SHIFT != 0, state == KeyState::Repeat);
        let only = |modifier: u8| self.held & modifier != 0 && self.held & !modifier == 0;
        let pressed = state == KeyState::Pressed;
        let turn = match event.code {
            codes::KEY_MUTE if pressed => Some(Turn::Mutes),
            codes::KEY_VOLUMEDOWN if pressed || repeat => Some(Turn::Quieter { repeat }),
            codes::KEY_VOLUMEUP if pressed || repeat => Some(Turn::Louder { repeat }),
            _ => None,
        };
        if turn.is_some() || !self.types {
            return turn.map(Typed::Sound);
        }
        if pressed {
            self.shortcut = (self.held & !SHIFT != 0).then_some(event.code);
        } else if repeat && self.shortcut == Some(event.code) {
            return None;
        }
        let key = match event.code {
            codes::KEY_SPACE if pressed && only(META) => {
                *keymap = keymap.other();
                return None;
            }
            codes::KEY_SPACE if pressed && self.held & CTRL != 0 && only(CTRL | SHIFT) => {
                return Some(Typed::speak(shift));
            }
            code if pressed && only(META) && keymap.character(code, false) == Some('s') => return Some(Typed::Menu),
            // Where both layouts have the z.
            codes::KEY_Z if pressed && only(CTRL) => Key::Undo,
            _ if state == KeyState::Released || self.held & !SHIFT != 0 => return None,
            codes::KEY_TAB if shift => Key::BackTab,
            codes::KEY_TAB => Key::Tab,
            codes::KEY_DOWN => Key::Down,
            codes::KEY_UP => Key::Up,
            codes::KEY_LEFT => Key::Left,
            codes::KEY_RIGHT => Key::Right,
            codes::KEY_HOME => Key::Home,
            codes::KEY_END => Key::End,
            codes::KEY_PAGEUP => Key::PageUp,
            codes::KEY_PAGEDOWN => Key::PageDown,
            codes::KEY_ENTER | codes::KEY_KPENTER => Key::Enter,
            codes::KEY_SPACE => Key::Space,
            codes::KEY_ESC => Key::Escape,
            codes::KEY_BACKSPACE => Key::Backspace,
            codes::KEY_DELETE => Key::Delete,
            code => Key::Char(keymap.character(code, shift)?),
        };
        let key = if repeat { key.repeated()? } else { key };
        Some(Typed::Key { key, repeat })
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
        Keyboard { id: DeviceId(1), file: pipe().0, types: true, held: 0, shortcut: None }
    }

    /// What a keyboard makes of key `events`, presses (1), repeats (2) and releases (0),
    /// with `keymap`.
    fn typed_with(keymap: &mut Keymap, keyboard: &mut Keyboard, events: &[(u16, i32)]) -> Vec<Key> {
        let typed = events.iter().filter_map(|&(code, value)| keyboard.key(event(codes::EV_KEY, code, value), keymap));
        typed.map(|typed| if let Typed::Key { key, .. } = typed { key } else { panic!("{typed:?}") }).collect()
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
        // With Ctrl, Alt or Meta down, no key, Shift or not, but for one.
        for modifier in [codes::KEY_LEFTCTRL, codes::KEY_RIGHTALT, codes::KEY_LEFTMETA] {
            let events = [(modifier, 1), (tab, 1), (enter, 1), (codes::KEY_A, 1), (modifier, 0), (tab, 1)];
            assert_eq!(typed(&mut keyboard, &events), [Key::Tab]);
        }
    }

    /// Ctrl+Z takes back, once a press, and with nothing else held.
    #[test]
    fn ctrl_z_takes_back() {
        let z = [1, 2, 0].map(|value| (codes::KEY_Z, value));
        assert_eq!(typed(&mut keyboard(), &[&[(codes::KEY_RIGHTCTRL, 1)], &z[..]].concat()), [Key::Undo]);
        let both = [(codes::KEY_LEFTCTRL, 1), (codes::KEY_LEFTSHIFT, 1)];
        assert_eq!(typed(&mut keyboard(), &[&both, &z[..]].concat()), []);
    }

    /// A key held on after a shortcut, whose Ctrl, Alt or Meta was let go first, types nothing until it is pressed
    /// anew.
    #[test]
    fn a_shortcut_held_on_types_nothing() {
        for modifier in [codes::KEY_LEFTCTRL, codes::KEY_LEFTALT, codes::KEY_LEFTMETA] {
            let (mut keyboard, mut keymap) = (keyboard(), Keymap::default());
            let mut key = |code, value| keyboard.key(event(codes::EV_KEY, code, value), &mut keymap);
            for code in [codes::KEY_S, codes::KEY_Z, codes::KEY_BACKSPACE] {
                key(modifier, 1);
                key(code, 1);
                key(modifier, 0);
                for value in [2, 2, 0] {
                    assert_eq!(key(code, value), None);
                }
                for value in [1, 2] {
                    assert!(matches!(key(code, value), Some(Typed::Key { .. })));
                }
            }
        }
    }

    /// Ctrl+Space has the user speak, with either Shift in the other language, once a press, and with
    /// nothing else held.
    #[test]
    fn ctrl_space_has_the_user_speak() {
        let space = [1, 2, 0].map(|value| (codes::KEY_SPACE, value));
        for (held, typed) in [
            (&[codes::KEY_LEFTCTRL][..], vec![Typed::speak(false)]),
            (&[codes::KEY_RIGHTCTRL, codes::KEY_LEFTSHIFT], vec![Typed::speak(true)]),
            (&[codes::KEY_LEFTCTRL, codes::KEY_LEFTALT], vec![]),
        ] {
            let (mut keyboard, mut keymap) = (keyboard(), Keymap::default());
            let events = held.iter().map(|&code| (code, 1)).chain(space);
            let mut key = |(code, value)| keyboard.key(event(codes::EV_KEY, code, value), &mut keymap);
            assert_eq!(events.filter_map(&mut key).collect::<Vec<_>>(), typed, "{held:?}");
        }
    }

    /// The keys for the sound are for that whatever is held, and but for the mute, for as long as they are.
    #[test]
    fn the_sound_has_keys_of_its_own() {
        use Turn::{Louder, Mutes, Quieter};
        for held in [codes::KEY_LEFTSHIFT, codes::KEY_LEFTMETA] {
            for (code, typed) in [
                (codes::KEY_MUTE, &[Mutes][..]),
                (codes::KEY_VOLUMEDOWN, &[false, true].map(|repeat| Quieter { repeat })),
                (codes::KEY_VOLUMEUP, &[false, true].map(|repeat| Louder { repeat })),
            ] {
                let (mut keyboard, mut keymap) = (keyboard(), Keymap::default());
                let events = [(held, 1), (code, 1), (code, 2), (code, 0)];
                let key = |(code, value)| keyboard.key(event(codes::EV_KEY, code, value), &mut keymap);
                let turns: Vec<_> = typed.iter().map(|&turn| Typed::Sound(turn)).collect();
                assert_eq!(events.into_iter().filter_map(key).collect::<Vec<_>>(), turns);
            }
        }
    }

    /// Of a device that has only buttons no other key is for anything.
    #[test]
    fn buttons_are_for_the_sound_alone() {
        let mut keyboards = Keyboards::default();
        let (file, writer) = pipe();
        keyboards.add(&info(DeviceKind::Buttons), file);
        let pressed = [codes::KEY_ENTER, codes::KEY_LEFTMETA, codes::KEY_S, codes::KEY_MUTE].map(|code| (code, 1));
        rustix::io::write(&writer, &records(&pressed)).unwrap();
        assert_eq!(keyboards.read([true]), [Typed::Sound(Turn::Mutes)]);
    }

    /// The glasses' presses come as what they are for, and their keys are for nothing more.
    #[test]
    fn the_glasses_have_no_keys() {
        let mut keyboards = Keyboards::default();
        for kind in [DeviceKind::Buttons, DeviceKind::Keyboard] {
            keyboards.add(&DeviceInfo { glasses: Some("1-1".into()), ..info(kind) }, pipe().0);
        }
        assert_eq!(keyboards.files().count(), 0);
    }

    /// Meta+S is for the menu, wherever the layout has the s, once a press, and with nothing else held.
    #[test]
    fn meta_s_is_for_the_menu() {
        for (mut keymap, [is, is_not]) in [
            (Keymap::default(), [codes::KEY_S, codes::KEY_D]),
            (Keymap::default().other(), [codes::KEY_D, codes::KEY_S]),
        ] {
            let mut keyboard = keyboard();
            let keys = [is_not, is].into_iter().flat_map(|code| [1, 2, 0].map(|value| (code, value)));
            let events = [(codes::KEY_LEFTMETA, 1)].into_iter().chain(keys);
            let events = events.chain([(codes::KEY_LEFTSHIFT, 1), (is, 1)]);
            let typed = events.filter_map(|(code, value)| keyboard.key(event(codes::EV_KEY, code, value), &mut keymap));
            assert_eq!(typed.collect::<Vec<_>>(), [Typed::Menu]);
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
        for keymap in [Keymap::default(), Keymap::default().other()] {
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
        DeviceInfo { id: DeviceId(7), name: "keys".into(), kind, glasses: None }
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
        let typed = [(Key::Tab, false), (Key::Tab, true), (Key::Enter, false)];
        assert_eq!(keyboards.read([true]), typed.map(|(key, repeat)| Typed::Key { key, repeat }));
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
        assert_eq!(keyboards.on_screen(), Some(Keymap::default()));
        for _ in 0..2 {
            keyboards.add(&info(DeviceKind::Keyboard), pipe().0);
        }
        assert_eq!((keyboards.files().count(), keyboards.on_screen()), (1, None));
        // With only some buttons there is none to type with.
        keyboards.add(&info(DeviceKind::Buttons), pipe().0);
        assert_eq!((keyboards.files().count(), keyboards.on_screen()), (1, Some(Keymap::default())));
        keyboards.remove(DeviceId(7));
        assert_eq!((keyboards.files().count(), keyboards.on_screen()), (0, Some(Keymap::default())));
    }
}
