//! Dictation: the user speaks, and what they said becomes text. The process that hears (`speech`)
//! listens when it is asked to, and says how loud it is, the words so far, and then the text. There is
//! one dictation at a time.
//!
//! While the microphone may be open, the shell shows its [`Marker`] over all else: from the ask on,
//! until the process says that it is closed, or its conduit ends. It never goes by what the shell
//! asked for: one that is cancelled shows until the process has answered. The process is trusted no
//! further than that. What it says of a dictation that is over is dropped, and it is read at a pace of
//! the shell's own, however much it sends.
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

/// What the process that hears sent is read this often, and so many messages of it at once: a level
/// comes ten times a second, and the words once.
pub(crate) const READS: Duration = Duration::from_millis(100);
const AT_ONCE: usize = 32;
/// How long the marker says why there is no text.
const SAYS: Duration = Duration::from_secs(4);
/// The most quads the marker has: its surface over its edge, the picture, a line, and a bar over
/// another.
pub(crate) const MARKER_QUADS: usize = 64;
/// In a panel's pixels: how large the marker's picture is, how long and thick its bar, what is
/// between them and the text, how far its surface goes beyond those, aside and above, and how wide its
/// edge is.
const ICON: f32 = 32.0;
const BAR: [f32; 2] = [96.0, 8.0];
const GAP: f32 = 12.0;
const EDGE: [f32; 2] = [20.0, 2.0];
const LINE: f32 = 2.0;

/// What hears the user speak. Each clone is the same; with the last of them, the process that hears
/// sees its conduit end, and closes the microphone.
#[derive(Clone, Default)]
pub struct Voice(Arc<Mutex<State>>);

/// What the user says from now on, for one field. Dropped, it is cancelled: nothing more comes of it.
pub struct Dictation {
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
    now: Option<Now>,
    /// What came of it since that was last asked for.
    words: Option<Words>,
    /// Why there is no text, and until when the marker says it.
    why: Option<(&'static str, Instant)>,
}

/// The dictation that the process that hears has not ended yet.
struct Now {
    language: Language,
    microphone: Microphone,
    words: Option<Line>,
    /// The user wants none of it.
    cancelled: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Microphone {
    /// It may be open, for all the shell knows.
    Asked,
    /// And as loud as that.
    Open(u8),
    Closed,
}

/// What came of a dictation, for the field that it is for.
#[derive(Debug, PartialEq)]
pub enum Words {
    /// The words so far, instead of those before.
    SoFar(Line),
    /// It is over, with this text, if any.
    All(Option<Line>),
}

/// What the shell shows of a dictation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Marker {
    /// The microphone is about to open, or did.
    Opens,
    /// It is open, and as loud as that.
    Listens(Language, u8),
    /// It is closed, and the text is still to come.
    Writes,
    /// Why there is no text.
    Says(&'static str),
}

impl Voice {
    /// Has the process at the other end of `socket` hear the user, in place of the last, whose
    /// dictation breaks off. It `wakes` the shell when there may be something new, from a thread of its
    /// own.
    pub fn hear_by(&self, socket: OwnedFd, wakes: impl Fn() + Send + 'static) {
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

    /// Whether the user sees the marker. If not, the microphone closes, as by a key: what was heard so
    /// far is the text. And it doesn't open until they do.
    pub fn seen(&self, seen: bool) {
        let mut state = self.lock();
        state.unseen = !seen;
        let open = |now: &&mut Now| !now.cancelled && now.microphone != Microphone::Closed;
        if let Some(now) = state.now.as_mut().filter(|now| !seen && open(now)) {
            let words = now.words.take();
            state.words = Some(Words::All(words));
            state.cancel();
        }
    }

    /// Begins a dictation in `language` at `now`, in place of the last. If it can't, the marker says so.
    pub fn listen(&self, language: Language, now: Instant) -> Option<Dictation> {
        let mut state = self.lock();
        if state.unseen {
            return None;
        }
        let id = state.id.wrapping_add(1);
        if !state.tell(ToVoice::Listen { id, language }) {
            state.why = Some(("This system can't listen", now + SAYS));
            return None;
        }
        let begun = Now { language, microphone: Microphone::Asked, words: None, cancelled: false };
        (state.id, state.now, state.words, state.why) = (id, Some(begun), None, None);
        Some(Dictation { voice: self.clone(), id })
    }

    /// Has the marker say from `now` why there is no text, or not all of it.
    pub fn says(&self, why: &'static str, now: Instant) {
        self.lock().why = Some((why, now + SAYS));
    }

    /// What to show at `now`, if anything.
    pub fn marker(&self, now: Instant) -> Option<Marker> {
        let state = self.lock();
        match &state.now {
            Some(dictation) => match dictation.microphone {
                Microphone::Asked => Some(Marker::Opens),
                Microphone::Open(level) => Some(Marker::Listens(dictation.language, level)),
                Microphone::Closed => (!dictation.cancelled).then_some(Marker::Writes),
            },
            None => state.why.filter(|&(_, until)| now < until).map(|(why, _)| Marker::Says(why)),
        }
    }

    /// When the marker goes by itself, if it does after `now`.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        let state = self.lock();
        state.why.map(|(_, until)| until).filter(|&until| state.now.is_none() && now < until)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Dictation {
    /// What came of it since this was last called, if anything did. It is over once another began.
    pub fn words(&self) -> Option<Words> {
        let mut state = self.voice.lock();
        if state.id == self.id { state.words.take() } else { Some(Words::All(None)) }
    }

    /// Ends it as a pause does: its text comes.
    pub fn finish(&self) {
        self.voice.lock().tell(ToVoice::Finish { id: self.id });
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
        state.words = None;
        state.cancel();
    }
}

impl Marker {
    /// Its ink, in a panel's pixels, around its middle, which is at nothing: on a surface with an edge,
    /// in colour while the microphone may be open, to stand out from an app's under it.
    pub(crate) fn ink(self) -> Vec<Quad> {
        let (says, open) = match self {
            Marker::Opens => ("One moment…", true),
            Marker::Listens(Language::ENGLISH, _) => ("Listening · EN", true),
            Marker::Listens(Language::SPANISH, _) => ("Listening · ES", true),
            Marker::Listens(..) => ("Listening", true),
            Marker::Writes => ("Writing…", false),
            Marker::Says(why) => (why, false),
        };
        let picture = if open { ICON + GAP } else { 0.0 };
        let bar = if matches!(self, Marker::Listens(..)) { GAP + BAR[0] } else { 0.0 };
        let (said, high) = (panels::measure(says) * NOTICE, panels::LINE_HEIGHT * NOTICE);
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
        ink.extend(panels::quads(says, NOTICE, [left + picture, top], role.color()));
        if let Marker::Listens(_, level) = self {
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

impl State {
    /// Sends `ask`: whether it went. It never waits.
    fn tell(&self, ask: ToVoice) -> bool {
        self.conduit.as_ref().is_some_and(|conduit| matches!(conduit.try_send(&ask), Ok(TrySend::Sent)))
    }

    /// Has the process that hears close the microphone, and drop what it heard, unless it is to already.
    fn cancel(&mut self) {
        if let Some(now) = self.now.as_mut().filter(|now| !now.cancelled) {
            now.cancelled = true;
            self.tell(ToVoice::Cancel { id: self.id });
        }
    }

    /// Takes in what the process that hears said by `now`.
    fn hears(&mut self, FromVoice { id, heard }: FromVoice, now: Instant) {
        let Some(dictation) = self.now.as_mut().filter(|_| id == self.id) else { return };
        match heard {
            Heard::Level(level) => dictation.microphone = Microphone::Open(level),
            Heard::Closed => dictation.microphone = Microphone::Closed,
            Heard::Words(_) if dictation.cancelled => {}
            Heard::Words(words) => {
                dictation.words = Some(words.clone());
                self.words = Some(Words::SoFar(words));
            }
            Heard::Ended(text) => self.ends(text, now),
        }
    }

    /// The dictation, if there is one, ended by `now` with this `text`. If the model made out no word
    /// in the end, those it guessed before go; if it could not go on, they are what there is.
    fn ends(&mut self, text: Result<Line, NoText>, now: Instant) {
        let Some(dictation) = self.now.take().filter(|dictation| !dictation.cancelled) else { return };
        let why = match text {
            Ok(text) => return self.words = Some(Words::All(Some(text))),
            Err(NoText::NothingHeard) => "Nothing heard",
            Err(NoText::NoMicrophone) => "No microphone",
            Err(NoText::NoModel) => match dictation.language {
                Language::ENGLISH => "No speech model for English",
                Language::SPANISH => "No speech model for Spanish",
                _ => "No speech model for this language",
            },
            Err(NoText::Cancelled) => "The listening stopped",
        };
        self.why = Some((why, now + SAYS));
        self.words = Some(Words::All(dictation.words.filter(|_| text != Err(NoText::NothingHeard))));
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
            match sent {
                Ok(Some(sent)) => voice.lock().hears(sent, Instant::now()),
                Ok(None) => break,
                Err(Error::Closed | Error::Io(_)) => {
                    let mut state = voice.lock();
                    // Unless another is in its place.
                    if state.conduit.as_ref().is_some_and(|kept| Arc::ptr_eq(kept, conduit)) {
                        state.lets_go(Instant::now());
                    }
                    drop(state);
                    return wakes();
                }
                // That message alone is none.
                Err(_) => {}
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
    }

    impl Played {
        fn new() -> Played {
            let ((wakes, woken), voice) = (channel(), Voice::default());
            let ear = Ear::new(&voice, move || wakes.send(()).unwrap_or_default());
            Played { voice, dictation: None, ear, woken }
        }

        /// Begins a dictation in English, which the process that hears is asked for.
        fn listens(&mut self) {
            self.dictation = Some(self.voice.listen(Language::ENGLISH, Instant::now()).unwrap());
            assert!(matches!(self.ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        }

        fn words(&self) -> Option<Words> {
            self.dictation.as_ref().unwrap().words()
        }

        fn marker(&self) -> Option<Marker> {
            self.voice.marker(Instant::now())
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

    const LISTENS: Marker = Marker::Listens(Language::ENGLISH, 90);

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
            played.shows(Some(Marker::Writes));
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
        assert_eq!(played.words(), Some(Words::All(Some(line("Water the peas.")))));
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
            played.shows(Some(Marker::Listens(Language::ENGLISH, 91)));
            played.ear.hears(last);
            played.shows(None);
        }
    }

    /// Neither what does not decode nor what is of another dictation takes the marker away.
    #[test]
    fn only_the_dictation_itself_ends_it() {
        let mut played = Played::new();
        played.listens();
        let before = played.ear.id;
        played.listens();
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
        for (end, why, stays) in [
            (Some(NoText::NothingHeard), "Nothing heard", false),
            (Some(NoText::NoMicrophone), "No microphone", true),
            (Some(NoText::NoModel), "No speech model for English", true),
            (None, "The listening stopped", true),
        ] {
            let mut played = Played::new();
            played.listens();
            played.ear.hears(Heard::Words(line("Water the")));
            match end {
                Some(end) => played.ear.hears(Heard::Ended(Err(end))),
                None => played.ear.end = ShellEnd::pair().unwrap().1,
            }
            played.shows(Some(Marker::Says(why)));
            assert_eq!(played.words(), Some(Words::All(stays.then(|| line("Water the")))), "{why}");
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
            assert_eq!(voice.marker(now), Some(Marker::Says("This system can't listen")));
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
        while played.marker() != Some(Marker::Listens(Language::ENGLISH, 99)) {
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
        assert_eq!(played.words(), Some(Words::All(Some(line("Water the")))));
        assert_eq!(played.marker(), Some(LISTENS), "until it is closed");
        assert!(played.voice.listen(Language::ENGLISH, Instant::now()).is_none());
        played.voice.seen(true);
        played.listens();
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes));
        played.voice.seen(false);
        played.ear.hears(Heard::Ended(Ok(line("Water the peas."))));
        played.shows(None);
        assert_eq!(played.words(), Some(Words::All(Some(line("Water the peas.")))));
    }

    /// Another process that hears, as when the system started it again, takes the place of the last,
    /// whose dictation breaks off, and whose end is not the end of the next.
    #[test]
    fn another_takes_the_place_of_the_last() {
        let mut played = Played::new();
        played.listens();
        let ear = Ear::new(&played.voice, || ());
        played.shows(Some(Marker::Says("The listening stopped")));
        assert!(matches!(played.ear.asked(), Err(Error::Closed)));
        played.ear = ear;
        played.listens();
        played.woken.recv_timeout(SOON).unwrap();
        assert_eq!(played.marker(), Some(Marker::Opens));
    }

    /// The marker has the microphone's picture for as long as it may be open, and then only; and there
    /// is room for the longest.
    #[test]
    fn the_picture_is_there_while_the_microphone_may_be_open() {
        for (marker, open) in [
            (Marker::Opens, true),
            (LISTENS, true),
            (Marker::Writes, false),
            (Marker::Says("Speaking goes into text fields, not passwords"), false),
        ] {
            let ink = marker.ink();
            assert_eq!(ink.iter().any(|quad| quad.uv == Icon::Microphone.uv()), open, "{marker:?}");
            assert!(ink.len() <= MARKER_QUADS, "{marker:?}: {}", ink.len());
        }
    }
}
