//! What the desktop's keys are to the views, in the layout the desktop has.

use panels::Key;
use winit::keyboard::{Key as Pressed, ModifiersState, NamedKey};

/// What a press of `key`, which typed `text`, is with `held` down; or a repeat of one, as
/// `repeat` says. As with qdos's own keyboards, Enter and Escape count once a press, Space
/// types when it repeats, and with Ctrl, Alt or the logo key held none is for the views.
pub fn keys(key: &Pressed, text: Option<&str>, held: ModifiersState, repeat: bool) -> Vec<Key> {
    if held.intersects(ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER) {
        return Vec::new();
    }
    let key = match key {
        Pressed::Named(NamedKey::Enter | NamedKey::Escape) if repeat => return Vec::new(),
        Pressed::Named(NamedKey::Enter) => Key::Enter,
        Pressed::Named(NamedKey::Escape) => Key::Escape,
        Pressed::Named(NamedKey::Space) if repeat => Key::Char(' '),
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
    vec![key]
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

    /// A key held presses once, and moves on, or types, as it repeats.
    #[test]
    fn a_key_held_presses_once() {
        let held = |key, repeat| keys(&Pressed::Named(key), None, ModifiersState::empty(), repeat);
        assert_eq!([held(NamedKey::Enter, false), held(NamedKey::Enter, true)], [vec![Key::Enter], vec![]]);
        assert_eq!([held(NamedKey::Space, false), held(NamedKey::Space, true)], [[Key::Space], [Key::Char(' ')]]);
        assert_eq!([held(NamedKey::ArrowDown, false), held(NamedKey::ArrowDown, true)], [[Key::Down]; 2]);
    }
}
