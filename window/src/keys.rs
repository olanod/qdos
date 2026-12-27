//! What the desktop's keys are to the views, in the layout the desktop has.

use panels::Key;
use qdos_shell::views::Typed;
use winit::keyboard::{Key as Pressed, ModifiersState, NamedKey};

/// What a press of `key`, which typed `text`, is with `held` down; or a repeat of one, as
/// `repeat` says. With Ctrl held a few are, for a field's text and to speak. As with qdos's own keyboards, no
/// other is for the views with Ctrl, Alt or the logo key held.
pub fn keys(key: &Pressed, text: Option<&str>, held: ModifiersState, repeat: bool) -> Vec<Typed> {
    let typed = |key| Typed::Key { key, repeat };
    let key = match key {
        // Android names these by what they type.
        Pressed::Character(c) if c == "\n" => &Pressed::Named(NamedKey::Enter),
        Pressed::Character(c) if c == "\t" => &Pressed::Named(NamedKey::Tab),
        Pressed::Character(c) if c == " " => &Pressed::Named(NamedKey::Space),
        key => key,
    };
    let key = match key {
        Pressed::Character(letter) if held == ModifiersState::CONTROL => match letter.to_lowercase().as_str() {
            "a" => Key::All,
            "c" => Key::Copy,
            "x" => Key::Cut,
            "v" => Key::Paste,
            "z" => Key::Undo,
            _ => return Vec::new(),
        },
        Pressed::Named(NamedKey::Space) if held - ModifiersState::SHIFT == ModifiersState::CONTROL => {
            return if repeat { Vec::new() } else { vec![Typed::speak(held.shift_key())] };
        }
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
            let chars = text.unwrap_or_default().chars().filter(|c| !c.is_control());
            return chars.map(Key::Char).map(typed).collect();
        }
    };
    let key = if repeat { key.repeated() } else { Some(key) };
    key.into_iter().map(typed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech::Language;

    /// The keys that a press or a repeat of `key` is, with `held` down.
    fn pressed(key: Pressed, text: Option<&str>, held: ModifiersState, repeat: bool) -> Vec<Key> {
        let typed = keys(&key, text, held, repeat);
        typed
            .into_iter()
            .map(|typed| if let Typed::Key { key, .. } = typed { key } else { panic!("{typed:?}") })
            .collect()
    }

    /// Text is typed as the desktop's layout has it, accents too; and what is held with a
    /// shortcut's keys is not typed.
    #[test]
    fn keys_are_typed_as_the_desktop_has_them() {
        let none = ModifiersState::empty();
        let typed = |text: &str, held| pressed(Pressed::Character(text.into()), Some(text), held, false);
        assert_eq!(typed("é", none), [Key::Char('é')]);
        assert_eq!(typed("Q", ModifiersState::SHIFT), [Key::Char('Q')]);
        assert_eq!(typed("´x", none), [Key::Char('´'), Key::Char('x')]);
        for held in [ModifiersState::CONTROL, ModifiersState::ALT, ModifiersState::SUPER] {
            assert_eq!(typed("q", held), []);
            assert_eq!(pressed(Pressed::Named(NamedKey::Tab), Some("\t"), held, false), []);
        }
        assert_eq!(pressed(Pressed::Dead(Some('´')), None, none, false), []);
        assert_eq!(pressed(Pressed::Named(NamedKey::F1), None, none, false), []);
        assert_eq!(typed("\u{8}a\u{7f}", none), [Key::Char('a')], "no control characters");
    }

    /// Android's Enter, Tab and Space are those keys, though it names them by what they type.
    #[test]
    fn a_key_may_be_named_by_what_it_types() {
        let press = |typed: &str, held| pressed(Pressed::Character(typed.into()), Some(typed), held, false);
        let keys = ["\n", "\t", " "].map(|typed| press(typed, ModifiersState::empty()));
        assert_eq!(keys, [[Key::Enter], [Key::Tab], [Key::Space]]);
        assert_eq!(press("\t", ModifiersState::SHIFT), [Key::BackTab]);
    }

    /// Ctrl's keys for a text are those of the letters typed, with caps lock too, and with no
    /// other key held.
    #[test]
    fn ctrl_copies_and_pastes() {
        let ctrl = ModifiersState::CONTROL;
        let press = |letter: &str, held| pressed(Pressed::Character(letter.into()), None, held, false);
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
        let typed = |held, repeat| keys(&space, Some(" "), held, repeat);
        assert_eq!(typed(ctrl, false), [Typed::Speak(Language::ENGLISH)]);
        assert_eq!(typed(ctrl | ModifiersState::SHIFT, false), [Typed::Speak(Language::SPANISH)]);
        assert_eq!([typed(ctrl, true), typed(ctrl | ModifiersState::ALT, false)], [[], []]);
    }

    /// A key held presses or pastes once, and moves on, or types, as it repeats.
    #[test]
    fn a_key_held_presses_once() {
        let paste = |repeat| pressed(Pressed::Character("v".into()), None, ModifiersState::CONTROL, repeat);
        assert_eq!([paste(false), paste(true)], [vec![Key::Paste], vec![]]);
        let held = |key, repeat| pressed(Pressed::Named(key), None, ModifiersState::empty(), repeat);
        assert_eq!([held(NamedKey::Enter, false), held(NamedKey::Enter, true)], [vec![Key::Enter], vec![]]);
        assert_eq!([held(NamedKey::Space, false), held(NamedKey::Space, true)], [[Key::Space], [Key::Char(' ')]]);
        assert_eq!([held(NamedKey::ArrowDown, false), held(NamedKey::ArrowDown, true)], [[Key::Down]; 2]);
    }
}
