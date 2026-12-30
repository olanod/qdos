//! The lines of a text that is typed in, and where the caret goes in them. They break where
//! [`wrap`](crate::Weight::wrap) breaks a text, but each byte is in one, but for the newlines: the
//! spaces at the ends too, for the caret to be anywhere. And a word wider than a line is
//! broken, for the caret to show.

use std::{iter, ops::Range};

use crate::{Key, breaks, glyph, measure};

/// The lines of `text`, at most `width` ems wide but for the spaces that end them.
pub(crate) fn of(text: &str, width: f32) -> impl Iterator<Item = Range<usize>> {
    let mut next = Some(0);
    iter::from_fn(move || {
        let start = next.take()?;
        let (mut pen, mut space) = (0.0, None);
        for (at, c) in text.get(start..)?.char_indices() {
            if c == '\n' {
                next = Some(start + at + 1);
                return Some(start..start + at);
            }
            let wide = pen + glyph(c).advance;
            if breaks(c) {
                space = Some(at + c.len_utf8());
            } else if wide > width && at > 0 {
                let end = start + space.unwrap_or(at);
                next = Some(end);
                return Some(start..end);
            }
            pen = wide;
        }
        Some(start..text.len())
    })
}

/// Which of `lines` the caret is on, before the byte `at`: where one goes on in the next, on
/// that.
pub(crate) fn on(lines: &[Range<usize>], at: usize) -> usize {
    lines.partition_point(|line| line.start <= at).saturating_sub(1)
}

/// Where `key`, one of ↑, ↓, Home and End, takes the caret in `text` from the byte `at`, and
/// how far along a line ↑ and ↓ keep it, in ems: `along` if it is given, or else where it is.
pub(crate) fn moved(text: &str, width: f32, at: usize, along: Option<f32>, key: Key) -> Option<(usize, Option<f32>)> {
    let lines: Vec<_> = of(text, width).collect();
    let on = on(&lines, at);
    let line = lines.get(on)?;
    let to = match key {
        Key::Home => return Some((line.start, None)),
        Key::End => return Some((end(text, line), None)),
        Key::Up => on.checked_sub(1),
        _ => Some(on + 1),
    };
    let along = along.unwrap_or_else(|| measure(text.get(line.start..at).unwrap_or_default()));
    let Some(to) = to.and_then(|to| lines.get(to)) else { return Some((at, Some(along))) };
    Some((nearest(text, to, along, |c| glyph(c).advance), Some(along)))
}

/// The place for the caret on `line` of `text` that is nearest to as far `along` it, in ems, with each character as
/// `wide` as that says.
pub(crate) fn nearest(text: &str, line: &Range<usize>, along: f32, wide: impl Fn(char) -> f32) -> usize {
    let last = end(text, line);
    let mut pen = 0.0;
    let before = |&(_, c): &(usize, char)| {
        let wide = wide(c);
        pen += wide;
        pen - wide / 2.0 > along
    };
    let mut places = text.get(line.start..last).unwrap_or_default().char_indices();
    places.find(before).map_or(last, |(at, _)| line.start + at)
}

/// The last place for the caret on `line` of `text`: its end, or if the text goes on there
/// in the next, before its last character, mostly the space it breaks at.
fn end(text: &str, line: &Range<usize>) -> usize {
    let goes_on = text.get(line.end..).is_some_and(|rest| !rest.is_empty() && !rest.starts_with('\n'));
    let last = text.get(line.clone()).and_then(|line| line.char_indices().next_back()).filter(|_| goes_on);
    last.map_or(line.end, |(last, _)| line.start + last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Weight;

    /// `text` in lines as wide as `wide`, `|` between them.
    fn broken(text: &str, wide: &str) -> String {
        of(text, measure(wide)).map(|line| &text[line]).collect::<Vec<_>>().join("|")
    }

    /// Every character is on a line, spaces at both ends too, and nothing is wider than one.
    #[test]
    fn lines_have_all_of_a_text() {
        for (text, all) in [
            ("", ""),
            ("one two", "one two"),
            ("one two six", "one two |six"),
            ("one two   six", "one two   |six"),
            ("  one two", "  one |two"),
            ("one\n\ntwo\n", "one||two|"),
        ] {
            assert_eq!(broken(text, "one two"), all, "{text:?}");
        }
        assert_eq!(broken("a né€né€né", "né€né"), "a |né€né|€né");
        assert_eq!(broken("ab\nc", ""), "a|b|c");
    }

    /// They break where a text that only shows does.
    #[test]
    fn lines_break_as_texts_do() {
        let text = "Sow the beans once the last frost is over,\nand water them\n\nin the morning, at the root.";
        for width in [6.0, 9.5, 14.0, 60.0] {
            let shown: Vec<_> = Weight::Regular.wrap(text, width, 0.0).map(|line| line.text).collect();
            assert_eq!(of(text, width).map(|line| text[line].trim_end()).collect::<Vec<_>>(), shown, "{width}");
        }
    }

    /// ↑ and ↓ go to the same place on the next line, past shorter ones too, and stay on the
    /// first and the last; Home and End go to the ends of the line, not of the next.
    #[test]
    fn the_caret_goes_by_lines() {
        use Key::{Down, End, Home, Up};
        // Three lines, the caret at the `|`: "one two ", "six", and "one one".
        for (from, keys, to) in [
            ("one tw|o six\none one", &[Down][..], "one two six|\none one"),
            ("one tw|o six\none one", &[Down, Down], "one two six\none on|e"),
            ("one tw|o six\none one", &[Down, Down, Up, Up], "one tw|o six\none one"),
            ("one tw|o six\none one", &[Up, Up], "one tw|o six\none one"),
            ("one two six\none o|ne", &[Down], "one two six\none o|ne"),
            ("one two six\no|ne one", &[Up], "one two s|ix\none one"),
            ("|one two six\none one", &[End], "one two| six\none one"),
            ("|one two six\none one", &[End, Home], "|one two six\none one"),
            ("one two s|ix\none one", &[Home], "one two |six\none one"),
            ("one two s|ix\none one", &[End], "one two six|\none one"),
            ("one two six\non|e one", &[End], "one two six\none one|"),
        ] {
            let (before, after) = from.split_once('|').unwrap();
            let text = [before, after].concat();
            let step = |(at, along), &key| moved(&text, measure("one one"), at, along, key).unwrap();
            let (before, after) = text.split_at(keys.iter().fold((before.len(), None), step).0);
            assert_eq!(format!("{before}|{after}"), to, "{from:?} {keys:?}");
        }
    }
}
