//! Keys, from the keyboards the system gives the shell (the `input` grant), each
//! as its device's file, read-only, and from the glasses, whose select is Enter
//! (`device`). They go to the view on the panel ahead, whose thread moves its
//! focus and presses what is focused (`views`).
//!
//! The shell's own minimal key model, until S4's keyboard navigator:
//! - **Tab and Shift+Tab** move the focus to the next or previous button or
//!   list, in the order of the tree, round from the last to the first. A list is
//!   one stop, entered at its selected row, or else its first.
//! - **The arrows** move among the focused list's rows, ↓ and → to the next, ↑
//!   and ← to the previous, stopping at the ends; on a button they do nothing.
//! - **Enter or Space** presses the focused target, once a press, if it shows: a
//!   button is activated, a list's row selected.
//!
//! Tab and the arrows repeat as the kernel repeats them. With Ctrl, Alt or Meta
//! down, no key is the model's, so Alt+Tab is not Tab. Focus moved to another
//! button or list is reported to the app, as S4's clients do. Presses and
//! reports are best-effort: one that finds the conduit full, or that a patch
//! made stale, is dropped.
//!
//! The gaze moves the focus too, only once it comes on a target anew and rests
//! there: held still, it never takes the focus, so whichever moved it last wins
//! (`views`). Only Enter or Space presses.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use panels::{Rect, Target};
use qdos::input::{DeviceId, DeviceInfo, DeviceKind};
use rusty_input::{InputEvent, KeyState, codes};
use s4_conduit::s4_protocol::{Identifier, NodeId, UiEvent, Value};

/// What a key asks of the focus of the view ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Tab,
    /// Shift+Tab.
    BackTab,
    /// ↓ or →.
    Down,
    /// ↑ or ←.
    Up,
    /// Enter, the keypad's too, Space, or the glasses' select.
    Enter,
}

/// Each key, at its byte.
const KEYS: [Key; 5] = [Key::Tab, Key::BackTab, Key::Down, Key::Up, Key::Enter];

impl Key {
    /// The key as a byte, which [`Key::from_byte`] takes back.
    pub fn byte(self) -> u8 {
        self as u8
    }

    pub fn from_byte(byte: u8) -> Option<Key> {
        KEYS.get(usize::from(byte)).copied()
    }
}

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
            (codes::KEY_DOWN | codes::KEY_RIGHT, _) => Some(Key::Down),
            (codes::KEY_UP | codes::KEY_LEFT, _) => Some(Key::Up),
            (codes::KEY_ENTER | codes::KEY_KPENTER | codes::KEY_SPACE, KeyState::Pressed) => Some(Key::Enter),
            _ => None,
        }
    }
}

/// Where `key` moves the focus from `focus`, among `targets` in the order of the
/// tree, as the model has it; a list is entered where `entry` says, or else at
/// its first row. From no focus, or one not among them, Tab goes to the first
/// stop and Shift+Tab to the last.
pub fn moved(
    targets: &[(Target, Option<Rect>)],
    entry: impl Fn(NodeId) -> Option<Target>,
    focus: Option<Target>,
    key: Key,
) -> Option<Target> {
    let targets = targets.iter().map(|&(target, _)| target);
    match key {
        Key::Enter => focus,
        Key::Tab | Key::BackTab => {
            // Each button, and each list, its first row.
            let mut stops: Vec<Target> = targets.collect();
            stops.dedup_by_key(|target| node(*target));
            let last = stops.len().checked_sub(1)?;
            let at = focus.and_then(|focus| stops.iter().position(|&stop| node(stop) == node(focus)));
            let to = match (key, at) {
                (Key::Tab, Some(at)) if at < last => at + 1,
                (Key::Tab, _) => 0,
                (_, Some(at)) if at > 0 => at - 1,
                _ => last,
            };
            stops.get(to).map(|&stop| match stop {
                Target::Button(_) => stop,
                Target::Row { list, .. } => entry(list).unwrap_or(stop),
            })
        }
        Key::Up | Key::Down => {
            let Some(focused @ Target::Row { list, .. }) = focus else { return focus };
            let rows: Vec<Target> = targets.filter(|&target| node(target) == list).collect();
            let Some(at) = rows.iter().position(|&row| row == focused) else { return focus };
            let to = if key == Key::Down { at + 1 } else { at.saturating_sub(1) };
            rows.get(to).or(rows.last()).copied()
        }
    }
}

/// What pressing `target` sends its app: a button is activated, a list's row
/// selected, by its index.
pub fn press(target: Target) -> Option<UiEvent> {
    Some(match target {
        Target::Button(node) => UiEvent::Activate { node },
        Target::Row { list, index } => {
            UiEvent::Action { node: list, name: Identifier::new("selected").ok()?, value: Value::from(index) }
        }
    })
}

/// The report of the focus moved `from` one target `to` another, once its node
/// is another.
pub fn report(from: Option<Target>, to: Option<Target>) -> Option<UiEvent> {
    let [from, to] = [from, to].map(|target| target.map(node));
    (from != to).then_some(UiEvent::Focus { node: to })
}

/// The node `target` is: a button, or a row's list.
fn node(target: Target) -> NodeId {
    match target {
        Target::Button(node) | Target::Row { list: node, .. } => node,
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

    #[test]
    fn a_key_is_a_byte() {
        for key in KEYS {
            assert_eq!(Key::from_byte(key.byte()), Some(key));
        }
        assert!((KEYS.len() as u8..=u8::MAX).all(|byte| Key::from_byte(byte).is_none()));
    }

    /// Tab and the arrows move on a press and on each repeat, Enter and Space on
    /// a press alone; Tab with either Shift down goes back. Anything else, or a
    /// value no key has, is no key.
    #[test]
    fn keys_are_read_as_the_model_has_them() {
        let mut keyboard = keyboard();
        let (tab, enter, space, keypad) = (codes::KEY_TAB, codes::KEY_ENTER, codes::KEY_SPACE, codes::KEY_KPENTER);
        let events = [(tab, 1), (tab, 2), (tab, 0), (enter, 1), (enter, 2), (enter, 0), (space, 1), (keypad, 1)];
        assert_eq!(typed(&mut keyboard, &events), [Key::Tab, Key::Tab, Key::Enter, Key::Enter, Key::Enter]);
        let arrows = [codes::KEY_DOWN, codes::KEY_RIGHT, codes::KEY_UP, codes::KEY_LEFT].map(|code| (code, 2));
        assert_eq!(typed(&mut keyboard, &arrows), [Key::Down, Key::Down, Key::Up, Key::Up]);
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

    /// Tab and Shift+Tab go round the buttons and lists, a list entered where it
    /// says, or else at its first row; the arrows walk the focused list's rows,
    /// stopping at the ends, and do nothing on a button or with no focus.
    #[test]
    fn the_focus_moves_among_buttons_lists_and_rows() {
        let row = |list, index| Some(Target::Row { list, index });
        let (first, last) = (Some(Target::Button(1)), Some(Target::Button(4)));
        let order = [first, row(2, 0), row(2, 1), row(2, 2), row(3, 0), row(3, 1), last];
        let targets = order.map(|target| (target.unwrap(), None));
        // List 2 is entered at its selected row, 1; list 3 says none.
        let entry = |list| (list == 2).then_some(Target::Row { list, index: 1 });
        let moves = [
            (None, Key::Tab, first),
            (None, Key::BackTab, last),
            (Some(Target::Button(9)), Key::Tab, first),
            (first, Key::Tab, row(2, 1)),
            (row(2, 2), Key::Tab, row(3, 0)),
            (row(3, 1), Key::Tab, last),
            (last, Key::Tab, first),
            (first, Key::BackTab, last),
            (last, Key::BackTab, row(3, 0)),
            (row(3, 1), Key::BackTab, row(2, 1)),
            (row(2, 0), Key::Down, row(2, 1)),
            (row(2, 2), Key::Down, row(2, 2)),
            (row(2, 1), Key::Up, row(2, 0)),
            (row(2, 0), Key::Up, row(2, 0)),
            (row(3, 1), Key::Up, row(3, 0)),
            (first, Key::Down, first),
            (None, Key::Up, None),
            (row(2, 1), Key::Enter, row(2, 1)),
            (None, Key::Enter, None),
        ];
        for (from, key, to) in moves {
            assert_eq!(moved(&targets, entry, from, key), to, "{from:?} {key:?}");
        }
        assert_eq!(moved(&[], entry, first, Key::Tab), None);
    }

    /// A press activates a button, and selects a row in its list, by its index; a
    /// report says the node focused, once it is another.
    #[test]
    fn presses_and_reports() {
        let (button, row, next_row) =
            (Target::Button(3), Target::Row { list: 4, index: 11 }, Target::Row { list: 4, index: 12 });
        assert_eq!(press(button), Some(UiEvent::Activate { node: 3 }));
        let name = Identifier::new("selected").unwrap();
        assert_eq!(press(row), Some(UiEvent::Action { node: 4, name, value: Value::from(11u64) }));
        assert_eq!(report(Some(button), Some(row)), Some(UiEvent::Focus { node: Some(4) }));
        assert_eq!(report(None, Some(button)), Some(UiEvent::Focus { node: Some(3) }));
        assert_eq!(report(Some(button), None), Some(UiEvent::Focus { node: None }));
        assert_eq!(report(Some(row), Some(next_row)), None, "the same list");
        assert_eq!(report(None, None), None);
    }
}
