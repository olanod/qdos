//! What the user types in the view's fields. A field shows its text as it is typed, over
//! what the document says: no layout is made for a key. The app is told of the whole text
//! once there is room, however many keys that took, and its word shows again once it has
//! answered the last ([`Given`]).
//!
//! What the user says goes in as a paste does, a sentence in one step. Until then the words heard so
//! far show at the caret, quieter and underlined, but are not in the text, and the app is told of none:
//! [`Layout::listen`], [`Kept::hears`], [`Layout::said`]. If the user types meanwhile, those words go in
//! first ([`Layout::keep_heard`]), and what becomes of their sentence takes their place ([`Late`]).
//!
//! What is typed or said is the user's own, and never logged.

use std::{borrow::Cow, fmt, mem, ops::Range};

use s4_protocol::NodeId;

use crate::{
    CUT, Kept, Key, Layout, Part,
    kept::Given,
    layout::{Field, Holds, Version},
    lines,
};

/// The most bytes a user types in a field. S4 bounds only a message, 64 KiB over a conduit,
/// which the app's whole document is to fit, the text in it.
pub(crate) const MAX_TYPED: usize = 4096;

/// What the value of a field's node is called, as others are by the action that gives them: how
/// long its text is, for what is another with none.
pub(crate) const TYPED: &str = "typed";

/// The text of a field, and where the user types in it, as a keyboard edits it that keeps a text of its own.
#[derive(Clone, PartialEq, Eq)]
pub struct Written {
    pub text: String,
    /// How many of its bytes are before the caret.
    pub caret: usize,
    /// How many of those, right before it, are selected.
    pub selected: usize,
}

impl Written {
    /// What is selected, and all after it.
    pub fn from_selected(&self) -> Option<&str> {
        self.text.get(self.caret.saturating_sub(self.selected)..)
    }
}

/// Without its text, which is the user's own.
impl fmt::Debug for Written {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Written").finish_non_exhaustive()
    }
}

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
    /// The field with the focus is the one that the user picked to speak in ([`Layout::pick`]): until the
    /// focus leaves it, for whatever reason, it asks for something else, or anything ends the typing
    /// there, though they had typed nothing. It says in what version they did.
    pub picked: Option<Given<()>>,
    /// The words heard so far of a sentence, while the user may speak in the field, and the version
    /// that began in.
    pub heard: Option<Given<String>>,
    /// Where what was said before the last key goes, while that is still to come.
    pub late: Option<Late>,
    pub at_once: Option<AtOnce>,
    /// See [`Kept::knows_names`].
    pub is_name: Option<IsName>,
    /// From where the text shows, as it was drawn last, or is to show once it is there; and how long the text was as it
    /// set out for that, and its caret: it glides only while nothing is typed or heard.
    pub begins: Begins,
    pub glides_as: Option<(usize, Option<Caret>)>,
}

/// From where the text of a field shows that the user types in, if that is longer than what shows of the field.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Begins {
    /// How far a field's one line is moved left, or its lines up, in pixels.
    pub past: f32,
    /// In the first line that shows of many: a byte of the text.
    pub line: usize,
    /// How many rows are cut off above that line, as the field itself is.
    pub above: usize,
}

/// Whether a word has a capital wherever it stands, as a name does, in the language that the user speaks; none if that
/// isn't known.
type IsName = fn(&str) -> Option<bool>;

/// The last text that went in at once, pasted or said, or that took the place of what was selected, or none as the
/// field was cleared: its text and the caret before that, and the text it made.
pub(crate) struct AtOnce {
    was: String,
    caret: Caret,
    made: String,
    goes_on: Option<GoesOn>,
}

impl AtOnce {
    /// The same once the user left the text of the field, for another part of that.
    pub fn left(self) -> AtOnce {
        AtOnce { goes_on: None, ..self }
    }
}

/// What the user goes on with, for as long as the caret is there.
#[derive(Clone, Copy, PartialEq)]
enum GoesOn {
    /// They took out what was selected: what comes next goes in its place, as if it were still there.
    Out(Caret),
    /// They type a word there.
    In(Caret),
}

/// The place of what the user said before a key, or anything else that they did.
pub(crate) struct Late {
    /// The text before it, and the words that were put in there by then.
    before: String,
    put: String,
    /// What they took the place of, and whether it was taken out before that.
    replaced: String,
    is_out: bool,
    /// Whether they cleared the field since, and that with it.
    is_cleared: bool,
    /// Whether the caller has yet to be told that a sentence ends there, and of how many such ends not all has come.
    parts: bool,
    ends: usize,
}

/// What became of what the user said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// All of it is in the field, but for words that the user changed since.
    Whole,
    /// The field is full: only as many of its words are in it as there was room for.
    Cut,
    /// The user may speak no more where they began, and it went nowhere.
    Nowhere,
}

/// A caret in a text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Caret {
    /// How many bytes of the text are after it: so it stays at the end of one that the app
    /// changes.
    pub after: usize,
    /// How far along the lines ↑ and ↓ keep it, in ems, once one of them moved it.
    pub along: Option<f32>,
    /// How many bytes right before it are selected, for the next that is typed to take their place.
    pub selected: usize,
}

impl Kept {
    /// Whether the user is typing in the view, as `Typing::on` has it.
    pub fn typing(&self) -> bool {
        self.typing.on
    }

    /// Whether they are typing, or are heard in a field: the keys are for the view then, wherever they look.
    pub fn is_at_work(&self) -> bool {
        self.typing.on || self.listens()
    }

    /// Takes it that the user types from now in what has the focus, or no more in the view.
    pub fn set_typing(&mut self, on: bool) {
        self.redraw |= self.typing.on != on;
        self.moved |= on;
        (self.typing.on, self.typing.caret.selected) = (on, 0);
        if !on {
            self.unpick();
            self.stop_listening();
        }
    }

    /// Whether the user picked the field with the focus to speak in, and has not left it since, as
    /// `Typing::picked` has it.
    pub fn is_picked(&self) -> bool {
        self.typing.picked.is_some()
    }

    /// Takes it that they left it.
    pub fn unpick(&mut self) {
        self.typing.picked = None;
    }

    /// The text of the field `node`: what was typed in it, or else its `value` in the
    /// document.
    pub(crate) fn text<'a>(&'a self, node: NodeId, value: &'a str) -> &'a str {
        self.texts.get(&node).map_or(value, |given| &given.value)
    }

    /// What is before the caret of the field of `layout` that the user is typing in, and what after it, if the text
    /// ends there, or a word may; nothing of a password, nor while words heard show after it, nor if what comes next
    /// takes the place of what is selected, or of what was taken out there.
    pub fn around_caret<'a>(&'a self, layout: &'a Layout) -> Option<(&'a str, &'a str)> {
        let focus = self.focus().filter(|_| self.typing.heard.as_ref().is_none_or(|heard| heard.value.is_empty()))?;
        let (node, field) = (focus.node, layout.field(focus).filter(|field| field.holds != Holds::Secret)?);
        let text = self.text(node, &field.value);
        let at = self.caret(node).filter(|_| self.from(node, field).1.selected == 0)?;
        let (before, after) = text.split_at_checked(caret(text, at.after))?;
        (!after.starts_with(char::is_alphanumeric)).then_some((before, after))
    }

    /// The field of `layout` that the user is typing in, and what is in it: a password too.
    pub fn written(&self, layout: &Layout) -> Option<(Holds, Written)> {
        let focus = self.focus()?;
        let (caret, field) = (self.caret(focus.node)?, layout.field(focus)?);
        let text = self.text(focus.node, &field.value);
        let marked = marked(text, caret);
        let written = Written { text: text.into(), caret: marked.end, selected: marked.len() };
        Some((field.holds, written))
    }

    /// The caret of `node`, if the user is typing there.
    pub(crate) fn caret(&self, node: NodeId) -> Option<Caret> {
        self.focus().filter(|focus| self.typing.on && focus.node == node).map(|_| self.typing.caret)
    }

    /// Has the caret go before the byte `to` of the text of `field`, the node `node`, which the user is typing in.
    pub(crate) fn caret_to(&mut self, node: NodeId, field: &Field, to: usize) {
        let after = self.text(node, &field.value).len().saturating_sub(to);
        (self.typing.caret, self.moved) = (Caret { after, ..Caret::default() }, true);
    }

    /// Selects the word of `field`, the node `node`, that the caret is in or beside, if there is one; or all of a
    /// password, as one word of it would show where that is.
    pub(crate) fn mark(&mut self, node: NodeId, field: &Field) {
        let text = self.text(node, &field.value);
        let is_secret = field.holds == Holds::Secret;
        let word = if is_secret { Some(0..text.len()) } else { word(text, caret(text, self.typing.caret.after)) };
        if let Some(Range { start, end }) = word {
            let caret = Caret { after: text.len() - end, along: None, selected: end - start };
            (self.typing.caret, self.moved) = (caret, true);
        }
    }

    /// Types `key` in `field`, the node `node`, which has the focus, in the document
    /// `typed_in`: whether it is a key that types there. ↑ and ↓ do once the user is typing, and
    /// take a number up or down; and else go past it.
    pub(crate) fn type_key(&mut self, node: NodeId, field: &Field, typed_in: Version, key: Key) -> bool {
        let types = matches!(key, Key::Char(c) if !c.is_whitespace());
        let takes_out = matches!(key, Key::Backspace | Key::Delete);
        let goes_on = Some(GoesOn::In(self.typing.caret));
        let is_in = self.at_once(node, field).is_some_and(|last| last.goes_on == goes_on);
        let now = (self.text(node, &field.value), self.typing.caret);
        // A mark goes where the caret shows, right after the word before.
        let in_place = matches!(key, Key::Char(c) if types && !MARKS.contains(&c));
        let (was, from) = if in_place { self.from(node, field) } else { now };
        let width = (field.holds == Holds::Lines).then_some(field.width);
        let after = match key {
            Key::Undo => self.at_once(node, field).map(|last| (last.was.clone(), last.caret)),
            Key::Up | Key::Down if !self.typing.on => None,
            Key::Up | Key::Down if field.holds == Holds::Number => {
                Some((counted(was, key == Key::Up).unwrap_or_else(|| was.into()), Caret::default()))
            }
            // Each space of a password counts.
            _ if takes_out && from.selected > 0 && field.holds == Holds::Secret => Some(put(was, from, "")),
            _ => edited(was, from, width, key),
        };
        let Some((text, caret)) = after else { return false };
        if from.selected > 0 && (types || takes_out) {
            let goes_on = Some(if types { GoesOn::In(caret) } else { GoesOn::Out(caret) });
            self.typing.at_once = Some(AtOnce { was: was.into(), caret: from, made: text.clone(), goes_on });
        } else if let Some(last) = self.typing.at_once.as_mut().filter(|_| is_in && (types || takes_out)) {
            (last.made, last.goes_on) = (text.clone(), Some(GoesOn::In(caret)));
        }
        self.typed(node, field, typed_in, text, caret);
        true
    }

    /// Changes the text of `field`, the node `node`, as a press on this `part` of it does: the user types there no
    /// more than before. Undo brings back what was cleared.
    pub(crate) fn edit(&mut self, node: NodeId, field: &Field, typed_in: Version, part: Part) {
        let was = self.text(node, &field.value);
        if part == Part::Clear {
            let on = self.typing.on || self.listens();
            self.typed_at_once(node, field, typed_in, String::new(), Caret::default());
            self.typing.on = on;
            if let Some(late) = &mut self.typing.late {
                // What they said since the last end goes too.
                (late.is_cleared, late.parts) = (true, true);
            }
        } else if let Some(text) = counted(was, part == Part::More).filter(|text| text != was) {
            self.texts.insert(node, Given::new(text, typed_in));
            self.redraw = true;
        }
    }

    /// Puts `text` at the caret in `field`, all of it at once: the line breaks in it submit
    /// nothing, and are spaces where the field has one line. With no text in it, it is no paste.
    pub(crate) fn paste(&mut self, node: NodeId, field: &Field, typed_in: Version, text: &str) {
        let text = plain(at_most(text), field.holds);
        if text.is_empty() {
            return;
        }
        let (was, from) = self.from(node, field);
        let (text, caret) = put(was, from, &text);
        self.typed_at_once(node, field, typed_in, text, caret);
    }

    /// Has `field` hold what is `written`, as far as it can: of a field for one line, a break is a space. If there
    /// isn't what `was` when that was written, only what is new in that goes in. But what was on its way as the field
    /// was cleared goes too, for Undo to bring back with the rest.
    pub(crate) fn write(&mut self, node: NodeId, field: &Field, typed_in: Version, was: &str, written: &Written) {
        let now = self.text(node, &field.value);
        if now == was {
            let (text, caret) = taken(written, field.holds);
            return self.typed(node, field, typed_in, text, caret);
        }
        let goes_too = now.is_empty() && !written.text.is_empty();
        let mut last = self.at_once(node, field).map(|last| (last.was.clone(), last.caret));
        match &mut last {
            Some(last) if goes_too && last.0 == was => *last = taken(written, field.holds),
            _ => self.paste(node, field, typed_in, new_in(was, &written.text)),
        }
        // Nor is what was on its way as anything else went in at once a reason to lose what was there before.
        if let Some((last, now)) = last.zip(self.typing.at_once.as_mut()) {
            (now.was, now.caret) = last;
            now.goes_on = None;
        }
    }

    /// Whether the user may still speak in the field where [`Layout::listen`] began: until they end the
    /// typing there, or the field loses the focus or goes.
    pub fn listens(&self) -> bool {
        self.typing.heard.is_some()
    }

    /// Takes it that they speak there no more, and takes away the words that show.
    pub fn stop_listening(&mut self) {
        self.redraw |= self.typing.heard.take().is_some();
        self.typing.late = None;
    }

    /// Shows the `words` heard so far at the caret, in place of those before them, if the user may still
    /// speak there: whether they may. They type there then. No more words are kept than a field takes,
    /// and none of what was said before a key.
    pub fn hears(&mut self, words: &str) -> bool {
        let Some(heard) = &mut self.typing.heard else { return false };
        if self.typing.late.is_none() {
            (heard.value, self.typing.on, self.moved) = (at_most(words).into(), true, true);
        }
        true
    }

    /// Whether a sentence is to end here, as the user did something else since it was last asked. What
    /// was said until then is all there once [`Kept::parted`] is called.
    pub fn parts(&mut self) -> bool {
        self.typing.late.as_mut().is_some_and(|late| {
            late.ends += usize::from(late.parts);
            mem::take(&mut late.parts)
        })
    }

    /// Has nothing selected.
    pub fn unmark(&mut self) {
        self.typing.caret.selected = 0;
    }

    /// Whether the field that the user types in shows its text where one does that they aren't typing in.
    pub fn shows_at_rest(&self) -> bool {
        self.typing.begins == Begins::default()
    }

    /// Whether what was said before the last key, or press, is still to come.
    pub fn awaits(&self) -> bool {
        self.typing.late.is_some()
    }

    pub fn parted(&mut self) {
        if let Some(late) = &mut self.typing.late {
            late.ends = late.ends.saturating_sub(1);
        }
        self.typing.late.take_if(|late| late.ends == 0);
    }

    /// Puts the words heard so far at the caret in `field`, for what follows to go after them.
    pub(crate) fn keep_heard(&mut self, node: NodeId, field: &Field, typed_in: Version) -> Said {
        let words = self.typing.heard.as_mut().map(|heard| mem::take(&mut heard.value)).unwrap_or_default();
        // None show while what was said before another key is still to come.
        if self.typing.late.is_some() {
            return Said::Whole;
        }
        let split = |(text, from): (&str, Caret)| {
            let (before, rest) = around(text, from);
            (before.to_owned(), rest.len())
        };
        let (was, from) = self.from(node, field);
        let (replaced, place) = (was.get(marked(was, from)).unwrap_or_default().into(), split((was, from)));
        let said = self.puts(node, field, typed_in, &words);
        let text = self.text(node, &field.value);
        // Nothing came in the place of what was taken out.
        let is_out = self.from(node, field).1 != self.typing.caret;
        let (before, rest) = if is_out { split((text, self.typing.caret)) } else { place };
        let put = text.get(before.len()..text.len().saturating_sub(rest)).unwrap_or_default().into();
        self.typing.late = Some(Late { before, put, replaced, is_out, is_cleared: false, parts: true, ends: 0 });
        said
    }

    /// Puts what was `said`, a sentence, in `field`: at the caret, in place of the words heard so far; or
    /// if the user did anything since, where it was said, in place of the words put in there, unless they
    /// changed those.
    pub(crate) fn said(&mut self, node: NodeId, field: &Field, typed_in: Version, said: &str) -> Said {
        if let Some(heard) = &mut self.typing.heard {
            (heard.value, self.moved) = (String::new(), true);
        }
        let text = self.text(node, &field.value).to_owned();
        if let Some(late) = &mut self.typing.late {
            let (put, replaced) = (mem::take(&mut late.put), mem::take(&mut late.replaced));
            let rest = text.strip_prefix(&late.before).and_then(|text| text.strip_prefix(&put));
            if said.is_empty() || late.is_cleared || rest.is_none() && !put.is_empty() {
                // What they saw stays.
                late.before += &put;
                return Said::Whole;
            }
            if let Some(rest) = rest {
                let was = [&late.before, &replaced, rest].concat();
                let from = Caret { after: rest.len(), along: None, selected: replaced.len() };
                let Spoken { text: made, words, whole, .. } = spoken(&was, from, said, "", self.typing.is_name);
                if words.is_empty() {
                    late.before += &put;
                    return if whole { Said::Whole } else { Said::Cut };
                }
                // Undo brings back what was there: of what was taken out, nothing.
                let is_out = mem::take(&mut late.is_out);
                let (was, from) = if is_out { (text.clone(), Caret { selected: 0, ..from }) } else { (was, from) };
                late.before = made.strip_suffix(rest).unwrap_or(&made).into();
                let mut caret = self.typing.caret;
                let was_marked = text.get(marked(&text, caret));
                if caret.after > rest.len() {
                    caret.after = (caret.after + made.len()).saturating_sub(text.len());
                }
                // A word of it that is another by now is not the one that they selected.
                if made.get(marked(&made, caret)) != was_marked {
                    caret.selected = 0;
                }
                self.typing.at_once = Some(AtOnce { was, caret: from, made: made.clone(), goes_on: None });
                self.typed(node, field, typed_in, made, caret);
                return if whole { Said::Whole } else { Said::Cut };
            }
        }
        self.puts(node, field, typed_in, said)
    }

    /// Puts what was `said` at the caret in `field`, at once.
    fn puts(&mut self, node: NodeId, field: &Field, typed_in: Version, said: &str) -> Said {
        let (was, from) = self.from(node, field);
        let Spoken { text, caret, words, whole } = spoken(was, from, said, "", self.typing.is_name);
        // With no words, as of a mark alone, what was taken out stays so.
        if !words.is_empty() {
            self.typed_at_once(node, field, typed_in, text, caret);
        }
        if whole { Said::Whole } else { Said::Cut }
    }

    /// The text of `field`, the node `node`, and the caret in it, for what the user types or says next: once they took
    /// out what was selected, as they were before that.
    fn from<'a>(&'a self, node: NodeId, field: &'a Field) -> (&'a str, Caret) {
        let out = Some(GoesOn::Out(self.typing.caret));
        let last = self.at_once(node, field).filter(|last| last.goes_on == out);
        last.map_or((self.text(node, &field.value), self.typing.caret), |last| (&last.was, last.caret))
    }

    /// Takes it that `is_name` says which words have a capital wherever they stand, in the language that the user
    /// speaks; without it that isn't known of any.
    pub fn knows_names(&mut self, is_name: Option<IsName>) {
        self.typing.is_name = is_name;
    }

    /// The last text that went in `field`, the node `node`, at once, if the field has what it made of
    /// it.
    pub(crate) fn at_once(&self, node: NodeId, field: &Field) -> Option<&AtOnce> {
        self.typing.at_once.as_ref().filter(|last| last.made == self.text(node, &field.value))
    }

    /// The same as [`Kept::typed`], for [`Key::Undo`] to take back.
    fn typed_at_once(&mut self, node: NodeId, field: &Field, typed_in: Version, text: String, caret: Caret) {
        let (was, from) = self.from(node, field);
        if text != was {
            let (was, made) = (was.into(), text.clone());
            self.typing.at_once = Some(AtOnce { was, caret: from, made, goes_on: None });
        }
        self.typed(node, field, typed_in, text, caret);
    }

    /// What shows in `field`, the node `node`: its text, and in it the words heard so far, where
    /// they are, and the caret after them, if the user is typing there. They end with `…` where
    /// there is no room for more.
    pub(crate) fn shown<'a>(&'a self, node: NodeId, field: &'a Field) -> (Cow<'a, str>, Option<Caret>, Range<usize>) {
        let (text, caret) = (self.text(node, &field.value), self.caret(node));
        let heard = self.typing.heard.as_ref().filter(|_| caret.is_some() && field.holds.takes_speech());
        let heard = heard.map(|heard| {
            let (was, from) = self.from(node, field);
            spoken(was, from, &heard.value, CUT, self.typing.is_name)
        });
        match heard.filter(|heard| !heard.words.is_empty()) {
            Some(Spoken { text, caret, words, .. }) => (text.into(), Some(caret), words),
            None => (text.into(), caret, 0..0),
        }
    }

    /// Takes it that the user typed, for `text` to be in `field` with the caret there.
    fn typed(&mut self, node: NodeId, field: &Field, typed_in: Version, text: String, caret: Caret) {
        if text != self.text(node, &field.value) {
            self.texts.insert(node, Given::new(text, typed_in));
            // What is left of the rows it searches shows from its first.
            if let Some(rows) = self.scrolls.get_mut(&node) {
                (rows.item, rows.past, rows.away) = (0, 0.0, 0.0);
            }
        }
        (self.typing.caret, self.typing.on, self.moved) = (caret, true, true);
    }

    /// The text selected in `field`, the node `node`, which may be copied: none of a password.
    pub(crate) fn copied<'a>(&'a self, node: NodeId, field: &'a Field) -> Option<&'a str> {
        let caret = self.caret(node).filter(|_| field.holds != Holds::Secret)?;
        let text = self.text(node, &field.value);
        text.get(marked(text, caret)).filter(|text| !text.is_empty())
    }
}

/// What `text` is as a number one higher, if `up`, or else lower, with as many decimals; none is as 0.
/// None if it is no number, or one of more digits than are sure.
fn counted(text: &str, up: bool) -> Option<String> {
    let text = text.trim();
    if text.len() > f64::DIGITS as usize || text.contains(|c: char| c.is_alphabetic()) {
        return None;
    }
    let decimals = text.split_once('.').map_or(0, |(_, decimals)| decimals.len());
    let number: f64 = if text.is_empty() { 0.0 } else { text.parse().ok()? };
    Some(format!("{:.decimals$}", number + if up { 1.0 } else { -1.0 }))
}

/// Where the caret is in `text`, before its last `after` bytes, or as near as a character
/// starts.
pub(crate) fn caret(text: &str, after: usize) -> usize {
    text.floor_char_boundary(text.len().saturating_sub(after))
}

/// Which bytes of `text` are selected, up to the caret `from`.
pub(crate) fn marked(text: &str, from: Caret) -> Range<usize> {
    marked_before(text, caret(text, from.after), from.selected)
}

/// The last so many bytes of `text` before `end`, or as near as characters start.
fn marked_before(text: &str, end: usize, selected: usize) -> Range<usize> {
    let end = text.floor_char_boundary(end);
    text.floor_char_boundary(end.saturating_sub(selected))..end
}

/// The word of `text` that the byte `at` is in or beside, or else beside the marks that it is among: a run of
/// letters and digits, and of what is written in a word.
fn word(text: &str, at: usize) -> Option<Range<usize>> {
    let in_word = |c: char| c.is_alphanumeric() || matches!(c, '\'' | '’' | '\u{300}'..='\u{36F}');
    let is_mark = |c: char| !in_word(c) && !c.is_whitespace();
    let (before, rest) = text.split_at_checked(at)?;
    let places = [at, before.trim_end_matches(is_mark).len(), text.len() - rest.trim_start_matches(is_mark).len()];
    places.into_iter().find_map(|at| {
        let (before, rest) = text.split_at_checked(at)?;
        let from = before.trim_end_matches(in_word).len();
        let word = text.get(from..text.len() - rest.trim_start_matches(in_word).len())?;
        // Around it they are quotes.
        let bare = word.trim_start_matches(['\'', '’']);
        let from = from + word.len() - bare.len();
        let bare = bare.trim_end_matches(['\'', '’']);
        (!bare.is_empty()).then_some(from..from + bare.len())
    })
}

/// What stays of `text` before and after what is put in at the caret `from`, in place of what is selected.
fn around(text: &str, from: Caret) -> (&str, &str) {
    let Range { start, end } = marked(text, from);
    (text.get(..start).unwrap_or_default(), text.get(end..).unwrap_or_default())
}

/// What is `written` as a field that `holds` such has it, as much as it could take, and the caret in that.
fn taken(written: &Written, holds: Holds) -> (String, Caret) {
    let Range { start, end } = marked_before(&written.text, written.caret, written.selected);
    let parts = [written.text.get(..start), written.text.get(start..end), written.text.get(end..)];
    let [before, marked, rest] = parts.map(|part| plain(part.unwrap_or_default(), holds));
    let from = at_most(&before).len();
    let before = before + &marked;
    let before = at_most(&before);
    let rest = rest.get(..rest.floor_char_boundary(MAX_TYPED.saturating_sub(before.len()))).unwrap_or_default();
    let caret = Caret { after: rest.len(), along: None, selected: before.len() - from };
    ([before, rest].concat(), caret)
}

/// As much of `text` as a field could take, for no work on more than that.
fn at_most(text: &str) -> &str {
    text.get(..text.floor_char_boundary(MAX_TYPED)).unwrap_or_default()
}

/// What is new in `text`, which was made of what `was`: all but what both begin and end with.
fn new_in<'a>(was: &'a str, text: &'a str) -> &'a str {
    let shared = |(one, other): &(char, char)| one == other;
    let begins: usize = was.chars().zip(text.chars()).take_while(shared).map(|(c, _)| c.len_utf8()).sum();
    let [was, text] = [was.get(begins..), text.get(begins..)].map(Option::unwrap_or_default);
    let ends: usize = was.chars().rev().zip(text.chars().rev()).take_while(shared).map(|(c, _)| c.len_utf8()).sum();
    text.get(..text.len() - ends).unwrap_or_default()
}

/// `text` as a field that `holds` such has it: with no other control characters than the breaks of its lines.
fn plain(text: &str, holds: Holds) -> String {
    let lines = text.replace("\r\n", "\n");
    let kept = lines.chars().filter_map(|c| match c {
        '\n' | '\r' if holds == Holds::Lines => Some('\n'),
        '\n' | '\r' | '\t' => Some(' '),
        _ => (!c.is_control()).then_some(c),
    });
    kept.collect()
}

/// `text` with `what` at the caret `from`, as much of it as there is room for, in place of
/// what is selected; and where the caret is then.
fn put(text: &str, from: Caret, what: &str) -> (String, Caret) {
    let (before, rest) = around(text, from);
    let room = MAX_TYPED.saturating_sub(before.len() + rest.len());
    let what = what.get(..what.floor_char_boundary(room)).unwrap_or_default();
    ([before, what, rest].concat(), Caret { after: rest.len(), ..Caret::default() })
}

/// `text` without what is selected at the caret `from`, nor one of the spaces around it, if there are two then, or one
/// before a mark or where a line begins.
fn taken_out(text: &str, from: Caret) -> (String, Caret) {
    let (before, rest) = around(text, from);
    let goes_on = |c: char| c.is_whitespace() || MARKS.contains(&c);
    let before = before.strip_suffix(' ').filter(|_| rest.starts_with(goes_on)).unwrap_or(before);
    let begins = before.is_empty() || before.ends_with('\n');
    let rest = rest.strip_prefix(' ').filter(|_| begins).unwrap_or(rest);
    ([before, rest].concat(), Caret { after: rest.len(), ..Caret::default() })
}

/// The marks that end a sentence, or a part of one.
const MARKS: [char; 7] = ['.', ',', ';', ':', '!', '?', '…'];

/// What was `said` in place of the second of these parts of a text, as it reads there: what hears writes each time a
/// sentence of its own, with a capital and often a full stop. If there is anything else in the text, it has the marks
/// that begin or end a sentence only if what it replaces had some, and a capital only if that had one. A name keeps its
/// own; and in place of one, all has a capital that isn't known to be none. So has all in place of an ordinary word
/// that had one.
fn fitted<'a>([before, replaced, rest]: [&str; 3], said: &'a str, is_name: Option<IsName>) -> Cow<'a, str> {
    if replaced.is_empty() || before.trim().is_empty() && rest.trim().is_empty() {
        return said.into();
    }
    let opens = |c: char| "¿¡ ".contains(c);
    let bare = if replaced.ends_with(MARKS) { said } else { said.trim_end().trim_end_matches(MARKS) };
    let bare = if replaced.starts_with(opens) { bare } else { bare.trim_start_matches(opens) };
    let known = |text: &str| is_name.and_then(|is_name| is_name(first_word(text)));
    let is_name = if has_own_capital(bare) { Some(true) } else { known(bare) };
    let mut rest = bare.chars();
    let Some(first) = rest.next().filter(|_| is_name != Some(true)) else { return bare.into() };
    let begins = before.trim_end_matches(|c: char| " \"'“‘«([{¿¡-–—•*".contains(c));
    let has_capital = match replaced.chars().find(|c| c.is_alphabetic()) {
        Some(c) if c.is_lowercase() => false,
        _ if begins.is_empty() || begins.ends_with(['.', '!', '?', '…', '\n']) => true,
        // An ordinary word was given its capital, as in a title. An "I" is no name.
        capital => {
            let is_meant = known(replaced) == Some(false);
            capital.is_some() && (is_meant || !is_letter(first_word(replaced)) && is_name != Some(false))
        }
    };
    let first = if has_capital { first.to_uppercase().collect() } else { first.to_lowercase().collect::<String>() };
    [&first, rest.as_str()].concat().into()
}

/// The first word of `text`, without the marks around it.
fn first_word(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default().trim_matches(|c: char| !c.is_alphanumeric())
}

/// Whether `word` is one letter, or that and what is written after its apostrophe, as in "I'm".
fn is_letter(word: &str) -> bool {
    word.split(['\'', '’']).next().is_some_and(|word| word.chars().count() == 1)
}

/// Whether the first word of `text` shows by itself that it has a capital wherever it stands: it has another, as "U.S.",
/// or the next has one, as in "New York"; but an "I" always has.
fn has_own_capital(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let [first, next] = [words.next(), words.next()].map(Option::unwrap_or_default);
    first.chars().skip(1).any(char::is_uppercase)
        || next.starts_with(char::is_uppercase) && !is_letter(first_word(next))
}

/// A text with words said in it.
#[derive(PartialEq)]
struct Spoken {
    text: String,
    /// Right after the words.
    caret: Caret,
    words: Range<usize>,
    /// Whether there was room for all of them.
    whole: bool,
}

/// `text` with the words `said` at the caret `from`, as many as there is room for and then `cut`, in
/// place of what is selected, with its capital and its marks, and a space between them and a word next to them.
fn spoken(text: &str, from: Caret, said: &str, cut: &str, is_name: Option<IsName>) -> Spoken {
    let (before, rest) = around(text, from);
    let said = fitted([before, text.get(marked(text, from)).unwrap_or_default(), rest], said, is_name);
    // What the next word belongs to: a bracket, a quote, or as in "and/or" and "well-kept".
    let opens = |c: char| c.is_whitespace() || "([{¿¡\"'“‘«/-".contains(c);
    let space = |is: bool| if is { " " } else { "" };
    let first = space(!before.is_empty() && !before.ends_with(opens));
    let last = space(rest.starts_with(char::is_alphanumeric));
    let room = MAX_TYPED.saturating_sub([before, first, last, rest].map(str::len).iter().sum());
    let (mut words, mut whole) = (String::new(), true);
    for word in said.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty()) {
        let gap = space(!words.is_empty());
        if words.len() + gap.len() + word.len() > room {
            words += cut;
            whole = false;
            break;
        }
        words.extend([gap, word]);
    }
    if words.is_empty() {
        return Spoken { text: text.into(), caret: from, words: 0..0, whole };
    }
    let start = before.len() + first.len();
    Spoken {
        text: [before, first, &words, last, rest].concat(),
        caret: Caret { after: last.len() + rest.len(), ..Caret::default() },
        words: start..start + words.len(),
        whole,
    }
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
        (Key::All, _) => return Some((text.into(), Caret { selected: text.len(), ..Caret::default() })),
        (Key::Up | Key::Down | Key::Home | Key::End, Some(width)) => {
            let (at, along) = lines::moved(text, width, at, from.along, key)?;
            return Some((text.into(), Caret { after: text.len() - at, along, selected: 0 }));
        }
        (Key::Enter, Some(_)) => return typed('\n'),
        (Key::Char(c), _) => return typed(c),
        (Key::Space, _) => return typed(' '),
        (Key::Backspace | Key::Delete, _) if from.selected > 0 => return Some(taken_out(text, from)),
        (Key::Left, _) if from.selected > 0 => (text.into(), text.len() - marked(text, from).start),
        (Key::Right, _) if from.selected > 0 => (text.into(), rest.len()),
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

    /// The word that the caret `|` is in or beside, or that a mark is on which it is beside.
    #[test]
    fn a_word_is_all_that_is_written_as_one() {
        for (text, is) in [
            ("Sow be|ans now", Some("beans")),
            ("Sow |beans now", Some("beans")),
            ("Sow beans| now", Some("beans")),
            ("|a", Some("a")),
            ("ni|ños de aquí", Some("niños")),
            ("no e\u{301}l|, ella", Some("e\u{301}l")),
            ("I don’|t", Some("don’t")),
            ("a 'be|an' is", Some("bean")),
            ("by the wall.|", Some("wall")),
            ("by the wall|…)", Some("wall")),
            ("no |«sí»", Some("sí")),
            ("room 1|2b", Some("12b")),
            ("one  |  two", None),
            ("one – |", None),
            ("'|'", None),
            ("|", None),
        ] {
            let (before, rest) = text.split_once('|').unwrap();
            let text = [before, rest].concat();
            assert_eq!(word(&text, before.len()).and_then(|word| text.get(word)), is, "{before}|{rest}");
        }
    }

    /// What is typed, said or deleted takes the place of a word that is selected, and of no more; the arrows go to its
    /// ends.
    #[test]
    fn a_word_that_is_selected_is_replaced() {
        use Key::{Backspace, Char, Delete, Left, Right};
        let (text, from) = ("Sow peas now", Caret { after: 4, along: None, selected: 4 });
        for (key, has) in [
            (Char('b'), "Sow b| now"),
            (Backspace, "Sow| now"),
            (Delete, "Sow| now"),
            (Left, "Sow |peas now"),
            (Right, "Sow peas| now"),
        ] {
            let (text, to) = edited(text, from, None, key).unwrap();
            let (before, rest) = text.split_at(caret(&text, to.after));
            assert_eq!((format!("{before}|{rest}").as_str(), to.selected), (has, 0), "{key:?}");
        }
        let said = spoken(text, from, "broad beans", CUT, None);
        assert_eq!((said.text.as_str(), said.words), ("Sow broad beans now", 4..15));
    }

    /// A word that is taken out leaves no space too many.
    #[test]
    fn a_word_takes_a_space_with_it() {
        for (text, left) in [
            ("Sow <peas> now", "Sow| now"),
            ("Sow <peas>, now", "Sow|, now"),
            ("Sow <peas>.", "Sow|."),
            ("Sow <peas>", "Sow |"),
            ("<Sow> peas", "|peas"),
            ("Sow\n<peas> now", "Sow\n|now"),
            ("Sow (<peas>) now", "Sow (|) now"),
            ("well-<kept> beds", "well-| beds"),
            ("sw<e>et", "sw|et"),
            ("<Sow peas>", "|"),
        ] {
            let (before, rest) = text.split_once('<').unwrap();
            let (selected, rest) = rest.split_once('>').unwrap();
            let from = Caret { after: rest.len(), along: None, selected: selected.len() };
            let (text, to) = taken_out(&[before, selected, rest].concat(), from);
            let (before, rest) = text.split_at(caret(&text, to.after));
            assert_eq!(format!("{before}|{rest}"), left);
        }
    }

    /// What hears writes sentences: what it hears for a word has the capital and the marks of that, but a name its own.
    #[test]
    fn what_is_said_fits_in_its_sentence() {
        let is_name = |word: &str| match word {
            "I" | "I'm" | "Monday" | "Friday" | "Peter" | "Peter's" => Some(true),
            "Priya" | "priya" | "Lettuce" => None,
            _ => Some(false),
        };
        for (text, said, fits) in [
            ("Sow <peas> by the wall", "Beans.", "beans"),
            ("Sow <peas> by the wall", "Broad beans?", "broad beans"),
            ("Sow <peas> by the wall", "Lettuce.", "lettuce"),
            ("Sow <peas>.", "Beans.", "beans"),
            ("Sow <peas.>", "Beans.", "beans."),
            ("Sow <peas>", "Beans.", "beans"),
            ("<Peas> by the wall", "beans.", "Beans"),
            ("<Peas> by the wall", "lettuce.", "Lettuce"),
            ("<peas> by the wall", "Beans.", "beans"),
            ("<Phones> are off", "iPhones.", "iPhones"),
            ("Ask <rose> about it", "Monday.", "Monday"),
            ("Ask <rose> about it", "Priya.", "priya"),
            ("Ask <Peter> about it", "Priya.", "Priya"),
            ("Ask <Peter> about it", "priya.", "Priya"),
            ("Ask <Peter> about it", "Them.", "them"),
            ("Take <this> spade", "Peter's.", "Peter's"),
            ("in the <country> now", "U.S.", "U.S"),
            ("in the <city> now", "New York.", "New York"),
            ("First <he> sowed", "Then I.", "then I"),
            ("First <he> sowed", "And I'm.", "and I'm"),
            ("On <Monday> we sow", "Friday mornings.", "Friday mornings"),
            ("Dry. <Monday> we sow", "Today.", "Today"),
            ("<Monday> we sow", "Today.", "Today"),
            ("- <Garden>", "House.", "House"),
            ("Beds.\n• <Monday> now", "Today.", "Today"),
            ("- <garden>", "House.", "house"),
            ("My <Garden> Plan", "House.", "House"),
            ("They said: \"<Go> now\"", "Stop.", "Stop"),
            ("Then <we> sow", "I'm.", "I'm"),
            ("Then <I> sow", "We.", "we"),
            ("Then <I> sow", "Lettuce.", "lettuce"),
            ("Then <I'm> there", "Lettuce.", "lettuce"),
            ("en la <casa> de Ana", "¿ Éramos?", "éramos"),
            ("¿<Casa> o piso?", "Éramos.", "Éramos"),
            ("at <5> now", "6.", "6"),
            ("at <5> now", "Lettuce.", "lettuce"),
            ("<peas>", "Beans.", "Beans."),
            ("Sow | by the wall", "Beans.", "Beans."),
        ] {
            let (before, rest) = text.split_once(['<', '|']).unwrap();
            let (replaced, rest) = rest.split_once('>').unwrap_or(("", rest));
            assert_eq!(fitted([before, replaced, rest], said, Some(is_name)), fits, "{text} {said}");
        }
        // With no list, as in Spanish.
        for (text, said, fits) in [
            ("en la <casa> de Ana", "Mesa.", "mesa"),
            ("en la <casa> de Ana", "Nueva York.", "Nueva York"),
            ("con <Peter> hoy", "Priya.", "Priya"),
        ] {
            let (before, rest) = text.split_once('<').unwrap();
            let (replaced, rest) = rest.split_once('>').unwrap();
            assert_eq!(fitted([before, replaced, rest], said, None), fits, "{text} {said}");
        }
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

    /// Words go in clear of those next to them, all of them whole, in place of what is selected, and
    /// the caret is right after them; where there is room for no more, `…` says so.
    #[test]
    fn words_go_in_whole() {
        let full = |room: usize| "x".repeat(MAX_TYPED - room);
        for (text, said, shows) in [
            ("|", "Sow \n beans\u{1b}", "[Sow beans]"),
            ("Now.|", "Sow", "Now. [Sow]"),
            ("Now |", "Sow", "Now [Sow]"),
            ("(|)", "Sow", "([Sow])"),
            ("Sow |beans", "the", "Sow [the] beans"),
            ("Sow|, then", "beans", "Sow [beans], then"),
            (&(full(0) + "|"), "Sow", &(full(0) + " […]")),
            (&(full(8) + "|"), "Sow beans", &(full(8) + " [Sow…]")),
            (&(full(10) + "|"), "Sow beans", &(full(10) + " [Sow beans]")),
        ] {
            let (before, rest) = text.split_once('|').unwrap();
            let from = Caret { after: rest.len(), ..Caret::default() };
            let Spoken { text, caret: at, words, whole } = spoken(&[before, rest].concat(), from, said, CUT, None);
            let marked = [&text[..words.start], "[", &text[words.clone()], "]", &text[words.end..]].concat();
            assert!(marked == shows && caret(&text, at.after) == words.end, "{said:?} in {before:.9?}");
            assert_eq!(whole, !shows.contains(CUT));
        }
        let all = Caret { selected: 5, ..Caret::default() };
        let peas = Spoken { text: "Peas".into(), caret: Caret::default(), words: 0..4, whole: true };
        assert!(spoken("Beans", all, "Peas", "", None) == peas);
        let beans = Spoken { text: "Beans".into(), caret: all, words: 0..0, whole: true };
        assert!(spoken("Beans", all, " \n", CUT, None) == beans);
        let none = Spoken { text: full(3), caret: Caret::default(), words: 0..0, whole: false };
        assert!(spoken(&full(3), Caret::default(), "beans", "", None) == none, "not a part of a word");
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
