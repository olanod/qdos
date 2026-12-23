//! What the user types in the view's fields. A field shows its text as it is typed, over
//! what the document says: no layout is made for a key. The app is told of the whole text
//! once there is room, however many keys that took, and its word shows again once it has
//! answered the last ([`Given`]).
//!
//! What is typed is the user's own, and never logged.

use std::collections::BTreeMap;

use s4_protocol::NodeId;

use crate::{Kept, Key, Target, kept::Given, layout::Version};

/// The most bytes a user types in a field. S4 bounds only a message, 64 KiB over a conduit,
/// which the app's whole document is to fit, the text in it.
pub(crate) const MAX_TYPED: usize = 4096;

/// What [`Kept`] keeps of it.
#[derive(Default)]
pub(crate) struct Typing {
    /// The text of each field typed in.
    pub texts: BTreeMap<NodeId, Given<String>>,
    /// How many bytes of its text are after the caret, in the field with the focus: so it
    /// stays at the end of a text that the app changes.
    pub after: usize,
    /// Whether the user is typing: from a select of a field, or the first key that types or
    /// moves the caret there, until Escape, Enter, a key or a select that takes the focus to
    /// what is no field, or a select in another view. Nothing else ends it, as they may not
    /// have seen it: until then the keys are for this view, wherever the head turns, and for
    /// none if the field or the app has gone, and neither the gaze nor the app moves the focus.
    pub on: bool,
}

impl Kept {
    /// Whether the user is typing in the view, as `Typing::on` has it.
    pub fn typing(&self) -> bool {
        self.typing.on
    }

    /// Moves the focus to `target`, which the gaze rested on, unless the user is typing, or has
    /// something open that it is not in.
    pub fn rest_on(&mut self, target: Target) {
        if !self.typing.on && (!self.any_opened() || self.holds(target)) {
            self.focus_on(Some(target));
        }
    }

    /// Takes it that the user types from now in what has the focus, or no more in the view.
    pub fn set_typing(&mut self, on: bool) {
        self.redraw |= self.typing.on != on;
        self.moved |= on;
        self.typing.on = on;
    }

    /// The text of the field `node`: what was typed in it, or else its `value` in the
    /// document.
    pub(crate) fn text<'a>(&'a self, node: NodeId, value: &'a str) -> &'a str {
        self.typing.texts.get(&node).map_or(value, |given| &given.value)
    }

    /// How many bytes of its text are after the caret of `node`, if the user is typing there.
    pub(crate) fn caret(&self, node: NodeId) -> Option<usize> {
        self.focus().filter(|focus| self.typing.on && focus.node == node).map(|_| self.typing.after)
    }

    /// Types `key` in the field `node`, which has the focus and is `value` in the document
    /// `typed_in`: whether it is a key that types.
    pub(crate) fn type_key(&mut self, node: NodeId, value: &str, typed_in: Version, key: Key) -> bool {
        let was = self.text(node, value);
        let Some((text, after)) = edited(was, self.typing.after, key) else { return false };
        if text != was {
            self.typing.texts.insert(node, Given::new(text, typed_in));
        }
        (self.typing.after, self.typing.on, self.moved) = (after, true, true);
        true
    }
}

/// Where the caret is in `text`, before its last `after` bytes, or as near as a character
/// starts.
pub(crate) fn caret(text: &str, after: usize) -> usize {
    text.floor_char_boundary(text.len().saturating_sub(after))
}

/// `text` once `key` is typed at its caret, before its last `after` bytes, and how many are
/// after it then; none if it is not a key that types.
fn edited(text: &str, after: usize, key: Key) -> Option<(String, usize)> {
    let (before, rest) = text.split_at_checked(caret(text, after))?;
    let but_last = before.char_indices().next_back().map_or("", |(last, _)| before.get(..last).unwrap_or_default());
    let mut but_first = rest.chars();
    but_first.next();
    let but_first = but_first.as_str();
    let typed = |c: char| {
        let room = text.len() + c.len_utf8() <= MAX_TYPED;
        (if room { [before, c.encode_utf8(&mut [0; 4]), rest].concat() } else { text.into() }, rest.len())
    };
    Some(match key {
        Key::Char(c) => typed(c),
        Key::Space => typed(' '),
        Key::Backspace => ([but_last, rest].concat(), rest.len()),
        Key::Delete => ([before, but_first].concat(), but_first.len()),
        Key::Left => (text.into(), text.len() - but_last.len()),
        Key::Right => (text.into(), but_first.len()),
        Key::Home => (text.into(), text.len()),
        Key::End => (text.into(), 0),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `keys` typed in `text`, from its end; `|` is where the caret is then.
    fn typed(text: &str, keys: &[Key]) -> String {
        let (text, after) =
            keys.iter().fold((text.to_string(), 0), |(text, after), &key| edited(&text, after, key).unwrap());
        let (before, rest) = text.split_at(caret(&text, after));
        format!("{before}|{rest}")
    }

    /// Each key types at the caret, or moves it, a character at a time, stopping at the ends.
    #[test]
    fn keys_edit_at_the_caret() {
        use Key::{Backspace, Char, Delete, End, Home, Left, Right, Space};
        for (keys, text) in [
            (&[][..], "né€|"),
            (&[Char('x'), Space, Char('y')], "né€x y|"),
            (&[Left, Char('x')], "néx|€"),
            (&[Left, Left, Backspace], "|é€"),
            (&[Backspace, Backspace, Backspace, Backspace], "|"),
            (&[Delete, Right], "né€|"),
            (&[Home, Left, Delete, Delete], "|€"),
            (&[Home, Right, Delete], "n|€"),
            (&[Home, Char('x'), End, Char('y')], "xné€y|"),
        ] {
            assert_eq!(typed("né€", keys), text, "{keys:?}");
        }
        for key in [Key::Tab, Key::BackTab, Key::Up, Key::Down, Key::Enter, Key::Escape, Key::Select] {
            assert_eq!(edited("né€", 0, key), None);
        }
    }

    /// The caret is at a character, wherever the app's text puts it, and nothing is typed
    /// past the most there may be.
    #[test]
    fn any_text_can_be_edited() {
        assert_eq!([0, 1, 2, 3, 9].map(|after| caret("a€", after)), [4, 1, 1, 1, 0]);
        let text = "x".repeat(MAX_TYPED - 1);
        assert_eq!(typed(&text, &[Key::Char('é')]), format!("{text}|"));
        assert_eq!(typed(&text, &[Key::Char('y'), Key::Space]), format!("{text}y|"));
    }
}
