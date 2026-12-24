//! Dictation: the user speaks, and what they said becomes text. The process that hears (`voice`)
//! listens when it is asked to, and says in the messages of `speech` how loud it is, the words so far,
//! and then the text. There is one dictation at a time.
//!
//! While the microphone may be open, the shell shows its [`Marker`] over all else: from the ask on,
//! until the process says that it is closed, or its conduit ends. It never goes by what the shell
//! asked for: one that is cancelled shows until the process has answered. The process is trusted no
//! further than that. What it says of a dictation that is over is dropped, and it is read at a pace of
//! the shell's own, however much it sends.
//!
//! A dictation ends in one of three ways:
//! - with its text: the user pauses, or asks again as they speak ([`Dictation::finish`]), or has spoken
//!   for as long as the process hears at once (`speech::LISTEN_MAX`). As it is still written, they can
//!   ask for the next one ([`Dictation::go_on`]), which begins after it;
//! - with the words that show by then: the user goes on with another key or a select, or in another
//!   language, another dictation begins, the marker goes out of sight, or the microphone or the process goes;
//! - with nothing: nobody spoke, or the user pressed Escape, or the field or its view has gone.
//!
//! Nothing that is said goes to a log.

use std::{
    os::fd::OwnedFd,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    thread,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use panels::{Icon, Quad, Role};
use rustix::net::{Shutdown, shutdown};
use speech::{FromVoice, Heard, Language, Line, NoText, ShellEnd, ToVoice};

use crate::views::NOTICE;

/// What the process that hears sent is read this often, and so many messages of it at once; and the
/// view that the user speaks in looks as often what came of it.
pub(crate) const READS: Duration = speech::LEVEL_EVERY;
const AT_ONCE: usize = 32;
/// How many of the last levels show on the key to speak, and how loud is quiet there, and as loud as
/// it shows.
const WAVE_BARS: usize = 7;
const QUIET: u8 = 64;
const LOUD: u8 = 200;
/// How long the marker says why there is no text.
const SAYS: Duration = Duration::from_secs(4);
/// How long it says at least how a dictation ends.
const HINTS: Duration = Duration::from_secs(2);
/// The most quads the marker has: its surface over its edge, the picture, a line, and a bar over
/// another.
pub(crate) const MARKER_QUADS: usize = 64;
/// How wide it is at most, in a panel's pixels, whatever it says: a window has room for that beside a
/// panel at the side.
pub const MARKER_WIDTH: f32 = 612.0;
/// In a panel's pixels: how large the marker's picture is, how long and thick its bar, what is
/// between them and the text, how far its surface goes beyond those, aside and above, and how wide its
/// edge is.
const ICON: f32 = 32.0;
const BAR: [f32; 2] = [96.0, 8.0];
const GAP: f32 = 12.0;
const EDGE: [f32; 2] = [20.0, 2.0];
const LINE: f32 = 2.0;
/// In the same, of the wave on the key to speak: how thick a bar is, how far from one to the next, by
/// how much one is higher than another, and by how many times that it is over its thickness at most. At
/// rest they are higher by so many.
const WAVE_THICK: f32 = 6.0;
const WAVE_NEXT: f32 = 10.0;
const WAVE_STEP: f32 = 4.0;
const WAVE_STEPS: u8 = 9;
const WAVE_RESTS: [u8; WAVE_BARS] = [0, 1, 2, 1, 3, 1, 0];

/// What hears the user speak. Each clone is the same; with the last of them, the process that hears
/// sees its conduit end, and closes the microphone.
#[derive(Clone, Default)]
pub(crate) struct Voice(Arc<Mutex<State>>);

/// What the user says from now on, for one field. Dropped, it is cancelled: nothing more comes of it.
pub(crate) struct Dictation {
    pub language: Language,
    voice: Voice,
    id: u32,
}

#[derive(Default)]
struct State {
    /// The process that hears, if there is one.
    conduit: Option<Arc<ShellEnd>>,
    /// The user can't see the marker.
    unseen: bool,
    /// The id of the dictation begun last.
    id: u32,
    /// The language that the user speaks in, if they chose one.
    language: Option<Language>,
    going: Option<Going>,
    /// The user speaks on in this language once the text of the last is in the field.
    next: Option<Language>,
    /// What came of it since that was last asked for.
    words: Option<Words>,
    /// Why there is no text, and until when the marker says it.
    why: Option<(Why, Instant)>,
}

/// The dictation that the process that hears has not ended yet.
struct Going {
    since: Instant,
    language: Language,
    microphone: Microphone,
    /// How loud it was the last times, the latest at the end.
    levels: [u8; WAVE_BARS],
    /// Words were heard.
    worded: bool,
    /// The user has said all.
    done: bool,
    /// The user wants none of it.
    cancelled: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Microphone {
    /// It may be open, for all the shell knows.
    Asked,
    Open,
    Closed,
}

/// How loud the user was the last times, for the key that ends that: a bar each, the latest at the
/// right, by how many steps it is higher than the lowest. In a quiet room they rest, each at its own
/// height. They have no colour once the user has said all, and lie flat unless they are to speak on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Wave {
    highs: [u8; WAVE_BARS],
    pub stage: Stage,
}

/// How far a dictation is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stage {
    Listens,
    /// The user has said all.
    Done,
    /// They have, and are to speak on after its text.
    Next,
}

/// What came of a dictation, for the field that it is for.
#[derive(Debug, PartialEq)]
pub(crate) enum Words {
    /// The words so far, instead of those before.
    SoFar(Line),
    /// It is over, with this text.
    All(Line),
    /// It is over, with the words that show by then.
    Shown,
    /// It is over, with nothing.
    Nothing,
}

/// Why there is no text, or not all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// No process hears, or it has no model at all.
    NoVoice,
    /// No field has the focus.
    NoField,
    /// One for a password has it.
    Password,
    /// Nobody spoke, or no word was made out.
    NothingHeard,
    /// No microphone opened, or the one that did is gone.
    NoMicrophone,
    /// The process has no model for this language.
    NoModel(Language),
    /// It ended before its time, once words were `heard` or before.
    BrokeOff { heard: bool },
    /// The field where they spoke asks for something else now, or has gone.
    FieldChanged,
    /// The field took a part of it.
    Full,
}

/// What the shell shows of a dictation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Marker {
    /// The microphone is about to open, or did.
    Opens,
    /// It is open, and as loud as this. With the `hint` it says how to end, too.
    Listens {
        language: Language,
        level: u8,
        hint: bool,
    },
    /// It is closed, and the text is still to come; and `then` it opens again.
    Writes {
        then: bool,
    },
    Says(Why),
}

/// The two letters of the `language`.
pub(crate) fn tag(language: Language) -> String {
    format!("{language:?}").to_uppercase()
}

impl Voice {
    /// Has the process at the other end of `socket` hear the user, in place of the last, whose
    /// dictation breaks off. It `wakes` the shell when there may be something new, from a thread of its
    /// own.
    pub(crate) fn hear_by(&self, socket: OwnedFd, wakes: impl Fn() + Send + 'static) {
        let begun = ShellEnd::try_from(socket).map_err(|e| e.to_string()).and_then(|conduit| {
            let (conduit, state) = (Arc::new(conduit), Arc::downgrade(&self.0));
            let kept = conduit.clone();
            let read = move || read(&conduit, &state, &wakes);
            thread::Builder::new().name("voice".into()).spawn(read).map_err(|e| e.to_string())?;
            Ok(kept)
        });
        let mut state = self.lock();
        state.lets_go(Instant::now());
        match begun {
            Ok(conduit) => state.conduit = Some(conduit),
            Err(e) => eprintln!("No dictation: {e}"),
        }
    }

    /// Whether the user sees the marker. The microphone is to be open only if they do: as it goes from their
    /// sight, the words that show stay, and none come after them.
    pub(crate) fn seen(&self, seen: bool) {
        let mut state = self.lock();
        state.unseen = !seen;
        state.close_unseen();
    }

    /// Whether a process hears.
    pub(crate) fn can_hear(&self) -> bool {
        self.lock().conduit.is_some()
    }

    /// The language that the user speaks in, now or next.
    pub(crate) fn language(&self) -> Language {
        self.lock().language.unwrap_or(Language::ENGLISH)
    }

    /// Has them speak in this one from the next dictation on, in any field.
    pub(crate) fn speak_in(&self, language: Language) {
        self.lock().language = Some(language);
    }

    /// Begins a dictation in `language` at `now`, in place of the last. If it can't, the marker says so;
    /// and if the user doesn't see the marker, nothing begins.
    pub(crate) fn listen(&self, language: Language, now: Instant) -> Option<Dictation> {
        let mut state = self.lock();
        if state.unseen {
            return None;
        }
        let id = state.id.wrapping_add(1);
        if !state.tell(ToVoice::Listen { id, language }) {
            state.why = Some((Why::NoVoice, now + SAYS));
            return None;
        }
        let (microphone, levels) = (Microphone::Asked, [0; WAVE_BARS]);
        let begun = Going { since: now, language, microphone, levels, worded: false, done: false, cancelled: false };
        (state.id, state.going, state.next) = (id, Some(begun), None);
        (state.words, state.why) = (None, None);
        Some(Dictation { language, voice: self.clone(), id })
    }

    /// Has the marker say from `now` why there is no text, or not all of it, if the user sees it.
    pub(crate) fn says(&self, why: Why, now: Instant) {
        let mut state = self.lock();
        state.why = (!state.unseen).then_some((why, now + SAYS));
    }

    /// What to show at `now`, if anything.
    pub(crate) fn marker(&self, now: Instant) -> Option<Marker> {
        let state = self.lock();
        match &state.going {
            Some(going) => match going.microphone {
                Microphone::Asked => Some(Marker::Opens),
                Microphone::Open => {
                    // The hint's end wakes nobody, but the levels do.
                    let hint = !going.worded || now < going.since + HINTS;
                    let [.., level] = going.levels;
                    Some(Marker::Listens { language: going.language, level, hint })
                }
                Microphone::Closed => (!going.cancelled).then_some(Marker::Writes { then: state.next.is_some() }),
            },
            // Its text is there, and is about to be taken.
            None if state.next.is_some() => Some(Marker::Writes { then: true }),
            None => state.why.filter(|&(_, until)| now < until).map(|(why, _)| Marker::Says(why)),
        }
    }

    /// When the marker goes by itself, if it does after `now`.
    pub(crate) fn due(&self, now: Instant) -> Option<Instant> {
        let state = self.lock();
        state.why.map(|(_, until)| until).filter(|&until| state.going.is_none() && now < until)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Dictation {
    /// What came of it since this was last called, if anything did. It broke off if another began.
    pub fn words(&self) -> Option<Words> {
        let mut state = self.voice.lock();
        if state.id == self.id { state.words.take() } else { Some(Words::Shown) }
    }

    /// Ends it as a pause does: its text comes.
    pub fn finish(&self) {
        let mut state = self.voice.lock();
        state.tell(ToVoice::Finish { id: self.id });
        if let Some(going) = state.going(self.id) {
            going.done = true;
        }
    }

    /// Has the user speak on in `language` once the text is in the field, or not after all if they were to.
    pub fn go_on(&self, language: Language) {
        let mut state = self.voice.lock();
        if state.id == self.id {
            state.next = Some(language).filter(|_| state.next != Some(language));
        }
    }

    /// The language that they speak on in, if they do.
    pub fn next(&self) -> Option<Language> {
        let state = self.voice.lock();
        state.next.filter(|_| state.id == self.id)
    }

    /// Whether the user has said all, though its text may be still to come.
    pub fn is_done(&self) -> bool {
        self.voice.lock().going(self.id).is_none_or(|going| going.done)
    }

    /// How loud the user was the last times, for the key to speak.
    pub fn wave(&self) -> Wave {
        let mut state = self.voice.lock();
        let next = state.next.is_some();
        let Some(going) = state.going(self.id).filter(|going| !going.done) else {
            let (highs, stage) = if next { (WAVE_RESTS, Stage::Next) } else { ([0; WAVE_BARS], Stage::Done) };
            return Wave { highs, stage };
        };
        let high = |level: u8| {
            let over = u16::from(level.clamp(QUIET, LOUD) - QUIET) * u16::from(WAVE_STEPS);
            (over / u16::from(LOUD - QUIET)) as u8
        };
        let highs = std::array::from_fn(|n| high(going.levels[n]).max(WAVE_RESTS[n]));
        Wave { highs, stage: Stage::Listens }
    }
}

impl Drop for Dictation {
    /// If the process that hears can't be told, the marker stays, and the microphone closes by itself,
    /// as nobody speaks or it was open for long.
    fn drop(&mut self) {
        let mut state = self.voice.lock();
        if state.id != self.id {
            return;
        }
        (state.words, state.next) = (None, None);
        state.cancel();
    }
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::NoVoice => "Speech isn't set up on this system",
            Why::NoField => "Choose a text field first",
            Why::Password => "Passwords can't be spoken",
            Why::NothingHeard => "Nothing heard",
            Why::NoMicrophone => "No microphone",
            Why::NoModel(Language::ENGLISH) => "Can't hear English on this system",
            Why::NoModel(Language::SPANISH) => "Can't hear Spanish on this system",
            Why::NoModel(_) => "Can't hear this language on this system",
            Why::BrokeOff { heard: true } => "Listening stopped, your words so far are kept",
            Why::BrokeOff { heard: false } => "Listening stopped",
            Why::FieldChanged => "The field changed, nothing was written",
            Why::Full => "The field is full",
        }
    }
}

impl Marker {
    /// Its ink, in a panel's pixels, around its middle, which is at nothing: on a surface with an edge,
    /// in colour while the microphone may be open, to stand out from an app's under it.
    pub(crate) fn ink(self) -> Vec<Quad> {
        let (says, open) = match self {
            Marker::Opens => ("One moment…".into(), true),
            Marker::Listens { language, hint, .. } => {
                let hint = if hint { " · a pause ends it" } else { "" };
                (format!("Listening · {}{hint}", tag(language)), true)
            }
            Marker::Writes { then: false } => ("Writing…".into(), false),
            Marker::Writes { then: true } => ("Writing… then listening".into(), false),
            Marker::Says(why) => (why.text().into(), false),
        };
        let picture = if open { ICON + GAP } else { 0.0 };
        let bar = if matches!(self, Marker::Listens { .. }) { GAP + BAR[0] } else { 0.0 };
        let (said, high) = (panels::measure(&says) * NOTICE, panels::LINE_HEIGHT * NOTICE);
        let right = (picture + said + bar) / 2.0;
        let (left, top) = (-right, -high / 2.0);
        let edge = if open { Role::Accent } else { Role::Border };
        let surface = |beyond: f32, role: Role| {
            let [aside, above] = [EDGE[0] + beyond, high / 2.0 + EDGE[1] + beyond];
            panels::plate([[left - aside, -above], [right + aside, above]], above, role.color())
        };
        let mut ink = [surface(LINE, edge), surface(0.0, Role::Panel)].concat();
        if open {
            let rect = [[left, -ICON / 2.0], [left + ICON, ICON / 2.0]];
            ink.push(Quad { rect, slant: [0.0; 2], uv: Icon::Microphone.uv(), color: Role::Accent.color() });
        }
        let role = if open { Role::Text } else { Role::Muted };
        ink.extend(panels::quads(&says, NOTICE, [left + picture, top], role.color()));
        if let Marker::Listens { level, .. } = self {
            let [long, thick] = BAR;
            let part = |long, role: Role| {
                let from = right - BAR[0];
                panels::plate([[from, -thick / 2.0], [from + long, thick / 2.0]], thick / 2.0, role.color())
            };
            ink.extend(part(long, Role::Line));
            // Its ends are round, so it is as long as it is thick at least.
            ink.extend(part(thick + (long - thick) * f32::from(level) / 255.0, Role::Accent));
        }
        ink
    }
}

impl Wave {
    /// Its ink, in a panel's pixels, around this `middle`.
    pub fn ink(self, [x, y]: [f32; 2]) -> impl Iterator<Item = Quad> {
        let color = if self.stage == Stage::Listens { Role::Accent } else { Role::Muted }.color();
        let left = x - (WAVE_NEXT * (WAVE_BARS - 1) as f32 + WAVE_THICK) / 2.0;
        self.highs.into_iter().enumerate().flat_map(move |(n, high)| {
            let (from, half) = (left + WAVE_NEXT * n as f32, (WAVE_THICK + WAVE_STEP * f32::from(high)) / 2.0);
            panels::plate([[from, y - half], [from + WAVE_THICK, y + half]], WAVE_THICK / 2.0, color)
        })
    }
}

impl State {
    /// Sends `ask`: whether it went. It never waits.
    fn tell(&self, ask: ToVoice) -> bool {
        self.conduit.as_ref().is_some_and(|conduit| matches!(conduit.try_send(&ask), Ok(TrySend::Sent)))
    }

    /// The dictation `id`, if it has not ended.
    fn going(&mut self, id: u32) -> Option<&mut Going> {
        self.going.as_mut().filter(|_| id == self.id)
    }

    /// Has the process that hears close the microphone, and drop what it heard, unless it is to already.
    fn cancel(&mut self) {
        if let Some(going) = self.going.as_mut().filter(|going| !going.cancelled) {
            going.cancelled = true;
            self.tell(ToVoice::Cancel { id: self.id });
        }
    }

    /// Has the microphone closed, if it may be open where the marker is not seen.
    fn close_unseen(&mut self) {
        let open = |going: &Going| !going.cancelled && going.microphone != Microphone::Closed;
        if self.unseen && self.going.as_ref().is_some_and(open) {
            self.words = Some(Words::Shown);
            self.cancel();
        }
    }

    /// Takes in what the process that hears said by `now`.
    fn takes(&mut self, FromVoice { id, heard }: FromVoice, now: Instant) {
        let Some(going) = self.going(id) else { return };
        match heard {
            Heard::Level(level) => {
                going.microphone = Microphone::Open;
                going.levels.rotate_left(1);
                going.levels[WAVE_BARS - 1] = level;
                self.close_unseen();
            }
            Heard::Closed => (going.microphone, going.done) = (Microphone::Closed, true),
            Heard::Words(_) if going.cancelled => {}
            Heard::Words(words) => (going.worded, self.words) = (true, Some(Words::SoFar(words))),
            Heard::Ended(text) => self.ends(text, now),
        }
    }

    /// The dictation, if there is one, ended by `now` with this `text`. If the model made out no word
    /// in the end, those it guessed before go; if it could not go on, they are what there is, and the user
    /// does not speak on after that.
    fn ends(&mut self, text: Result<Line, NoText>, now: Instant) {
        let Some(going) = self.going.take().filter(|going| !going.cancelled) else { return };
        if !matches!(text, Ok(_) | Err(NoText::NothingHeard)) {
            self.next = None;
        }
        let (words, why) = match text {
            Ok(text) => return self.words = Some(Words::All(text)),
            Err(NoText::NothingHeard) => (Words::Nothing, Why::NothingHeard),
            Err(NoText::NoMicrophone) => (Words::Shown, Why::NoMicrophone),
            Err(NoText::NoModel) => (Words::Shown, Why::NoModel(going.language)),
            Err(NoText::NotSetUp) => (Words::Shown, Why::NoVoice),
            Err(NoText::Cancelled) => (Words::Shown, Why::BrokeOff { heard: going.worded }),
        };
        (self.words, self.why) = (Some(words), Some((why, now + SAYS)));
    }

    /// Lets go of the process that hears by `now`, which so sees its conduit end, and closes the
    /// microphone. The thread that reads that ends too.
    fn lets_go(&mut self, now: Instant) {
        if let Some(conduit) = self.conduit.take() {
            // It fails only if the conduit has ended.
            let _ = shutdown(&conduit, Shutdown::Both);
        }
        self.ends(Err(NoText::Cancelled), now);
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.lets_go(Instant::now());
    }
}

/// Reads what the process that hears sends over `conduit`, until that ends.
fn read(conduit: &Arc<ShellEnd>, state: &Weak<Mutex<State>>, wakes: impl Fn()) {
    loop {
        let first = conduit.recv().map(Some);
        let Some(voice) = state.upgrade().map(Voice) else { return };
        let rest = (1..AT_ONCE).map(|_| conduit.try_recv());
        for sent in std::iter::once(first).chain(rest) {
            let mut state = voice.lock();
            // Another may have taken its place, and is not to be mistaken for it.
            let kept = state.conduit.as_ref().is_some_and(|kept| Arc::ptr_eq(kept, conduit));
            match sent {
                Ok(None) => break,
                Ok(Some(sent)) if kept => state.takes(sent, Instant::now()),
                Err(Error::Closed | Error::Io(_)) if kept => state.lets_go(Instant::now()),
                _ if !kept => {
                    drop(state);
                    return wakes();
                }
                // That message alone is none.
                _ => {}
            }
        }
        // Not kept while it waits: the last of the shell's ends it.
        drop(voice);
        wakes();
        thread::sleep(READS);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        net::{SendFlags, send},
    };
    use speech::VoiceEnd;

    const SOON: Duration = Duration::from_secs(10);

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    /// The process that hears, as a test plays it, and the id of what it was asked to listen to last.
    pub(crate) struct Ear {
        end: VoiceEnd,
        id: u32,
    }

    impl Ear {
        /// That of `voice`, which `wakes` the shell.
        pub(crate) fn new(voice: &Voice, wakes: impl Fn() + Send + 'static) -> Ear {
            let (shell, end) = ShellEnd::pair().unwrap();
            voice.hear_by(rustix::io::dup(&shell).unwrap(), wakes);
            Ear { end, id: 0 }
        }

        /// What the shell asked for next, or how its conduit ended: within a while.
        #[track_caller]
        pub(crate) fn asked(&mut self) -> std::result::Result<ToVoice, Error> {
            let soon = Timespec { tv_sec: SOON.as_secs() as i64, tv_nsec: 0 };
            assert_eq!(poll(&mut [PollFd::new(&self.end, PollFlags::IN)], Some(&soon)), Ok(1), "nothing is asked");
            let asked = self.end.recv()?;
            if let ToVoice::Listen { id, .. } = asked {
                self.id = id;
            }
            Ok(asked)
        }

        pub(crate) fn hears(&self, heard: Heard) {
            self.end.send(&FromVoice { id: self.id, heard }).unwrap();
        }
    }

    /// Such a process, and the shell's part, which it wakes.
    struct Played {
        voice: Voice,
        dictation: Option<Dictation>,
        ear: Ear,
        woken: Receiver<()>,
        /// When the dictation began.
        at: Instant,
    }

    impl Played {
        fn new() -> Played {
            let ((wakes, woken), voice) = (channel(), Voice::default());
            let ear = Ear::new(&voice, move || wakes.send(()).unwrap_or_default());
            Played { voice, dictation: None, ear, woken, at: Instant::now() }
        }

        /// Begins a dictation in English, which the process that hears is asked for.
        fn listens(&mut self) {
            self.at = Instant::now();
            self.dictation = Some(self.voice.listen(Language::ENGLISH, self.at).unwrap());
            assert!(matches!(self.ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        }

        fn words(&self) -> Option<Words> {
            self.dictation.as_ref().unwrap().words()
        }

        /// What shows of it by then, but for what goes with the time.
        fn marker(&self) -> Option<Marker> {
            self.voice.marker(self.at)
        }

        /// Waits until the marker is this one.
        #[track_caller]
        fn shows(&self, marker: Option<Marker>) {
            let until = Instant::now() + SOON;
            while self.marker() != marker {
                assert!(self.woken.recv_timeout(until - Instant::now()).is_ok(), "{:?}, not {marker:?}", self.marker());
            }
        }
    }

    /// The wave of one who is as loud as this `level` all the time.
    pub(crate) fn wave(level: u8) -> Wave {
        let voice = Voice::default();
        let ear = Ear::new(&voice, || ());
        let dictation = voice.listen(Language::ENGLISH, Instant::now()).unwrap();
        for _ in 0..WAVE_BARS {
            voice.lock().takes(FromVoice { id: ear.id + 1, heard: Heard::Level(level) }, Instant::now());
        }
        dictation.wave()
    }

    /// All that the marker shows, but for how loud it is.
    pub(crate) fn markers() -> impl Iterator<Item = Marker> {
        let languages = [Language::ENGLISH, Language::SPANISH, (*b"de").try_into().unwrap()];
        let whys = [
            Why::NoVoice,
            Why::NoField,
            Why::Password,
            Why::NothingHeard,
            Why::NoMicrophone,
            Why::BrokeOff { heard: true },
            Why::BrokeOff { heard: false },
            Why::FieldChanged,
            Why::Full,
        ];
        let whys = whys.into_iter().chain(languages.map(Why::NoModel));
        let listens = languages
            .into_iter()
            .flat_map(|language| [false, true].map(|hint| Marker::Listens { language, level: 90, hint }));
        let writes = [false, true].map(|then| Marker::Writes { then });
        [Marker::Opens].into_iter().chain(writes).chain(listens).chain(whys.map(Marker::Says))
    }

    const LISTENS: Marker = Marker::Listens { language: Language::ENGLISH, level: 90, hint: true };

    /// The marker shows from the ask on, before the process that hears has said a word, until the text
    /// is there, and says when the microphone has closed.
    #[test]
    fn a_dictation_shows_from_the_ask_to_the_text() {
        let mut played = Played::new();
        assert_eq!(played.marker(), None);
        played.listens();
        assert_eq!(played.marker(), Some(Marker::Opens));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        for words in ["Water the", "Water the peas"] {
            played.ear.hears(Heard::Words(line(words)));
            played.ear.hears(Heard::Closed);
            played.shows(Some(Marker::Writes { then: false }));
            assert_eq!(played.words(), Some(Words::SoFar(line(words))));
            assert_eq!(played.words(), None);
            // Were it to open again, that would show.
            played.ear.hears(Heard::Level(90));
            played.shows(Some(LISTENS));
        }
        played.dictation.as_ref().unwrap().finish();
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Finish { id: played.ear.id });
        played.ear.hears(Heard::Ended(Ok(line("Water the peas."))));
        played.shows(None);
        assert_eq!(played.words(), Some(Words::All(line("Water the peas."))));
    }

    /// The wave goes by how loud the user was, the latest last. A quiet room leaves it still, and so does
    /// what comes once the user has said all, when it is flat.
    #[test]
    fn the_wave_goes_by_the_voice() {
        let mut played = Played::new();
        played.listens();
        let wave = |played: &Played| played.dictation.as_ref().unwrap().wave();
        let hears = |played: &Played, level| {
            played.ear.hears(Heard::Level(level));
            played.shows(Some(Marker::Listens { language: Language::ENGLISH, level, hint: true }));
            wave(played)
        };
        let rests = wave(&played);
        for level in [60, 41, 62, 0, 61] {
            assert_eq!(hears(&played, level), rests);
        }
        let [_, loud, louder, quiet] = [100, 130, 180, 40].map(|level| hears(&played, level).highs);
        assert!(
            loud[WAVE_BARS - 1] < louder[WAVE_BARS - 1] && loud[WAVE_BARS - 1] == louder[WAVE_BARS - 2],
            "{loud:?} {louder:?}"
        );
        assert_eq!((quiet[WAVE_BARS - 1], quiet[WAVE_BARS - 2]), (rests.highs[WAVE_BARS - 1], louder[WAVE_BARS - 1]));
        played.dictation.as_ref().unwrap().finish();
        let done = wave(&played);
        assert!(done.stage == Stage::Done && done == hears(&played, 200));
    }

    /// What a process still has to say after another took its place ends no dictation of that one.
    #[test]
    fn the_last_process_ends_no_dictation_of_the_next() {
        let mut played = Played::new();
        played.listens();
        // Its thread rests after this, so what comes then is read only once another is there.
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        played.ear.id += 1;
        played.ear.hears(Heard::Ended(Ok(line("Peas."))));
        let last = played.ear.id;
        played.ear = Ear::new(&played.voice, || ());
        played.listens();
        assert_eq!(played.ear.id, last);
        thread::sleep(2 * READS);
        assert_eq!((played.words(), played.marker()), (None, Some(Marker::Opens)));
    }

    /// How a dictation ends is said for a while, and for as long as no words show.
    #[test]
    fn how_it_ends_is_said_at_first() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        let hint = |played: &Played, seconds| match played.voice.marker(played.at + Duration::from_secs(seconds)) {
            Some(Marker::Listens { hint, .. }) => hint,
            other => panic!("{other:?}"),
        };
        assert!(hint(&played, 5));
        played.ear.hears(Heard::Words(line("Water the")));
        while played.words().is_none() {
            played.woken.recv_timeout(SOON).unwrap();
        }
        assert_eq!([hint(&played, 1), hint(&played, 5)], [true, false]);
    }

    /// Nothing more comes of a dictation that was cancelled, but it shows until the process that hears
    /// says that the microphone is closed: by itself or, as it may be closed already, by the ending.
    #[test]
    fn a_cancelled_dictation_shows_until_the_microphone_is_closed() {
        for last in [Heard::Closed, Heard::Ended(Ok(line("Peas."))), Heard::Ended(Err(NoText::Cancelled))] {
            let mut played = Played::new();
            played.listens();
            played.ear.hears(Heard::Words(line("Water")));
            played.ear.hears(Heard::Level(90));
            played.shows(Some(LISTENS));
            played.dictation = None;
            assert_eq!(played.ear.asked().unwrap(), ToVoice::Cancel { id: played.ear.id });
            played.ear.hears(Heard::Words(line("Water the")));
            played.ear.hears(Heard::Level(91));
            played.shows(Some(Marker::Listens { language: Language::ENGLISH, level: 91, hint: true }));
            played.ear.hears(last);
            played.shows(None);
        }
    }

    /// Neither what does not decode nor what is of another dictation takes the marker away.
    #[test]
    fn only_the_dictation_itself_ends_it() {
        let mut played = Played::new();
        played.listens();
        let (before, last) = (played.ear.id, played.dictation.take().unwrap());
        played.listens();
        assert_eq!(last.words(), Some(Words::Shown), "it is over");
        send(&played.ear.end, &[0xff; 9], SendFlags::empty()).unwrap();
        for id in [before, played.ear.id + 1] {
            for heard in [Heard::Words(line("Beans")), Heard::Closed, Heard::Ended(Err(NoText::Cancelled))] {
                played.ear.end.send(&FromVoice { id, heard }).unwrap();
            }
        }
        played.woken.recv_timeout(SOON).unwrap();
        assert_eq!((played.marker(), played.words()), (Some(Marker::Opens), None));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
    }

    /// If there is no text, the marker says why for a while. What the user saw of their words is theirs
    /// if the dictation broke off, but not if in the end they are none.
    #[test]
    fn a_dictation_without_a_text_says_why() {
        for (end, why, words) in [
            (Some(NoText::NothingHeard), Why::NothingHeard, Words::Nothing),
            (Some(NoText::NoMicrophone), Why::NoMicrophone, Words::Shown),
            (Some(NoText::NoModel), Why::NoModel(Language::ENGLISH), Words::Shown),
            (Some(NoText::NotSetUp), Why::NoVoice, Words::Shown),
            (None, Why::BrokeOff { heard: true }, Words::Shown),
        ] {
            let mut played = Played::new();
            played.listens();
            played.ear.hears(Heard::Words(line("Water the")));
            match end {
                Some(end) => played.ear.hears(Heard::Ended(Err(end))),
                None => played.ear.end = ShellEnd::pair().unwrap().1,
            }
            played.shows(Some(Marker::Says(why)));
            assert_eq!(played.words(), Some(words), "{why:?}");
            let until = played.voice.due(Instant::now()).unwrap();
            assert!(until <= Instant::now() + SAYS);
            assert_eq!((played.voice.marker(until), played.voice.due(until)), (None, None));
        }
    }

    /// With nothing that hears, or none any more, a dictation does not begin, and the marker says so.
    #[test]
    fn a_system_that_cannot_listen_says_so() {
        let mut gone = Played::new();
        gone.ear.end = ShellEnd::pair().unwrap().1;
        gone.woken.recv_timeout(SOON).unwrap();
        for voice in [Voice::default(), gone.voice] {
            let now = Instant::now();
            assert!(voice.listen(Language::ENGLISH, now).is_none());
            assert_eq!(voice.marker(now), Some(Marker::Says(Why::NoVoice)));
        }
    }

    /// However much the process that hears sends, the shell draws only so often for it, and the latest.
    #[test]
    fn a_flood_wakes_the_shell_no_more_often() {
        let mut played = Played::new();
        played.listens();
        let from = Instant::now();
        for level in 0..100 {
            played.ear.hears(Heard::Level(level));
            thread::sleep(Duration::from_millis(2));
        }
        while played.marker() != Some(Marker::Listens { language: Language::ENGLISH, level: 99, hint: true }) {
            assert!(from.elapsed() < SOON);
            thread::sleep(READS);
        }
        let most = from.elapsed().div_duration_f32(READS) as usize + 1;
        assert!((1..=most).contains(&played.woken.try_iter().count()));
    }

    /// A shell that shows no marker any more closes the microphone.
    #[test]
    fn the_conduit_ends_with_the_marker() {
        let mut played = Played::new();
        played.listens();
        (played.voice, played.dictation) = (Voice::default(), None);
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Cancel { .. })));
        assert!(matches!(played.ear.asked(), Err(Error::Closed)));
    }

    /// Once the marker is out of sight the microphone closes, and what was heard so far is the text; but
    /// if it had closed by then, the whole text still comes. It opens for no one who doesn't see it.
    #[test]
    fn the_microphone_is_open_in_sight_only() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Words(line("Water the")));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        played.voice.seen(false);
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Cancel { id: played.ear.id });
        assert_eq!(played.words(), Some(Words::Shown));
        assert_eq!(played.marker(), Some(LISTENS), "until it is closed");
        played.ear.hears(Heard::Words(line("Water the peas")));
        played.ear.hears(Heard::Ended(Err(NoText::Cancelled)));
        played.shows(None);
        assert_eq!(played.words(), None, "what was not seen");
        assert!(played.voice.listen(Language::ENGLISH, Instant::now()).is_none());
        played.voice.says(Why::NoField, Instant::now());
        played.voice.seen(true);
        assert_eq!(played.marker(), None);
        played.listens();
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes { then: false }));
        played.voice.seen(false);
        played.ear.hears(Heard::Ended(Ok(line("Water the peas."))));
        played.shows(None);
        assert_eq!(played.words(), Some(Words::All(line("Water the peas."))));
        // One that opens it again is told to close it.
        played.voice.seen(true);
        played.listens();
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes { then: false }));
        played.voice.seen(false);
        played.ear.hears(Heard::Level(90));
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Cancel { id: played.ear.id });
    }

    /// Another process that hears, as when the system started it again, takes the place of the last,
    /// whose dictation breaks off, with none after it, and whose end is not the end of the next.
    #[test]
    fn another_takes_the_place_of_the_last() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes { then: false }));
        played.dictation.as_ref().unwrap().go_on(Language::SPANISH);
        assert_eq!(played.marker(), Some(Marker::Writes { then: true }));
        let ear = Ear::new(&played.voice, || ());
        played.shows(Some(Marker::Says(Why::BrokeOff { heard: false })));
        assert!(matches!(played.ear.asked(), Err(Error::Closed)));
        played.ear = ear;
        played.listens();
        played.woken.recv_timeout(SOON).unwrap();
        assert_eq!(played.marker(), Some(Marker::Opens));
    }

    /// The marker has the microphone's picture for as long as it may be open, and then only; and there
    /// is room for all it says.
    #[test]
    fn the_picture_is_there_while_the_microphone_may_be_open() {
        for marker in markers() {
            let (ink, open) = (marker.ink(), matches!(marker, Marker::Opens | Marker::Listens { .. }));
            assert_eq!(ink.iter().any(|quad| quad.uv == Icon::Microphone.uv()), open, "{marker:?}");
            assert!(ink.len() <= MARKER_QUADS, "{marker:?}: {}", ink.len());
            assert!(ink.iter().all(|quad| quad.rect[1][0] <= MARKER_WIDTH / 2.0), "{marker:?}");
        }
    }
}
