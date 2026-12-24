//! What the user types in the view's fields. A field shows its text as it is typed, over
//! what the document says: no layout is made for a key. The app is told of the whole text
//! once there is room, however many keys that took, and its word shows again once it has
//! answered the last ([`Given`]).
//!
//! What is typed is the user's own, and never logged.

use s4_protocol::NodeId;

use crate::{
    Kept, Key, Layout,
    kept::Given,
    layout::{Field, Holds, Version},
    lines,
};

/// The most bytes a user types in a field. S4 bounds only a message, 64 KiB over a conduit,
/// which the app's whole document is to fit, the text in it.
pub(crate) const MAX_TYPED: usize = 4096;

/// What [`Kept`] keeps of it, beside the texts.
#[derive(Default)]
pub(crate) struct Typing {
    /// Where the caret is, in the field with the focus.
    pub caret: Caret,
    /// Whether the user is typing: from a select of a field, or the first key that types or
    /// moves the caret there, until Escape, Enter where it begins no line, a key or a select
    /// that takes the focus to what is no field, or a select in another view. Nothing else ends
    /// it, as they may not have seen it: until then the keys are for this view, wherever the head
    /// turns, and neither the gaze nor the app moves the focus. Once the field has gone
    /// ([`Layout::field_gone`](crate::Layout::field_gone)) the next press ends it, whichever it is,
    /// and is lost.
    pub on: bool,
}

/// A caret in a text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Caret {
    /// How many bytes of the text are after it: so it stays at the end of one that the app
    /// changes.
    pub after: usize,
    /// How far along the lines ↑ and ↓ keep it, in ems, once one of them moved it.
    pub along: Option<f32>,
    /// Whether all of the text is selected, for the next that is typed to take its place.
    pub selected: bool,
}

impl Kept {
    /// Whether the user is typing in the view, as `Typing::on` has it.
    pub fn typing(&self) -> bool {
        self.typing.on
    }

    /// Takes it that the user types from now in what has the focus, or no more in the view.
    pub fn set_typing(&mut self, on: bool) {
        self.redraw |= self.typing.on != on;
        self.moved |= on;
        (self.typing.on, self.typing.caret.selected) = (on, false);
    }

    /// The text of the field `node`: what was typed in it, or else its `value` in the
    /// document.
    pub(crate) fn text<'a>(&'a self, node: NodeId, value: &'a str) -> &'a str {
        self.texts.get(&node).map_or(value, |given| &given.value)
    }

    /// What is before the caret of the field of `layout` that the user is typing in, if it ends
    /// there, or a word may; nothing of a password, nor of what is selected.
    pub fn before_caret<'a>(&'a self, layout: &'a Layout) -> Option<&'a str> {
        let node = self.focus()?.node;
        let field = layout.field(node).filter(|field| field.holds != Holds::Secret)?;
        let text = self.text(node, &field.value);
        let at = self.caret(node).filter(|caret| !caret.selected)?;
        let (before, after) = text.split_at_checked(caret(text, at.after))?;
        (!after.starts_with(char::is_alphanumeric)).then_some(before)
    }

    /// The caret of `node`, if the user is typing there.
    pub(crate) fn caret(&self, node: NodeId) -> Option<Caret> {
        self.focus().filter(|focus| self.typing.on && focus.node == node).map(|_| self.typing.caret)
    }

    /// Types `key` in `field`, the node `node`, which has the focus, in the document
    /// `typed_in`: whether it is a key that types there. ↑ and ↓ do once the user is typing,
    /// and else go past it.
    pub(crate) fn type_key(&mut self, node: NodeId, field: &Field, typed_in: Version, key: Key) -> bool {
        if matches!(key, Key::Up | Key::Down) && !self.typing.on {
            return false;
        }
        let was = self.text(node, &field.value);
        let width = (field.holds == Holds::Lines).then_some(field.width);
        let Some((text, caret)) = edited(was, self.typing.caret, width, key) else { return false };
        self.typed(node, field, typed_in, text, caret);
        true
    }

    /// Puts `text` at the caret in `field`, all of it at once: the line breaks in it submit
    /// nothing, and are spaces where the field has one line. With no text in it, it is no paste.
    pub(crate) fn paste(&mut self, node: NodeId, field: &Field, typed_in: Version, text: &str) {
        // No more of it than could fit, before any work on it.
        let text = text.get(..text.floor_char_boundary(MAX_TYPED)).unwrap_or_default();
        let text: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter_map(|c| match c {
                '\n' | '\r' if field.holds == Holds::Lines => Some('\n'),
                '\n' | '\r' | '\t' => Some(' '),
                _ => (!c.is_control()).then_some(c),
            })
            .collect();
        if text.is_empty() {
            return;
        }
        let (text, caret) = put(self.text(node, &field.value), self.typing.caret, &text);
        self.typed(node, field, typed_in, text, caret);
    }

    /// Takes it that the user typed, for `text` to be in `field` with the caret there.
    fn typed(&mut self, node: NodeId, field: &Field, typed_in: Version, text: String, caret: Caret) {
        if text != self.text(node, &field.value) {
            self.texts.insert(node, Given::new(text, typed_in));
        }
        (self.typing.caret, self.typing.on, self.moved) = (caret, true, true);
    }

    /// The text selected in `field`, the node `node`, which may be copied: none of a password.
    pub(crate) fn copied<'a>(&'a self, node: NodeId, field: &'a Field) -> Option<&'a str> {
        self.caret(node).filter(|caret| caret.selected && field.holds != Holds::Secret)?;
        Some(self.text(node, &field.value)).filter(|text| !text.is_empty())
    }
}

/// Where the caret is in `text`, before its last `after` bytes, or as near as a character
/// starts.
pub(crate) fn caret(text: &str, after: usize) -> usize {
    text.floor_char_boundary(text.len().saturating_sub(after))
}

/// `text` with `what` at the caret `from`, as much of it as there is room for, or in place of
/// all if that is selected; and where the caret is then.
fn put(text: &str, from: Caret, what: &str) -> (String, Caret) {
    let (before, rest) = text.split_at_checked(caret(text, from.after)).filter(|_| !from.selected).unwrap_or_default();
    let room = MAX_TYPED.saturating_sub(before.len() + rest.len());
    let what = what.get(..what.floor_char_boundary(room)).unwrap_or_default();
    ([before, what, rest].concat(), Caret { after: rest.len(), ..Caret::default() })
}

/// `text` once `key` is typed at the caret `from`, and where the caret is then; none if it is
/// not a key that types. If it holds lines, they are `width` ems wide.
fn edited(text: &str, from: Caret, width: Option<f32>, key: Key) -> Option<(String, Caret)> {
    let at = caret(text, from.after);
    let (before, rest) = text.split_at_checked(at)?;
    let but_last = before.char_indices().next_back().map_or("", |(last, _)| before.get(..last).unwrap_or_default());
    let mut but_first = rest.chars();
    but_first.next();
    let but_first = but_first.as_str();
    let typed = |c: char| Some(put(text, from, c.encode_utf8(&mut [0; 4])));
    let (text, after) = match (key, width) {
        (Key::All, _) => return Some((text.into(), Caret { selected: true, ..Caret::default() })),
        (Key::Up | Key::Down | Key::Home | Key::End, Some(width)) => {
            let (at, along) = lines::moved(text, width, at, from.along, key)?;
            return Some((text.into(), Caret { after: text.len() - at, along, selected: false }));
        }
        (Key::Enter, Some(_)) => return typed('\n'),
        (Key::Char(c), _) => return typed(c),
        (Key::Space, _) => return typed(' '),
        (Key::Backspace | Key::Delete, _) if from.selected => (String::new(), 0),
        (Key::Left, _) if from.selected => (text.into(), text.len()),
        (Key::Backspace, _) => ([but_last, rest].concat(), rest.len()),
        (Key::Delete, _) => ([before, but_first].concat(), but_first.len()),
        (Key::Left, _) => (text.into(), text.len() - but_last.len()),
        (Key::Right, _) => (text.into(), but_first.len()),
        (Key::Home, _) => (text.into(), text.len()),
        (Key::End, _) => (text.into(), 0),
        _ => return None,
    };
    Some((text, Caret { after, ..Caret::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `keys` typed in `text`, from its end; `|` is where the caret is then.
    fn typed(text: &str, keys: &[Key]) -> String {
        typed_in(text, None, keys)
    }

    /// `keys` typed in `text`, in lines of a `width` if it is given.
    fn typed_in(text: &str, width: Option<f32>, keys: &[Key]) -> String {
        let step = |(text, caret): (String, _), &key| edited(&text, caret, width, key).unwrap();
        let (text, Caret { after, .. }) = keys.iter().fold((text.into(), Caret::default()), step);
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
            assert_eq!(edited("né€", Caret::default(), None, key), None);
        }
    }

    /// What is typed takes the place of all once that is selected; an arrow only goes to that end
    /// of it, and it is selected no more.
    #[test]
    fn all_is_selected_until_the_next_key() {
        use Key::{All, Backspace, Char, Delete, Left, Right, Space};
        for (keys, text) in [
            (&[All, Char('x'), Char('y')][..], "xy|"),
            (&[Left, All, Space], " |"),
            (&[All, Backspace], "|"),
            (&[Left, All, Delete, Char('x')], "x|"),
            (&[All, Left, Char('x')], "x|né€"),
            (&[Left, All, Right, Char('x')], "né€x|"),
        ] {
            assert_eq!(typed("né€", keys), text, "{keys:?}");
        }
        let full = "x".repeat(MAX_TYPED);
        assert_eq!(typed(&full, &[All, Char('y')]), "y|");
    }

    /// ↑ and ↓ keep to where the caret was along the lines only until another key types or moves
    /// it.
    #[test]
    fn a_line_is_gone_along_from_where_the_caret_is() {
        use Key::{Backspace, Char, Left, Up};
        for (keys, text) in [
            (&[Up, Up][..], "mmmmmm|\nm\nmmmmmm"),
            (&[Up, Char('m'), Up], "mm|mmmm\nmm\nmmmmmm"),
            (&[Up, Left, Up], "|mmmmmm\nm\nmmmmmm"),
            (&[Up, Backspace, Up], "|mmmmmm\n\nmmmmmm"),
        ] {
            assert_eq!(typed_in("mmmmmm\nm\nmmmmmm", Some(9.0), keys), text, "{keys:?}");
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
