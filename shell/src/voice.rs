//! Dictation: the user speaks, and what they said becomes text, sentence by sentence. The process that
//! hears (`voice`) listens when it is asked to, until it is told to stop, and says in the messages of
//! `speech` how loud it is, the words so far, and then the text of each sentence. There is one dictation
//! at a time. Nothing that is said goes to a log, which has only when the microphone opens and closes, and
//! why (`mic_log`).
//!
//! A field that the user picked listens (`views`) for as long as they are there, the marker is in sight
//! and they have not muted it. That, and the language, hold for all fields.
//!
//! # The marker
//!
//! While the microphone may be open, the shell shows its [`Marker`] over all else: from the ask on,
//! until the process says that it is closed, or its conduit ends. It never goes by what the shell
//! asked for: one that is cancelled shows until the process has answered.
//!
//! The process is trusted no further than that:
//!
//! - What it says of a dictation that is over is dropped.
//! - It is read at a pace of the shell's own, however much it sends.
//! - One that hangs is let go of: it takes no more asks, or has not said that the microphone is closed
//!   `CLOSES` after it was asked to close it.
//!
//! # How a dictation ends
//!
//! - With all that was said (`Dictation::finish`): the user mutes it or is about to leave the field, or
//!   the marker goes out of sight. Another begins only after that.
//! - With the sentences before and the words that show by then: it breaks off, which the marker says, and
//!   the user is to pick the field anew.
//! - With nothing more: dropped, as the user has left the field.
//!
//! # Who has the turn
//!
//! An app may speak too (`Voice::say`), on the panel that the user has before them, but never while the
//! microphone may be open. The user comes first: a dictation that is to begin cuts what is said, begins
//! only once that is silent, and keeps the apps from another text until then.
//!
//! The device's own signs (`Voice::sign`), that it begins or ends, need no panel, and nothing but the microphone cuts
//! them.

use std::{
    collections::VecDeque,
    mem,
    os::fd::OwnedFd,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    thread,
    time::{Duration, Instant},
};

use conduits::{Error, TrySend};
use panels::{Icon, Quad, Role};
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::read as read_fd,
    net::{Shutdown, shutdown},
    time::{
        Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create, timerfd_settime,
    },
};
use speech::{
    FromVoice, Heard, Language, Line, ShellEnd, Stopped, ToVoice,
    speaker::{self, Said, Sign, Utterance},
};

use crate::{mic_log::MicLog, speaker::Speaker, views::NOTICE};

/// What the process that hears sent is read this often, and so many messages of it at once; and the
/// view that the user speaks in looks as often what came of it.
pub(crate) const READS: Duration = speech::LEVEL_EVERY;
const AT_ONCE: usize = 32;
/// How many of the last levels show on the key to speak, and how loud is quiet there, and as loud as
/// it shows.
const WAVE_BARS: usize = 7;
const QUIET: u8 = 64;
const LOUD: u8 = 200;
/// By how much what the marker shows of the level goes up and down.
const LEVELS: u8 = 16;
/// The most that waits to be taken: a sentence takes seconds to say, and the view looks each `READS`.
const WAITS: usize = 256;
/// How long the process that hears has to say that the microphone is closed, once it was asked to close it.
const CLOSES: Duration = Duration::from_secs(2);
/// How long a sign waits for the microphone to be closed. The system ends 1.5 s after it said so, which has to be
/// enough for the sign, too.
const SIGNS: Duration = Duration::from_millis(400);
/// How long the marker says why nothing hears any more: the user may be looking elsewhere.
const SAYS: Duration = Duration::from_secs(6);
/// Why the microphone is closed, for the log, as the process that hears ended.
const GONE: &str = "what hears has gone";
/// How long it says at first how to mute it.
const HINTS: Duration = Duration::from_secs(4);
/// The most quads the marker has: its surface over its edge, the picture, a line, and a bar over
/// another.
pub(crate) const MARKER_QUADS: usize = 64;
/// How wide it is at most, in a panel's pixels, whatever it says: a window has room for that beside a
/// panel at the side.
pub const MARKER_WIDTH: f32 = 612.0;
/// Half of that, and of how high it is.
pub(crate) const MARKER_HALF: [f32; 2] = [MARKER_WIDTH / 2.0, panels::LINE_HEIGHT * NOTICE / 2.0 + EDGE[1] + LINE];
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

/// What hears the user speak, and speaks to them. Each clone is the same; with the last of them, the
/// process that hears sees its conduit end, and closes the microphone, and the one that speaks is silent.
#[derive(Clone, Default)]
pub(crate) struct Voice(Arc<Mutex<State>>);

/// What the user says from now on, for one field. Dropped, it is cancelled: nothing more comes of it.
pub(crate) struct Dictation {
    pub language: Language,
    voice: Voice,
    id: u32,
}

/// Why a text is not said.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Unsaid {
    /// It only just came.
    NotTried,
    /// The microphone may be open, or is about to be.
    Microphone,
    /// Its panel doesn't show before the user: it may, soon.
    NotAhead,
    /// Nothing is there to speak, or it has too much to answer: it may be, soon.
    NoSpeaker,
    /// Its app has no grant for that.
    NotAllowed,
}

impl Unsaid {
    /// For the log.
    pub fn text(self) -> &'static str {
        match self {
            Unsaid::NotTried => "a newer one came at once",
            Unsaid::Microphone => "the microphone is open, or about to be",
            Unsaid::NotAhead => "its panel didn't show before the user in time",
            Unsaid::NoSpeaker => "nothing was there to speak in time",
            Unsaid::NotAllowed => "its app may not speak",
        }
    }
}

/// What an app says. Dropped, it is cut.
pub(crate) struct Speech {
    voice: Voice,
    id: u32,
}

/// What an app has kept, to be said later.
pub(crate) struct Keep {
    voice: Voice,
    id: u32,
}

#[derive(Default)]
struct State {
    /// The process that hears, if there is one.
    hearer: Option<Arc<Hearer>>,
    /// The user can't see the marker.
    unseen: bool,
    /// The dictations whose microphone it was asked to close and has not yet, by their ids, the first asked
    /// first, and until when it has time. They stay as another begins.
    closes: VecDeque<(u32, Instant)>,
    /// The id of the dictation begun last.
    id: u32,
    /// The language that the user speaks in, if they chose one.
    language: Option<Language>,
    /// They have muted it.
    muted: bool,
    /// A field is to listen once the last text is there.
    again: bool,
    /// The panel whose view they picked a field in last, since this process hears.
    panel: Option<usize>,
    /// The panel before the user, once that is known.
    ahead: Option<usize>,
    going: Option<Going>,
    /// What came of it since that was last asked for.
    words: Vec<Words>,
    /// Why there is no text, and until when the marker says it.
    why: Option<(Why, Instant)>,
    speaker: Speaker,
    /// What is to be played once the microphone is closed, and until when.
    sign: Option<(Sign, Instant)>,
    /// What the user did last for a field to listen.
    asked: Asked,
    log: MicLog,
}

/// What the user did for a field to listen.
#[derive(Clone, Copy, Default)]
enum Asked {
    #[default]
    Picked,
    Unmuted,
    /// They see the marker again.
    Sees,
    /// Nothing since it did: it goes on after a press.
    Before,
}

struct Hearer {
    conduit: ShellEnd,
    /// Runs out as the first of `State::closes` does, or before.
    timer: OwnedFd,
}

/// The dictation that the process that hears has not ended yet.
struct Going {
    since: Instant,
    language: Language,
    microphone: Microphone,
    /// How loud it was the last times, the latest at the end.
    levels: [u8; WAVE_BARS],
    /// The marker says at first how to mute it.
    hint: bool,
    /// Its microphone is to close, and the last text to come.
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
/// height. They have no colour once it listens no more, and lie flat unless it is to again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Wave {
    highs: [u8; WAVE_BARS],
    stage: Stage,
}

/// How far a dictation is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Listens,
    /// The user muted it.
    Done,
    /// It listens again after the last text.
    Next,
}

/// What came of a dictation, for the field that it is for.
#[derive(Debug, PartialEq)]
pub(crate) enum Words {
    /// The words so far of a sentence, instead of those before.
    SoFar(Line),
    /// That is over, with this text, if any word was made out.
    Sentence(Option<Line>),
    /// All that was said before a [`Dictation::next`] has come.
    Next,
    /// It is over, with the words that show by then; and whether it `broke` off.
    Over { broke: bool },
}

/// Why nothing hears.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// The process that hears has no model at all.
    NoVoice,
    /// No process hears, and none is to, as the user muted it.
    Muted,
    /// No field has the focus.
    NoField,
    /// One for a password has it.
    Password,
    /// No microphone opened, or the one that did is gone.
    NoMicrophone,
    /// The process has no model for this language.
    NoModel(Language),
    /// The process had no time for all that was said.
    Behind,
    /// It ended before its time.
    BrokeOff,
    /// The process hangs, and was let go of, which has it ended.
    Hangs,
    /// The field where they spoke asks for something else now, or has gone.
    FieldChanged,
    /// The field took a part of what was said.
    Full,
}

/// What the shell shows of a dictation, over all else.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Marker {
    /// The microphone is about to open, or did.
    Opens,
    /// It is open, and as loud as this. With the `hint` it says how to mute it, too.
    Listens {
        language: Language,
        level: u8,
        hint: bool,
    },
    /// It is closed, and the last text is still to come; and `then` it opens again.
    Writes {
        then: bool,
    },
    Says(Why),
}

/// The two letters of the `language`.
pub(crate) fn tag(language: Language) -> String {
    format!("{language:?}").to_uppercase()
}

impl Going {
    /// Whether nothing more is heard, though the last text may be still to come.
    fn is_over(&self) -> bool {
        self.done || self.microphone == Microphone::Closed
    }
}

impl Voice {
    /// Has the process at the other end of `socket` hear the user, in place of the last, whose
    /// dictation breaks off. It `wakes` the shell when there may be something new, from a thread of its
    /// own.
    pub(crate) fn hear_by(&self, socket: OwnedFd, wakes: impl Fn() + Send + 'static) {
        let begun = ShellEnd::try_from(socket).map_err(|e| e.to_string()).and_then(|conduit| {
            let timer = timerfd_create(TimerfdClockId::Monotonic, TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK);
            let timer = timer.map_err(|e| e.to_string())?;
            let (hearer, state) = (Arc::new(Hearer { conduit, timer }), Arc::downgrade(&self.0));
            let kept = hearer.clone();
            let read = move || {
                cores::leave();
                read(&hearer, &state, &wakes)
            };
            thread::Builder::new().name("voice".into()).spawn(read).map_err(|e| e.to_string())?;
            Ok(kept)
        });
        let mut state = self.lock();
        state.lets_go("another process hears", Instant::now());
        match begun {
            Ok(hearer) => state.hearer = Some(hearer),
            Err(e) => eprintln!("No dictation: {e}"),
        }
    }

    /// Has the process at the other end of `socket` speak, in place of the last.
    pub(crate) fn speak_by(&self, socket: OwnedFd) {
        self.lock().speaker.speak_by(socket);
    }

    /// Has this, of the app on this `panel`, said by `now`, in place of any other.
    pub(crate) fn say(&self, panel: usize, what: &Utterance, now: Instant) -> Result<Speech, Unsaid> {
        let mut state = self.lock();
        if state.may_hear() || state.speaker.yields(now).is_some() {
            return Err(Unsaid::Microphone);
        }
        if state.ahead != Some(panel) || state.unseen {
            return Err(Unsaid::NotAhead);
        }
        let id = state.speaker.say(what).ok_or(Unsaid::NoSpeaker)?;
        Ok(Speech { voice: self.clone(), id })
    }

    /// Plays this from `now` on, whatever shows, or once the microphone is closed, if that is soon. As the device ends
    /// it closes for that.
    pub(crate) fn sign(&self, sign: Sign, now: Instant) {
        eprintln!("Sign: {sign:?}");
        let mut state = self.lock();
        if sign == Sign::Off {
            state.unpick("the device ends, or sleeps");
        }
        state.sign = Some((sign, now + SIGNS));
        state.signs(now);
    }

    /// Whether a sign plays by `now`, or is about to.
    pub(crate) fn signs(&self, now: Instant) -> bool {
        let mut state = self.lock();
        state.signs(now);
        state.sign.is_some() || state.speaker.signs()
    }

    /// Has the sound of this made and kept, unless there is nothing to do it now.
    pub(crate) fn keep(&self, what: &Utterance) -> Option<Keep> {
        let id = self.lock().speaker.keep(what)?;
        Some(Keep { voice: self.clone(), id })
    }

    /// The user has the panel `ahead` before them by `now`: what the app of another says is cut.
    pub(crate) fn faces(&self, ahead: usize, now: Instant) {
        let mut state = self.lock();
        if state.ahead.replace(ahead) != Some(ahead) {
            state.speaker.hush(now);
        }
    }

    /// Cuts what an app says by `now`, if one does.
    pub(crate) fn hush(&self, now: Instant) {
        self.lock().speaker.hush(now);
    }

    /// Whether the user sees the marker. The microphone is to be open only if they do: as it goes from their
    /// sight it closes, and only the text of what they said by then still comes; and what an app says is cut.
    /// Whether that changed.
    pub(crate) fn seen(&self, seen: bool) -> bool {
        let mut state = self.lock();
        let changed = mem::replace(&mut state.unseen, !seen) == seen;
        if !seen {
            state.finish("nothing shows that it is open");
            state.speaker.hush(Instant::now());
        } else if changed {
            state.asked = Asked::Sees;
        }
        changed
    }

    /// Whether a process hears.
    pub(crate) fn can_hear(&self) -> bool {
        self.lock().hearer.is_some()
    }

    /// The language that the user speaks in, now or next.
    pub(crate) fn language(&self) -> Language {
        self.lock().language()
    }

    /// Has them speak in this one from the next dictation on, in any field.
    pub(crate) fn speak_in(&self, language: Language) {
        self.lock().language = Some(language);
    }

    /// Has nothing listen from now on, in whatever field, or again.
    pub(crate) fn mute(&self, muted: bool) {
        let mut state = self.lock();
        if state.muted && !muted {
            state.asked = Asked::Unmuted;
        }
        (state.muted, state.again) = (muted, !muted);
    }

    pub(crate) fn is_muted(&self) -> bool {
        self.lock().muted
    }

    /// Whether what the user picks may listen: they have not muted it, and see the marker, and something
    /// hears.
    pub(crate) fn may_listen(&self) -> bool {
        let state = self.lock();
        !state.muted && !state.unseen && state.hearer.is_some()
    }

    /// Takes it that the user picked a field on this `panel`, and so left any elsewhere, where only the last
    /// text is still to come.
    pub(crate) fn pick(&self, panel: usize) {
        let mut state = self.lock();
        state.asked = Asked::Picked;
        // It may have gone since the view asked.
        if state.hearer.is_some() && state.panel.replace(panel) != Some(panel) {
            state.again = !state.muted;
            state.finish("a field on another panel is picked");
        }
    }

    /// Takes it that the user is in no field that they picked, from this moment on, whatever a view still has to do.
    pub(crate) fn unpick(&self) {
        self.lock().unpick("the field is forgotten");
    }

    /// Whether that was on this one, and for the process that hears now.
    pub(crate) fn picked_on(&self, panel: usize) -> bool {
        self.lock().panel == Some(panel)
    }

    /// Begins a dictation at `now` in the language the user chose, but not before all of the last is there,
    /// nor before no app speaks any more, which this cuts: it is to be called again until it begins. With the
    /// `hint` the marker says at first how to mute it.
    pub(crate) fn listen(&self, hint: bool, now: Instant) -> Option<Dictation> {
        let mut state = self.lock();
        let (id, language) = (state.id.wrapping_add(1), state.language());
        let writes = !state.words.is_empty() || state.going.as_ref().is_some_and(|going| !going.cancelled);
        if writes || state.unseen || !state.speaker.gives_way(now) || !state.tell(ToVoice::Listen { id, language }) {
            return None;
        }
        let (microphone, levels) = (Microphone::Asked, [0; WAVE_BARS]);
        let begun = Going { since: now, language, microphone, levels, hint, done: false, cancelled: false };
        (state.id, state.going, state.why, state.again) = (id, Some(begun), None, false);
        let why = match mem::replace(&mut state.asked, Asked::Before) {
            Asked::Picked => "a field is picked",
            Asked::Unmuted => "it is unmuted",
            Asked::Sees => "the picture is back",
            Asked::Before => "the field goes on",
        };
        let panel = state.panel;
        state.log.opens(id, panel, language, why, now);
        Some(Dictation { language, voice: self.clone(), id })
    }

    /// Has the marker say from `now` why nothing hears, if the user sees it.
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
                    let hint = going.hint && now < going.since + HINTS;
                    let [.., level] = going.levels;
                    // It rests in a quiet room.
                    let level = if level < QUIET { 0 } else { level - level % LEVELS };
                    Some(Marker::Listens { language: going.language, level, hint })
                }
                Microphone::Closed => (!going.cancelled).then_some(Marker::Writes { then: going.done && state.again }),
            },
            // It opens once no app speaks any more.
            None if state.speaker.yields(now).is_some() => Some(Marker::Opens),
            // Its text is there, and is about to be taken.
            None if state.why.is_none() && state.again && !state.words.is_empty() => {
                Some(Marker::Writes { then: true })
            }
            None => state.why.filter(|&(_, until)| now < until).map(|(why, _)| Marker::Says(why)),
        }
    }

    /// When the marker goes by itself, if it does after `now`.
    pub(crate) fn due(&self, now: Instant) -> Option<Instant> {
        let state = self.lock();
        let says = state.why.map(|(_, until)| until).filter(|&until| now < until);
        state.speaker.yields(now).or(says).filter(|_| state.going.is_none())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Dictation {
    /// What came of it since this was last called, in order. It broke off if another began.
    pub fn words(&self) -> Vec<Words> {
        let mut state = self.voice.lock();
        if state.id == self.id { mem::take(&mut state.words) } else { vec![Words::Over { broke: true }] }
    }

    /// Ends the sentence as a pause does, and goes on in `language`: [`Words::Next`] comes after its text.
    pub fn next(&mut self, language: Language) {
        self.language = language;
        let mut state = self.voice.lock();
        if let Some(going) = state.going(self.id) {
            going.language = language;
            state.tell(ToVoice::Next { id: self.id, language });
        }
    }

    /// Ends it: the text of what was said by now comes.
    pub fn finish(&self) {
        let mut state = self.voice.lock();
        if state.id == self.id {
            let why = if state.muted { "it is muted" } else { "a press waits for the last text" };
            state.finish(why);
        }
    }

    /// Asks for its end again, if the microphone may be open still though it is to close: whether so.
    pub fn finish_again(&self) -> bool {
        let mut state = self.voice.lock();
        let closing = |going: &mut Going| going.done && going.microphone != Microphone::Closed;
        let again = state.going(self.id).is_some_and(closing);
        if again {
            state.tell(ToVoice::Finish { id: self.id });
        }
        again
    }

    /// Whether something that the user said may be still to come: only the process that hears knows, which
    /// ends at once if nothing is.
    pub fn is_unfinished(&self) -> bool {
        let state = self.voice.lock();
        let opened = |going: &Going| going.microphone != Microphone::Asked;
        state.id == self.id && (!state.words.is_empty() || state.going.as_ref().is_some_and(opened))
    }

    /// Whether the user has said all, though its text may be still to come.
    pub fn is_done(&self) -> bool {
        self.voice.lock().going(self.id).is_none_or(|going| going.is_over())
    }

    /// How loud the user was the last times, for the key to speak.
    pub fn wave(&self) -> Wave {
        let mut state = self.voice.lock();
        let next = state.again;
        let Some(going) = state.going(self.id).filter(|going| !going.is_over()) else {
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
    fn drop(&mut self) {
        let mut state = self.voice.lock();
        if state.id != self.id {
            return;
        }
        state.words.clear();
        let full = matches!(state.why, Some((Why::Full, _)));
        state.cancel(if full { "the field is full" } else { "the field is left, or has gone" });
    }
}

impl Speech {
    /// How far it is, once its sound begins.
    pub fn said(&self) -> Option<Said> {
        self.voice.lock().speaker.said(self.id)
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.voice.lock().speaker.cut(self.id, Instant::now());
    }
}

impl Keep {
    /// Whether it is kept, once that is known.
    pub fn kept(&self) -> Option<speaker::Kept> {
        self.voice.lock().speaker.kept(self.id)
    }
}

impl Drop for Keep {
    fn drop(&mut self) {
        self.voice.lock().speaker.forget(self.id);
    }
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::NoVoice => "Speech isn't set up on this system",
            Why::Muted => "Speech isn't available, and is muted",
            Why::NoField => "Choose a text field first",
            Why::Password => "Passwords can't be spoken",
            Why::NoMicrophone => "No microphone",
            Why::NoModel(Language::ENGLISH) => "Can't hear English on this system",
            Why::NoModel(Language::SPANISH) => "Can't hear Spanish on this system",
            Why::NoModel(_) => "Can't hear this language on this system",
            Why::Behind => "Listening stopped, it was too much at once",
            Why::BrokeOff => "Listening stopped",
            Why::Hangs => "Speech got stuck, and is being stopped",
            Why::FieldChanged => "Listening stopped, the field changed",
            Why::Full => "Listening stopped, the field is full",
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
                let hint = if hint { " · Ctrl+Space mutes" } else { "" };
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
        let (aside, above) = (EDGE[0] + LINE, MARKER_HALF[1]);
        let surface = [[left - aside, -above], [right + aside, above]];
        let mut ink = panels::pill(surface, LINE, [edge, Role::Panel].map(Role::color)).to_vec();
        if open {
            let rect = [[left, -ICON / 2.0], [left + ICON, ICON / 2.0]];
            ink.push(Quad::new(rect, Icon::Microphone.uv(), Role::Accent.color()));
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
    fn language(&self) -> Language {
        self.language.unwrap_or(Language::ENGLISH)
    }

    /// Whether the microphone may be open.
    fn may_hear(&self) -> bool {
        self.going.as_ref().is_some_and(|going| going.microphone != Microphone::Closed)
    }

    /// Plays the sign that waits, if there is one, once it may by `now`, or drops it as it is late.
    fn signs(&mut self, now: Instant) {
        let may_hear = self.may_hear();
        if let Some((sign, until)) = self.sign.take_if(|(_, until)| !may_hear || now >= *until)
            && now < until
        {
            self.speaker.sign(sign);
        }
    }

    /// Sends `ask`: whether it went. It never waits. A process that takes no more could leave the
    /// microphone open: it is let go of.
    fn tell(&mut self, ask: ToVoice) -> bool {
        let Some(hearer) = &self.hearer else { return false };
        match hearer.conduit.try_send(&ask) {
            Ok(TrySend::Sent) => return true,
            Err(Error::Closed) => self.lets_go(GONE, Instant::now()),
            _ => self.hangs(Instant::now()),
        }
        false
    }

    /// Has the process that hears close the microphone, as this `ask` does, and says `why` in the log: for that it has
    /// `CLOSES`.
    fn close(&mut self, ask: ToVoice, why: &'static str) {
        self.log.is_to_close(self.id, why);
        if self.may_hear() && self.closes.iter().all(|(id, _)| *id != self.id) {
            let now = Instant::now();
            self.closes.push_back((self.id, now + CLOSES));
            // For one before it the timer runs already.
            if self.closes.len() == 1 {
                self.waits(now);
            }
        }
        self.tell(ask);
    }

    /// Waits from `now` for the first microphone that is to close, or lets go of the process if its time is over.
    fn waits(&mut self, now: Instant) {
        let (Some(hearer), Some((_, until))) = (&self.hearer, self.closes.front()) else { return };
        let left = until.saturating_duration_since(now);
        let none = Timespec { tv_sec: 0, tv_nsec: 0 };
        let once = Itimerspec { it_interval: none, it_value: left.try_into().unwrap_or(none) };
        // With no time left it would never run out.
        if left.is_zero() || timerfd_settime(&hearer.timer, TimerfdTimerFlags::empty(), &once).is_err() {
            self.hangs(now);
        }
    }

    /// The dictation `id`, if it has not ended.
    fn going(&mut self, id: u32) -> Option<&mut Going> {
        self.going.as_mut().filter(|_| id == self.id)
    }

    fn unpick(&mut self, why: &'static str) {
        (self.panel, self.again) = (None, false);
        self.finish(why);
    }

    /// Has the process that hears close the microphone, and write what it heard by now, unless it is to
    /// already.
    fn finish(&mut self, why: &'static str) {
        if let Some(going) = self.going.as_mut().filter(|going| !going.is_over() && !going.cancelled) {
            going.done = true;
            self.close(ToVoice::Finish { id: self.id }, why);
        }
    }

    /// Has the process that hears close the microphone, and drop what it heard, unless it is to already.
    fn cancel(&mut self, why: &'static str) {
        if let Some(going) = self.going.as_mut().filter(|going| !going.cancelled) {
            going.cancelled = true;
            self.close(ToVoice::Cancel { id: self.id }, why);
        }
    }

    /// Takes in what the process that hears said by `now`.
    fn takes(&mut self, FromVoice { id, heard }: FromVoice, now: Instant) {
        if matches!(heard, Heard::Closed | Heard::Ended(_)) {
            self.closes.retain(|(asked, _)| *asked != id);
        }
        match heard {
            Heard::Closed => self.log.is_closed(id, now),
            Heard::Ended(end) => self.log.is_over(id, self.why_ended(end).map_or("it is done", Why::text), now),
            _ => {}
        }
        // What it said before the end came before that: it hears on.
        if self.going.is_none() && matches!(heard, Heard::Level(_)) {
            return self.hangs(now);
        }
        let Some(going) = self.going(id) else { return };
        match heard {
            // It was not closed, or opened again by itself.
            Heard::Level(_) if going.microphone == Microphone::Closed => self.hangs(now),
            Heard::Level(level) => {
                going.microphone = Microphone::Open;
                going.levels.rotate_left(1);
                going.levels[WAVE_BARS - 1] = level;
            }
            Heard::Closed => going.microphone = Microphone::Closed,
            Heard::Ended(end) => self.ends(end, now),
            _ if going.cancelled => {}
            Heard::Words(words) => {
                self.words.pop_if(|last| matches!(last, Words::SoFar(_)));
                self.words.push(Words::SoFar(words));
            }
            Heard::Sentence(text) => self.words.push(Words::Sentence(text)),
            Heard::Next => self.words.push(Words::Next),
        }
        if self.words.len() > WAITS {
            self.hangs(now);
        }
    }

    /// Why the dictation that is going came to this `end`, if not as the user had it.
    fn why_ended(&self, end: Result<(), Stopped>) -> Option<Why> {
        match end {
            Ok(()) if self.going.as_ref().is_some_and(|going| going.done) => None,
            Ok(()) | Err(Stopped::Cancelled) => Some(Why::BrokeOff),
            Err(Stopped::NoMicrophone) => Some(Why::NoMicrophone),
            Err(Stopped::Behind) => Some(Why::Behind),
            Err(Stopped::NoModel) => {
                Some(Why::NoModel(self.going.as_ref().map_or(self.language(), |going| going.language)))
            }
            Err(Stopped::NotSetUp) => Some(Why::NoVoice),
        }
    }

    /// The dictation, if there is one, ended by `now`: as the user had it, or for what reason.
    fn ends(&mut self, end: Result<(), Stopped>, now: Instant) {
        let why = self.why_ended(end);
        if self.going.take().is_none_or(|going| going.cancelled) {
            return;
        }
        self.words.push(Words::Over { broke: why.is_some() });
        self.why = why.map(|why| (why, now + SAYS));
    }

    /// Lets go of the process that hears by `now`, which so sees its conduit end, and closes the
    /// microphone. That is taken as closed at once: one that hangs may still have it open as an app speaks.
    /// The thread that reads that ends too. No field listens to the next process until the user picks it anew. The log
    /// says `why`.
    fn lets_go(&mut self, why: &str, now: Instant) {
        self.log.is_let_go(why, now);
        if let Some(hearer) = self.hearer.take() {
            // It fails only if the conduit has ended.
            let _ = shutdown(&hearer.conduit, Shutdown::Both);
        }
        self.closes.clear();
        (self.panel, self.again) = (None, false);
        self.ends(Err(Stopped::Cancelled), now);
    }

    /// The same with one that hangs, or does what it is not to, and may still have the microphone open: the
    /// marker says that it is being ended, whatever became of the dictation.
    fn hangs(&mut self, now: Instant) {
        self.log.hangs(now);
        self.lets_go(GONE, now);
        self.why = Some((Why::Hangs, now + SAYS));
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.lets_go("the shell ends", Instant::now());
    }
}

/// Reads what the process that hears sends, until its conduit ends; and lets go of it if it hangs.
fn read(hearer: &Arc<Hearer>, state: &Weak<Mutex<State>>, wakes: impl Fn()) {
    let Hearer { conduit, timer } = &**hearer;
    let is_kept = |state: &State| state.hearer.as_ref().is_some_and(|kept| Arc::ptr_eq(kept, hearer));
    loop {
        // If it fails there may be nothing to read yet, which is seen below.
        let _ = poll(&mut [PollFd::new(conduit, PollFlags::IN), PollFd::new(timer, PollFlags::IN)], None);
        let Some(voice) = state.upgrade().map(Voice) else { return };
        let mut has_news = false;
        for sent in (0..AT_ONCE).map(|_| conduit.try_recv()) {
            let mut state = voice.lock();
            // Another may have taken its place, and is not to be mistaken for it.
            let kept = is_kept(&state);
            match sent {
                Ok(None) => break,
                Ok(Some(sent)) if kept => state.takes(sent, Instant::now()),
                Err(Error::Closed | Error::Io(_)) if kept => state.lets_go(GONE, Instant::now()),
                _ if !kept => {
                    drop(state);
                    return wakes();
                }
                // That message alone is none.
                _ => {}
            }
            has_news = true;
        }
        // The time is over, unless it has answered. What it said by now is taken.
        if read_fd(timer, &mut [0; 8]).is_ok() {
            let mut state = voice.lock();
            if is_kept(&state) {
                state.waits(Instant::now());
            }
        }
        voice.lock().signs(Instant::now());
        // Not kept while it waits: the last of the shell's ends it.
        drop(voice);
        if has_news {
            wakes();
        }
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
    use speech::{VoiceEnd, speaker::ToSpeaker};

    use crate::speaker::tests::Mouth;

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

        pub(crate) fn is_asked_nothing(&self) -> bool {
            matches!(self.end.try_recv(), Ok(None))
        }

        /// Hears `voice` as loud as this `level`, and waits until the shell knows.
        pub(crate) fn hears_level(&self, voice: &Voice, level: u8) {
            self.hears(Heard::Level(level));
            let until = Instant::now() + SOON;
            while voice.lock().going.as_ref().unwrap().levels[WAVE_BARS - 1] != level {
                assert!(Instant::now() < until);
                thread::yield_now();
            }
        }

        pub(crate) fn hears(&self, heard: Heard) {
            self.end.send(&FromVoice { id: self.id, heard }).unwrap();
        }
    }

    /// What the log has said of the microphone.
    pub(crate) fn logged(voice: &Voice) -> Vec<String> {
        voice.lock().log.said.clone()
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

        /// Begins a dictation in English, which the process that hears is asked for, once the last is gone, and
        /// it is silent.
        fn listens(&mut self) {
            (self.dictation, self.at) = (None, Instant::now());
            while self.dictation.is_none() {
                assert!(self.at.elapsed() < SOON);
                self.dictation = self.voice.listen(true, self.at);
                self.at = Instant::now();
            }
            assert!(matches!(self.ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        }

        fn words(&self) -> Vec<Words> {
            self.dictation.as_ref().unwrap().words()
        }

        /// Waits until the log has said so much of the microphone since this was last called, but for how long it was
        /// open.
        #[track_caller]
        fn logs<const N: usize>(&self, lines: [&str; N]) {
            let until = Instant::now() + SOON;
            while self.voice.lock().log.said.len() < N {
                assert!(Instant::now() < until, "{:?}, not {lines:?}", self.voice.lock().log.said);
                thread::yield_now();
            }
            let said = mem::take(&mut self.voice.lock().log.said);
            let said = said.iter().map(|line| match line.split_once(" after ") {
                Some((closed, why)) => format!("{closed}{}", why.split_once(" s").unwrap().1),
                None => line.clone(),
            });
            assert_eq!(said.collect::<Vec<_>>(), lines.map(|line| format!("Microphone: {line}")));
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
        let dictation = voice.listen(true, Instant::now()).unwrap();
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
            Why::Muted,
            Why::NoField,
            Why::Password,
            Why::NoMicrophone,
            Why::Behind,
            Why::BrokeOff,
            Why::Hangs,
            Why::FieldChanged,
            Why::Full,
        ];
        let whys = whys.into_iter().chain(languages.map(Why::NoModel));
        let listens = languages
            .into_iter()
            .flat_map(|language| [false, true].map(|hint| Marker::Listens { language, level: 80, hint }));
        let writes = [false, true].map(|then| Marker::Writes { then });
        [Marker::Opens].into_iter().chain(writes).chain(listens).chain(whys.map(Marker::Says))
    }

    /// As it shows at a level of 90.
    const LISTENS: Marker = Marker::Listens { language: Language::ENGLISH, level: 80, hint: true };

    /// Such a process, and one that speaks and says a text.
    fn speaks() -> (Played, Mouth, Speech) {
        let (played, (mut mouth, socket)) = (Played::new(), Mouth::new());
        played.voice.speak_by(socket);
        played.voice.faces(0, played.at);
        let speech = says(&played.voice, played.at).unwrap();
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        assert_eq!(speech.said(), None);
        mouth.tells(mouth.id, Said::Begun);
        assert_eq!(speech.said(), Some(Said::Begun));
        (played, mouth, speech)
    }

    fn says(voice: &Voice, now: Instant) -> Result<Speech, Unsaid> {
        voice.say(0, &good_morning(), now)
    }

    fn good_morning() -> Utterance {
        let text = String::from("Good morning").try_into().unwrap();
        Utterance { app: "notes".into(), voice: speaker::Voice::Deep, text }
    }

    /// The microphone opens only once the last text is silent, whatever came of those before; and until then
    /// no app gets another in between.
    #[test]
    fn the_microphone_opens_only_in_silence() {
        let (mut played, mut mouth, first) = speaks();
        let speech = says(&played.voice, played.at).unwrap();
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        assert_eq!(first.said(), Some(Said::Cut));
        drop(first);
        assert!(played.voice.listen(true, played.at).is_none());
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
        mouth.tells(mouth.id - 1, Said::Cut);
        for _ in 0..3 {
            assert!(played.voice.listen(true, played.at).is_none());
            assert_eq!(says(&played.voice, played.at).err(), Some(Unsaid::Microphone));
            assert_eq!(played.marker(), Some(Marker::Opens));
        }
        assert!(played.ear.is_asked_nothing() && mouth.is_asked_nothing());
        assert_eq!(speech.said(), None);
        mouth.tells(mouth.id, Said::Cut);
        assert_eq!(speech.said(), Some(Said::Cut));
        assert_eq!(says(&played.voice, played.at).err(), Some(Unsaid::Microphone), "the user waits");
        assert!(played.voice.listen(true, played.at).is_none(), "it may sound on for a moment");
        played.listens();
    }

    /// No text is said from the ask for the microphone on until the process that hears says that it is
    /// closed, though the user wants none of that dictation any more.
    #[test]
    fn nothing_is_said_while_the_microphone_may_be_open() {
        let (mut played, mouth, speech) = speaks();
        mouth.tells(mouth.id, Said::Spoken);
        assert_eq!(speech.said(), Some(Said::Spoken));
        played.listens();
        let later = played.at + SOON;
        assert_eq!(says(&played.voice, later).err(), Some(Unsaid::Microphone));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        played.dictation = None;
        assert_eq!(says(&played.voice, later).err(), Some(Unsaid::Microphone));
        played.ear.hears(Heard::Ended(Err(Stopped::Cancelled)));
        played.shows(None);
        assert!(says(&played.voice, later).is_ok());
    }

    /// A text is said only on the panel before the user, and cut as they turn to another, or see none.
    #[test]
    fn a_text_is_said_only_before_the_user() {
        let (played, mut mouth, _speech) = speaks();
        let elsewhere = |away: &dyn Fn(), back: &dyn Fn(), mouth: &mut Mouth| {
            away();
            assert_eq!(mouth.asked(), ToSpeaker::Stop);
            assert_eq!(says(&played.voice, played.at).err(), Some(Unsaid::NotAhead));
            back();
            let speech = says(&played.voice, played.at).unwrap();
            assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
            speech
        };
        let faces = |panel| played.voice.faces(panel, played.at);
        let _speech = elsewhere(&|| faces(1), &|| faces(0), &mut mouth);
        faces(0);
        assert!(mouth.is_asked_nothing());
        elsewhere(&|| _ = played.voice.seen(false), &|| _ = played.voice.seen(true), &mut mouth);
    }

    /// A sign takes the place of a text, and needs no panel. No app and no press cuts it, only the microphone.
    #[test]
    fn only_the_microphone_cuts_a_sign() {
        let (played, mut mouth, speech) = speaks();
        let plays = |sign, mouth: &mut Mouth| {
            played.voice.sign(sign, played.at);
            assert!(matches!(mouth.asked(), ToSpeaker::Sign { sign: asked, .. } if asked == sign));
            assert!(played.voice.signs(played.at));
        };
        plays(Sign::Off, &mut mouth);
        assert_eq!(speech.said(), Some(Said::Cut));
        drop(speech);
        mouth.tells(mouth.id, Said::Begun);
        assert_eq!(says(&played.voice, played.at).err(), Some(Unsaid::NoSpeaker));
        played.voice.hush(played.at);
        played.voice.faces(1, played.at);
        played.voice.seen(false);
        assert!(mouth.is_asked_nothing() && played.voice.signs(played.at));
        mouth.tells(mouth.id, Said::Spoken);
        assert!(!played.voice.signs(played.at));
        plays(Sign::On, &mut mouth);
        played.voice.seen(true);
        assert!(played.voice.listen(true, played.at).is_none());
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
    }

    /// The microphone closes for the last sign, which waits for that, but not for long; and none waits for a process
    /// that isn't there.
    #[test]
    fn a_sign_waits_for_the_microphone_to_be_closed() {
        for closes in [true, false] {
            let (mut played, mut mouth, _) = speaks();
            assert_eq!(mouth.asked(), ToSpeaker::Stop);
            mouth.tells(mouth.id, Said::Cut);
            played.listens();
            played.ear.hears(Heard::Level(90));
            played.shows(Some(LISTENS));
            let now = Instant::now();
            played.voice.sign(Sign::Off, now);
            assert!(matches!(played.ear.asked(), Ok(ToVoice::Finish { .. })));
            assert!(mouth.is_asked_nothing() && played.voice.signs(now));
            if closes {
                played.ear.hears(Heard::Closed);
                assert!(matches!(mouth.asked(), ToSpeaker::Sign { sign: Sign::Off, .. }));
            } else {
                assert!(!played.voice.signs(now + SIGNS));
                assert!(mouth.is_asked_nothing());
            }
        }
        let alone = Voice::default();
        alone.sign(Sign::Off, Instant::now());
        assert!(!alone.signs(Instant::now()));
    }

    /// However many texts the apps want while the process takes none, it is not let go of, and says one once it
    /// has answered.
    #[test]
    fn a_flood_of_texts_costs_no_speech() {
        let (played, mut mouth, first) = speaks();
        let mut last = Ok(first);
        for _ in 0..500 {
            last = says(&played.voice, played.at);
        }
        assert_eq!(last.err(), Some(Unsaid::NoSpeaker));
        mouth.tells(1, Said::Cut);
        assert!(says(&played.voice, played.at).is_ok());
        while mouth.id < 9 {
            mouth.asked();
        }
    }

    /// Nor does a flood of texts to keep that nobody waits for: each counts until it is answered.
    #[test]
    fn a_flood_of_texts_to_keep_costs_no_speech() {
        let (played, mut mouth, _speech) = speaks();
        let kept = (0..500).filter(|_| played.voice.keep(&good_morning()).is_some()).count();
        assert!(says(&played.voice, played.at).is_ok());
        for _ in 0..kept {
            let ToSpeaker::Keep { id, .. } = mouth.asked() else { panic!("not to keep") };
            mouth.keeps(id, speaker::Kept::No);
        }
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        assert!(played.voice.keep(&good_morning()).is_some());
    }

    /// A text is cut once it is dropped, or the user presses anything: once.
    #[test]
    fn a_text_is_cut() {
        let (played, mut mouth, speech) = speaks();
        played.voice.hush(played.at);
        played.voice.hush(played.at);
        drop(speech);
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
        assert!(mouth.is_asked_nothing());
        let speech = says(&played.voice, played.at).unwrap();
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        drop(speech);
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
    }

    /// What speaks costs no dictation: neither if it ends in the middle of a text, nor if it hangs.
    #[test]
    fn the_microphone_does_not_wait_for_ever() {
        let (mut played, mouth, speech) = speaks();
        drop(mouth);
        played.listens();
        assert_eq!(speech.said(), Some(Said::Cut));
        let (played, _mouth, speech) = speaks();
        let late = played.at + Duration::from_secs(2);
        assert!(played.voice.listen(true, played.at).is_none());
        assert!(played.voice.listen(true, late).is_some());
        assert_eq!(speech.said(), Some(Said::Cut));
        // It is let go of.
        assert_eq!(says(&played.voice, late + SOON).err(), Some(Unsaid::Microphone));
    }

    /// One that ended, or was let go of as it hung, speaks again once it is started afresh.
    #[test]
    fn what_speaks_is_taken_up_again() {
        for hangs in [true, false] {
            let (played, mouth, speech) = speaks();
            let mouth = hangs.then_some(mouth);
            if hangs {
                assert!(played.voice.listen(true, played.at).is_none());
                assert!(played.voice.listen(true, played.at + Duration::from_secs(2)).is_some());
                assert!(mouth.unwrap().is_let_go_of());
            }
            assert_eq!(speech.said(), Some(Said::Cut));
            let (mut mouth, socket) = Mouth::new();
            played.voice.speak_by(socket);
            assert!(played.voice.keep(&good_morning()).is_some());
            assert!(matches!(mouth.asked(), ToSpeaker::Keep { .. }));
        }
    }

    /// The marker shows from the ask on, before the process that hears has said a word, through the
    /// sentences, until it is muted and the last text is there; and says when the microphone has closed.
    #[test]
    fn a_dictation_shows_from_the_ask_to_the_last_text() {
        let mut played = Played::new();
        assert_eq!(played.marker(), None);
        played.listens();
        assert_eq!(played.marker(), Some(Marker::Opens));
        played.ear.hears(Heard::Words(line("Water")));
        played.ear.hears(Heard::Words(line("Water the")));
        played.ear.hears(Heard::Sentence(Some(line("Water the peas."))));
        played.ear.hears(Heard::Words(line("And")));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        let sentence = |text| Words::Sentence(Some(line(text)));
        let so_far = |text| Words::SoFar(line(text));
        assert_eq!(played.words(), [so_far("Water the"), sentence("Water the peas."), so_far("And")]);
        played.voice.mute(true);
        played.dictation.as_ref().unwrap().finish();
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Finish { id: played.ear.id });
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes { then: false }));
        played.voice.mute(false);
        assert_eq!(played.marker(), Some(Marker::Writes { then: true }));
        played.voice.mute(true);
        played.ear.hears(Heard::Sentence(Some(line("And the beans."))));
        played.ear.hears(Heard::Ended(Ok(())));
        played.shows(None);
        assert_eq!(played.words(), [sentence("And the beans."), Words::Over { broke: false }]);
    }

    /// The language is changed as they speak: what is heard after that is in the other.
    #[test]
    fn the_language_changes_as_it_listens() {
        let mut played = Played::new();
        played.listens();
        played.dictation.as_mut().unwrap().next(Language::SPANISH);
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Next { id: played.ear.id, language: Language::SPANISH });
        played.ear.hears(Heard::Sentence(None));
        played.ear.hears(Heard::Next);
        played.ear.hears(Heard::Level(90));
        played.shows(Some(Marker::Listens { language: Language::SPANISH, level: 80, hint: true }));
        assert_eq!(played.words(), [Words::Sentence(None), Words::Next]);
    }

    /// The wave goes by how loud the user was, the latest last. A quiet room leaves it still, and the marker
    /// too; and so does what comes once the user muted it, when it is flat.
    #[test]
    fn the_wave_goes_by_the_voice() {
        let mut played = Played::new();
        played.listens();
        let wave = |played: &Played| played.dictation.as_ref().unwrap().wave();
        let hears = |played: &Played, level| {
            played.ear.hears_level(&played.voice, level);
            wave(played)
        };
        let rests = wave(&played);
        for level in [60, 41, 62, 0, 61] {
            assert_eq!(hears(&played, level), rests);
            assert_eq!(played.marker(), Some(Marker::Listens { language: Language::ENGLISH, level: 0, hint: true }));
        }
        let [_, loud, louder, quiet] = [100, 130, 180, 40].map(|level| hears(&played, level).highs);
        assert!(
            loud[WAVE_BARS - 1] < louder[WAVE_BARS - 1] && loud[WAVE_BARS - 1] == louder[WAVE_BARS - 2],
            "{loud:?} {louder:?}"
        );
        assert_eq!((quiet[WAVE_BARS - 1], quiet[WAVE_BARS - 2]), (rests.highs[WAVE_BARS - 1], louder[WAVE_BARS - 1]));
        played.voice.mute(true);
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
        played.ear.hears(Heard::Ended(Ok(())));
        let last = played.ear.id;
        played.ear = Ear::new(&played.voice, || ());
        played.listens();
        assert_eq!(played.ear.id, last);
        thread::sleep(2 * READS);
        assert_eq!((played.words(), played.marker()), (vec![], Some(Marker::Opens)));
    }

    /// How to mute it is said at first.
    #[test]
    fn how_to_mute_it_is_said_at_first() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        let hint = |seconds| match played.voice.marker(played.at + Duration::from_secs(seconds)) {
            Some(Marker::Listens { hint, .. }) => hint,
            other => panic!("{other:?}"),
        };
        assert_eq!([1, 5].map(hint), [true, false]);
    }

    /// Nothing more comes of a dictation that was cancelled, but it shows until the process that hears
    /// says that the microphone is closed: by itself or, as it may be closed already, by the ending.
    #[test]
    fn a_cancelled_dictation_shows_until_the_microphone_is_closed() {
        for last in [Heard::Closed, Heard::Ended(Ok(())), Heard::Ended(Err(Stopped::Cancelled))] {
            let mut played = Played::new();
            played.listens();
            played.ear.hears(Heard::Words(line("Water")));
            played.ear.hears(Heard::Level(90));
            played.shows(Some(LISTENS));
            played.dictation = None;
            assert_eq!(played.ear.asked().unwrap(), ToVoice::Cancel { id: played.ear.id });
            played.ear.hears(Heard::Words(line("Water the")));
            played.ear.hears(Heard::Level(120));
            played.shows(Some(Marker::Listens { language: Language::ENGLISH, level: 112, hint: true }));
            played.ear.hears(last);
            played.shows(None);
        }
    }

    /// Neither what does not decode nor what is of another dictation takes the marker away.
    #[test]
    fn only_the_dictation_itself_ends_it() {
        let mut played = Played::new();
        played.listens();
        assert!(played.voice.listen(true, played.at).is_none(), "not before all of the last is there");
        let before = played.ear.id;
        played.dictation = None;
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Cancel { .. })));
        played.listens();
        send(&played.ear.end, &[0xff; 9], SendFlags::empty()).unwrap();
        for id in [before, played.ear.id + 1] {
            for heard in [Heard::Words(line("Beans")), Heard::Closed, Heard::Ended(Err(Stopped::Cancelled))] {
                played.ear.end.send(&FromVoice { id, heard }).unwrap();
            }
        }
        played.woken.recv_timeout(SOON).unwrap();
        assert_eq!((played.marker(), played.words()), (Some(Marker::Opens), vec![]));
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
    }

    /// One that is over ends nothing of the next, though it is still there.
    #[test]
    fn the_last_dictation_is_not_the_next() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Ended(Ok(())));
        played.shows(Some(Marker::Says(Why::BrokeOff)));
        assert_eq!(played.words(), [Words::Over { broke: true }]);
        let mut last = played.dictation.take().unwrap();
        played.listens();
        played.ear.hears_level(&played.voice, 90);
        assert!(!last.is_unfinished() && !last.finish_again() && last.is_done());
        assert_eq!(last.words(), [Words::Over { broke: true }]);
        last.next(Language::SPANISH);
        last.finish();
        drop(last);
        assert!(played.ear.is_asked_nothing());
        assert_eq!(played.marker(), Some(LISTENS));
    }

    /// The marker says that it is to listen again from the press on, until all of the last text is taken, too;
    /// and nothing of it as the next ends.
    #[test]
    fn the_marker_says_that_it_goes_on() {
        let mut played = Played::new();
        for then in [true, false] {
            played.listens();
            if then {
                played.voice.mute(true);
            }
            played.dictation.as_ref().unwrap().finish();
            assert!(matches!(played.ear.asked(), Ok(ToVoice::Finish { .. })));
            played.ear.hears(Heard::Closed);
            played.shows(Some(Marker::Writes { then: false }));
            if then {
                played.voice.mute(false);
            }
            played.ear.hears(Heard::Ended(Ok(())));
            while played.voice.lock().going.is_some() {
                thread::yield_now();
            }
            assert_eq!(played.marker(), then.then_some(Marker::Writes { then }));
            // The next would take what is still to be put in.
            assert!(played.voice.listen(false, played.at).is_none());
            assert_eq!(played.words(), [Words::Over { broke: false }]);
            assert_eq!(played.marker(), None);
        }
    }

    /// If a dictation ends by anything but the user, the marker says why for a while.
    #[test]
    fn a_dictation_that_breaks_off_says_why() {
        for (end, why) in [
            (Some(Err(Stopped::NoMicrophone)), Why::NoMicrophone),
            (Some(Err(Stopped::NoModel)), Why::NoModel(Language::ENGLISH)),
            (Some(Err(Stopped::NotSetUp)), Why::NoVoice),
            (Some(Err(Stopped::Behind)), Why::Behind),
            (Some(Ok(())), Why::BrokeOff),
            (None, Why::BrokeOff),
        ] {
            let mut played = Played::new();
            played.listens();
            played.ear.hears(Heard::Words(line("Water the")));
            match end {
                Some(end) => played.ear.hears(Heard::Ended(end)),
                None => played.ear.end = ShellEnd::pair().unwrap().1,
            }
            played.shows(Some(Marker::Says(why)));
            assert_eq!(played.words(), [Words::SoFar(line("Water the")), Words::Over { broke: true }], "{why:?}");
            let until = played.voice.due(Instant::now()).unwrap();
            assert!(until <= Instant::now() + SAYS);
            assert_eq!((played.voice.marker(until), played.voice.due(until)), (None, None));
        }
    }

    /// With nothing that hears, or none any more, a dictation does not begin.
    #[test]
    fn a_system_that_cannot_hear_does_not_listen() {
        let mut gone = Played::new();
        gone.ear.end = ShellEnd::pair().unwrap().1;
        gone.woken.recv_timeout(SOON).unwrap();
        for voice in [Voice::default(), gone.voice] {
            assert!(!voice.may_listen() && voice.listen(true, Instant::now()).is_none());
        }
    }

    /// A process that takes no more asks could leave the microphone open: it is let go of. One that sends
    /// more than anyone says is too, and is asked for nothing more.
    #[test]
    fn a_process_that_does_not_keep_up_is_let_go() {
        let mut played = Played::new();
        played.listens();
        while played.voice.can_hear() {
            played.dictation.as_mut().unwrap().next(Language::ENGLISH);
        }
        assert_eq!(played.marker(), Some(Marker::Says(Why::Hangs)));
        let mut played = Played::new();
        played.listens();
        for _ in 0..=WAITS {
            played.voice.lock().takes(FromVoice { id: played.ear.id, heard: Heard::Next }, Instant::now());
        }
        assert!(!played.voice.can_hear());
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
        while played.marker() != Some(Marker::Listens { language: Language::ENGLISH, level: 96, hint: true }) {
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

    /// The log says each time the microphone opens and closes, and why: what the user did, or the process that hears
    /// says. Nothing of what is heard is in it.
    #[test]
    fn the_log_says_when_the_microphone_is_open_and_why() {
        let mut played = Played::new();
        let picked = "opens for panel 2, in EN: a field is picked";
        let begins = |played: &mut Played| {
            played.voice.pick(1);
            played.listens();
            played.ear.hears_level(&played.voice, 90);
            played.ear.hears(Heard::Words(line("Water")));
            played.logs([picked]);
        };
        let ends = |played: &mut Played| {
            played.ear.asked().unwrap();
            played.ear.hears(Heard::Closed);
            played.ear.hears(Heard::Sentence(Some(line("Water the peas."))));
            played.ear.hears(Heard::Ended(Ok(())));
            while played.voice.lock().going.is_some() {
                thread::yield_now();
            }
        };
        begins(&mut played);
        played.voice.mute(true);
        played.dictation.as_ref().unwrap().finish();
        ends(&mut played);
        played.logs(["closed: it is muted"]);
        played.voice.mute(false);
        played.listens();
        played.dictation.as_ref().unwrap().finish();
        ends(&mut played);
        played.logs(["opens for panel 2, in EN: it is unmuted", "closed: a press waits for the last text"]);
        played.listens();
        played.voice.seen(false);
        ends(&mut played);
        played.logs(["opens for panel 2, in EN: the field goes on", "closed: nothing shows that it is open"]);
        played.voice.seen(true);
        played.listens();
        played.voice.unpick();
        ends(&mut played);
        played.logs(["opens for panel 2, in EN: the picture is back", "closed: the field is forgotten"]);
        begins(&mut played);
        played.voice.pick(0);
        ends(&mut played);
        played.logs(["closed: a field on another panel is picked"]);
        begins(&mut played);
        played.dictation = None;
        ends(&mut played);
        played.logs(["closed: the field is left, or has gone"]);
        begins(&mut played);
        played.ear.hears(Heard::Closed);
        played.ear.hears(Heard::Ended(Err(Stopped::Behind)));
        played.logs(["closed: Listening stopped, it was too much at once"]);
        begins(&mut played);
        let ear = Ear::new(&played.voice, || ());
        played.logs(["closed: another process hears"]);
        played.ear = ear;
        begins(&mut played);
        drop(mem::replace(&mut played.ear, Ear::new(&Voice::default(), || ())));
        played.logs(["closed: what hears has gone"]);
    }

    /// Once the marker is out of sight the microphone closes, and only the text of what was said by then still
    /// comes. It opens for no one who doesn't see it, and one that opens it again is let go of.
    #[test]
    fn the_microphone_is_open_in_sight_only() {
        let mut played = Played::new();
        played.listens();
        played.ear.hears(Heard::Level(90));
        played.shows(Some(LISTENS));
        played.voice.seen(false);
        assert_eq!(played.ear.asked().unwrap(), ToVoice::Finish { id: played.ear.id });
        assert_eq!(played.marker(), Some(LISTENS), "until it is closed");
        played.ear.hears(Heard::Closed);
        played.shows(Some(Marker::Writes { then: false }));
        played.ear.hears(Heard::Sentence(Some(line("Water the peas."))));
        played.ear.hears(Heard::Ended(Ok(())));
        played.shows(None);
        let sentence = Words::Sentence(Some(line("Water the peas.")));
        assert_eq!(played.words(), [sentence, Words::Over { broke: false }]);
        assert!(!played.voice.may_listen() && played.voice.listen(true, Instant::now()).is_none());
        played.voice.says(Why::NoField, Instant::now());
        played.voice.seen(true);
        assert_eq!(played.marker(), None);
        played.listens();
        played.voice.seen(false);
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Finish { .. })));
        played.ear.hears(Heard::Closed);
        played.ear.hears(Heard::Level(90));
        assert!(matches!(played.ear.asked(), Err(Error::Closed)));
        assert_eq!(played.voice.marker(Instant::now()), Some(Marker::Says(Why::Hangs)));
    }

    /// One that hangs is let go of 2 s after it was asked to close the microphone, by a mute or as the user
    /// leaves the field: though it goes on to say how loud it is, or never said a word. The marker shows until
    /// then that it may be open, and no app speaks; and then that the process is being stopped. One that answered
    /// in time may take as long as it likes for its text.
    #[test]
    fn a_process_that_does_not_close_the_microphone_is_let_go() {
        for (opened, mutes) in [(true, true), (true, false), (false, true)] {
            let mut played = Played::new();
            played.listens();
            let mut marker = Marker::Opens;
            if opened {
                played.ear.hears(Heard::Level(90));
                played.shows(Some(LISTENS));
                marker = LISTENS;
            }
            let from = Instant::now();
            if mutes {
                played.dictation.as_ref().unwrap().finish();
            } else {
                played.dictation = None;
            }
            while from.elapsed() < CLOSES - 2 * READS {
                assert!(played.marker() == Some(marker) && played.voice.can_hear());
                assert_eq!(says(&played.voice, Instant::now()).err(), Some(Unsaid::Microphone));
                // Asked again, it has no longer.
                played.dictation.iter().for_each(|dictation| assert!(dictation.finish_again()));
                if opened {
                    played.ear.hears(Heard::Level(90));
                }
                thread::sleep(READS);
            }
            played.shows(Some(Marker::Says(Why::Hangs)));
            assert!((CLOSES..CLOSES + SOON).contains(&from.elapsed()));
            assert!(!played.voice.can_hear());
        }
        let mut played = Played::new();
        played.listens();
        played.dictation.as_ref().unwrap().finish();
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Finish { .. })));
        played.ear.hears(Heard::Closed);
        played.woken.recv_timeout(SOON).unwrap();
        thread::sleep(CLOSES + 3 * READS);
        assert!(played.woken.try_recv().is_err(), "the shell is woken by what is new, not by the time");
        assert_eq!(played.marker(), Some(Marker::Writes { then: false }));
        // Its time is its own, not that of the last.
        played.ear.hears(Heard::Ended(Ok(())));
        played.shows(None);
        played.listens();
        played.dictation = None;
        thread::sleep(CLOSES / 2);
        assert!(played.voice.can_hear());
    }

    /// Nor does it get more time as another field is picked at once: what it was asked is still to be answered.
    /// Each has a time of its own.
    #[test]
    fn a_new_dictation_gives_a_process_that_hangs_no_more_time() {
        for answers in [false, true] {
            let mut played = Played::new();
            played.listens();
            let (left, first) = (Instant::now(), played.ear.id);
            played.dictation = None;
            assert!(matches!(played.ear.asked(), Ok(ToVoice::Cancel { .. })));
            played.listens();
            assert_eq!(played.marker(), Some(Marker::Opens));
            let mut asked = left;
            if answers {
                thread::sleep(CLOSES / 2);
                asked = Instant::now();
                played.dictation.as_ref().unwrap().finish();
                let ended = Heard::Ended(Err(Stopped::Cancelled));
                played.ear.end.send(&FromVoice { id: first, heard: ended }).unwrap();
            }
            played.shows(Some(Marker::Says(Why::Hangs)));
            assert!((CLOSES..CLOSES + SOON).contains(&asked.elapsed()) && !played.voice.can_hear());
        }
    }

    /// One that hears on once it said that a dictation has ended is let go of, but not for what it said of one
    /// before as the next goes.
    #[test]
    fn a_process_that_hears_on_after_the_end_is_let_go() {
        let mut played = Played::new();
        played.listens();
        let first = played.ear.id;
        played.dictation = None;
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Cancel { .. })));
        played.listens();
        played.ear.end.send(&FromVoice { id: first, heard: Heard::Level(90) }).unwrap();
        played.ear.end.send(&FromVoice { id: first, heard: Heard::Ended(Err(Stopped::Cancelled)) }).unwrap();
        played.ear.hears_level(&played.voice, 80);
        played.dictation.as_ref().unwrap().finish();
        played.ear.hears(Heard::Ended(Ok(())));
        played.shows(None);
        assert!(played.voice.can_hear());
        played.ear.hears(Heard::Level(90));
        played.shows(Some(Marker::Says(Why::Hangs)));
        assert!(!played.voice.can_hear());
    }

    /// As the user picks a field on another panel, the microphone closes for the one they left, and listens
    /// there once the last text is in, unless another process hears by then; and not as they pick another on the
    /// same panel.
    #[test]
    fn a_field_on_another_panel_closes_it() {
        let mut played = Played::new();
        played.voice.pick(0);
        played.listens();
        played.ear.hears_level(&played.voice, 90);
        played.voice.pick(0);
        assert!(played.ear.is_asked_nothing());
        played.voice.pick(1);
        assert!(matches!(played.ear.asked(), Ok(ToVoice::Finish { .. })));
        played.ear.hears(Heard::Closed);
        let next = Some(Marker::Writes { then: true });
        played.shows(next);
        // Its text is there, but not taken yet, as another process takes the place of this one.
        played.ear.hears(Heard::Sentence(Some(line("Peas."))));
        played.ear.hears(Heard::Ended(Ok(())));
        while played.voice.lock().going.is_some() {
            thread::yield_now();
        }
        assert!(played.marker() == next && played.voice.picked_on(1));
        let _ear = Ear::new(&played.voice, || ());
        assert!(played.marker().is_none() && !played.voice.picked_on(1));
        // Nor is one picked for a process that has gone meanwhile.
        let gone = Voice::default();
        gone.pick(1);
        assert!(!gone.picked_on(1));
    }

    /// Another process that hears, as when the system started it again, takes the place of the last,
    /// whose dictation breaks off, and whose end is not the end of the next.
    #[test]
    fn another_takes_the_place_of_the_last() {
        let mut played = Played::new();
        played.listens();
        let ear = Ear::new(&played.voice, || ());
        played.shows(Some(Marker::Says(Why::BrokeOff)));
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
