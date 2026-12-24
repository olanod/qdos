//! What the desktop's keys are to the views, in the layout the desktop has.

use panels::Key;
use winit::keyboard::{Key as Pressed, ModifiersState, NamedKey};

/// What a press of `key`, which typed `text`, is with `held` down; or a repeat of one, as
/// `repeat` says. With Ctrl held a few are, for a field's text. As with qdos's own keyboards, no
/// other is for the views with Ctrl, Alt or the logo key held.
pub fn keys(key: &Pressed, text: Option<&str>, held: ModifiersState, repeat: bool) -> Vec<Key> {
    let key = match key {
        Pressed::Character(letter) if held == ModifiersState::CONTROL => match letter.to_lowercase().as_str() {
            "a" => Key::All,
            "c" => Key::Copy,
            "x" => Key::Cut,
            "v" => Key::Paste,
            "z" => Key::Undo,
            _ => return Vec::new(),
        },
        _ if held.intersects(ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER) => {
            return Vec::new();
        }
        Pressed::Named(NamedKey::Enter) => Key::Enter,
        Pressed::Named(NamedKey::Escape) => Key::Escape,
        Pressed::Named(NamedKey::Space) => Key::Space,
        Pressed::Named(NamedKey::Tab) if held.shift_key() => Key::BackTab,
        Pressed::Named(NamedKey::Tab) => Key::Tab,
        Pressed::Named(NamedKey::ArrowUp) => Key::Up,
        Pressed::Named(NamedKey::ArrowDown) => Key::Down,
        Pressed::Named(NamedKey::ArrowLeft) => Key::Left,
        Pressed::Named(NamedKey::ArrowRight) => Key::Right,
        Pressed::Named(NamedKey::Home) => Key::Home,
        Pressed::Named(NamedKey::End) => Key::End,
        Pressed::Named(NamedKey::PageUp) => Key::PageUp,
        Pressed::Named(NamedKey::PageDown) => Key::PageDown,
        Pressed::Named(NamedKey::Backspace) => Key::Backspace,
        Pressed::Named(NamedKey::Delete) => Key::Delete,
        _ => {
            // As many as were typed: an accent that fits no letter comes with the next one.
            let typed = text.unwrap_or_default().chars().filter(|c| !c.is_control());
            return typed.map(Key::Char).collect();
        }
    };
    let key = if repeat { key.repeated() } else { Some(key) };
    key.into_iter().collect()
}

/// Whether a press of `key` with `held` down, no `repeat` of one, has the user speak; and if so,
/// whether in the other language.
pub fn speaks(key: &Pressed, held: ModifiersState, repeat: bool) -> Option<bool> {
    let speaks = *key == Pressed::Named(NamedKey::Space) && held - ModifiersState::SHIFT == ModifiersState::CONTROL;
    (speaks && !repeat).then_some(held.shift_key())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text is typed as the desktop's layout has it, accents too; and what is held with a
    /// shortcut's keys is not typed.
    #[test]
    fn keys_are_typed_as_the_desktop_has_them() {
        let none = ModifiersState::empty();
        let typed = |text: &str, held| keys(&Pressed::Character(text.into()), Some(text), held, false);
        assert_eq!(typed("é", none), [Key::Char('é')]);
        assert_eq!(typed("Q", ModifiersState::SHIFT), [Key::Char('Q')]);
        assert_eq!(typed("´x", none), [Key::Char('´'), Key::Char('x')]);
        for held in [ModifiersState::CONTROL, ModifiersState::ALT, ModifiersState::SUPER] {
            assert_eq!(typed("q", held), []);
            assert_eq!(keys(&Pressed::Named(NamedKey::Tab), Some("\t"), held, false), []);
        }
        assert_eq!(keys(&Pressed::Dead(Some('´')), None, none, false), []);
        assert_eq!(keys(&Pressed::Named(NamedKey::F1), None, none, false), []);
        assert_eq!(typed("\u{8}a\u{7f}", none), [Key::Char('a')], "no control characters");
    }

    /// Ctrl's keys for a text are those of the letters typed, with caps lock too, and with no
    /// other key held.
    #[test]
    fn ctrl_copies_and_pastes() {
        let ctrl = ModifiersState::CONTROL;
        let press = |letter: &str, held| keys(&Pressed::Character(letter.into()), None, held, false);
        let all = ["a", "c", "x", "V", "z"].map(|letter| press(letter, ctrl));
        assert_eq!(all.concat(), [Key::All, Key::Copy, Key::Cut, Key::Paste, Key::Undo]);
        for held in [ModifiersState::ALT, ModifiersState::SHIFT, ModifiersState::SUPER] {
            assert_eq!(press("v", ctrl | held), []);
        }
    }

    /// Ctrl+Space has the user speak, with Shift in the other language, once a press, and types nothing.
    #[test]
    fn ctrl_space_has_the_user_speak() {
        let (ctrl, space) = (ModifiersState::CONTROL, Pressed::Named(NamedKey::Space));
        assert_eq!(speaks(&space, ctrl, false), Some(false));
        assert_eq!(speaks(&space, ctrl | ModifiersState::SHIFT, false), Some(true));
        assert_eq!(keys(&space, Some(" "), ctrl, false), []);
        for (held, repeat) in [(ctrl, true), (ctrl | ModifiersState::ALT, false), (ModifiersState::SHIFT, false)] {
            assert_eq!(speaks(&space, held, repeat), None);
        }
        assert_eq!(speaks(&Pressed::Character("c".into()), ctrl, false), None);
    }

    /// A key held presses or pastes once, and moves on, or types, as it repeats.
    #[test]
    fn a_key_held_presses_once() {
        let paste = |repeat| keys(&Pressed::Character("v".into()), None, ModifiersState::CONTROL, repeat);
        assert_eq!([paste(false), paste(true)], [vec![Key::Paste], vec![]]);
        let held = |key, repeat| keys(&Pressed::Named(key), None, ModifiersState::empty(), repeat);
        assert_eq!([held(NamedKey::Enter, false), held(NamedKey::Enter, true)], [vec![Key::Enter], vec![]]);
        assert_eq!([held(NamedKey::Space, false), held(NamedKey::Space, true)], [[Key::Space], [Key::Char(' ')]]);
        assert_eq!([held(NamedKey::ArrowDown, false), held(NamedKey::ArrowDown, true)], [[Key::Down]; 2]);
    }
}
