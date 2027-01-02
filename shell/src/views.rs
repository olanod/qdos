//! The apps' views, in S4 over their conduits to the shell, each on a panel of the ring. A panel with no view
//! shows nothing, but for the first, if there is no view at all.
//!
//! [`Views`] is what the frames and the inputs go by. Each view has a thread of its own (`Viewer`), apart from the
//! frames, so that an app that sends much costs its own thread alone. It waits on the app's conduit, takes in what
//! the app sends, lays the document out and draws it, adds the chrome, places it all on the view's panel, and hands
//! the levels over; each frame shows the newest each view handed over. The keys, the selects and the gaze for a view
//! go to its thread too, and `panels` says what each does there.
//!
//! What an app says is never logged. A panic ends the shell, as the release profile aborts; what parses and lays out
//! what apps send, `s4-conduit` and `panels`, may not panic.
//!
//! The rules are told where they are kept:
//!
//! - which panel an app gets: [`Views::connect`]; what stands above it: `chrome`;
//! - when a document is laid out, and when its volumes are drawn: `Viewer::serve`, `Viewer::receive`;
//! - which view a key is for, and when keys are for none: `Views::press`; what is told to the app: `Viewer::report`;
//! - what the gaze does: `Viewer::look`; and the glasses' select: [`Views::select`];
//! - when a field listens: `Viewer::keep_listening`; and what waits for the last words: `Viewer::holds`;
//! - how a window closes: [`Views::close`], [`Views::settled`];
//! - how a view ends: `Viewer::run`.

use std::{
    collections::{BTreeSet, VecDeque},
    io, mem,
    os::fd::OwnedFd,
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    task::Poll,
    thread,
    time::{Duration, Instant},
};

use models::Pose;
use panels::{Holds, Kept, Key, Layout, Part, Quad, Rect, Role, Said, Swipe, System, Target, View, Way, Written};
use qdos::{Event, Power, Reply, Request};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    pipe::{PipeFlags, pipe_with},
    time::ClockId,
};
use s4_conduit::{
    AHEAD_BYTES, AHEAD_FILES, Bytes, CLOSE, Client, Drawing, Error, Offers, Received, VIEW_FILES, VIEW_PIXELS, panel,
    s4_protocol::{PictureRef, UiEvent, Viewport},
    world::{Move, Pull},
};
use spatial::{Cuboid, Volumes};
use speech::{
    Language,
    speaker::{self, Sign, Utterance},
};

pub use crate::clips::Clip;
use crate::{
    clips::Clips,
    clock,
    gpu::{Fills, Looked, Picture, Things},
    keymap::Keymap,
    menu::{INSIDE, Menu, TWICE, Told},
    on_screen::OnScreen,
    pad::{self, Does, Pad},
    pills::Pills,
    rare::Rare,
    scene::{
        self, Aim, CHROME_QUADS, Level, MENU, PANELS, Place, Shown, Sizes, Spot, Stand, VIEWPORT, Went, go, pixels,
        placed,
    },
    things::Stands,
    voice::{Dictation, Keep, Marker, READS, Speech, Unsaid, Voice, Why, Words},
    words,
};

/// The least time between the end of a view's layout and the start of its next.
const RELAYOUT: Duration = Duration::from_millis(33);
/// The least time between two drawings of a view's volumes for their poses: at
/// least a vblank, as no frame shows more. The shell's `Client` does not pace the
/// app's poses, so this bounds the drawings a flooding app makes its view's
/// thread do.
const REDRAW: Duration = Duration::from_millis(17);
/// How long a view that is to have another size stays as it is, or is not shown yet, for its app to
/// answer with one of that size. Each view that stands elsewhere may start so, as its app is told the
/// usual size first. No app is told another before: one that goes by its size in where it wants to stand
/// answers each with the other place, for ever.
const ANSWERS: Duration = Duration::from_millis(250);
/// How long an app may take to answer what the user did in it, and to show the place for the shell's own menu once they
/// pressed what opens its main menu, until the shell has its own sign back.
const HANGS: Duration = Duration::from_secs(2);
/// The most changes a view's thread takes from its conduit at a time, before it
/// looks at its input and its timers again: so that an app that floods it with
/// poses holds neither off.
const RECEIVES: usize = 16;
/// How long the gaze rests on a target before the focus moves there, and how
/// many pixels of a panel it moves before its view is told.
const DWELL: Duration = Duration::from_millis(150);
const GAZE_MOVES: f32 = 4.0;
/// How far to the side of the last press on a pill one is at the same place, in these too; and how far from the
/// first press on a word the second is, whichever way: about a degree.
const STAYS_ON: f32 = 60.0;
/// How high what shows in place of an app's bar is at least, in pixels.
const BAR: f32 = 90.0;
/// How long after the keys on the screen closed, by a press or as their field went, a press does
/// nothing: what was under them is under the gaze then. So it is where a press past the edge of a long search
/// brought its end: the × is there then.
const DEAF: Duration = Duration::from_millis(400);
/// How long a press waits for what the user said before it, or in the menu for a layout, and how many inputs wait
/// behind it.
const HOLDS: Duration = Duration::from_secs(3);
const HOLDS_MOST: usize = 32;
/// How many pulls at its world wait for an app that is slow: of more, the last counts.
const PULLS: usize = 8;
/// How far a field goes beyond its line, up and down, in pixels.
const FIELD: f32 = 16.0;
/// How long what is pressed is down, on its way there and there, before it comes up: the glasses
/// report no release, and a tap on a key is as short.
pub(crate) const HELD: Duration = Duration::from_millis(130);
/// How long a close stands before the next one counts, and for how long the user still wants the
/// window closed.
const STANDS: Duration = Duration::from_secs(1);
const WISH: Duration = Duration::from_mins(1);
/// What a view says once its app was asked to close so many times: after the last it is ended.
const CLOSING: [&str; 2] = ["closing", "close again to end it"];
/// The size of the chrome, the em in pixels, a view's body text's, as its colour is what
/// makes the name quiet; and how far above the panel its top is, clear of the panel's own
/// surface.
const CHROME: f32 = 24.0;
const ABOVE: f32 = 68.0;
/// What a view says while the keys are for none.
const LOST: &str = "keys go nowhere: press Escape";
/// So long a text waits to be said for what may still come: that the view shows and is before the user, as when
/// an app greets them as it starts, and that something is there to speak. Then it is refused.
const SAYS_BY: Duration = Duration::from_secs(10);
/// How long a restart, or switching off, waits for its sound to be over, if what plays it hangs. The sound takes 0.8 s.
const ENDS: Duration = Duration::from_millis(1300);
/// The app that hears what the user says. A name is enough: the distro names the apps, and a
/// window lets none of its own have this one.
pub const VOICE: &str = "voice";
/// The app that speaks to them, by its name too.
pub const SPEAKER: &str = "speaker";
/// The size of a notice, the em in pixels, and how far above its panel's middle its bottom
/// is, clear of the reticle of a head that faces it.
pub(crate) const NOTICE: f32 = 28.0;
const CLEAR: f32 = 40.0;
/// How far in front of its panel what the shell's own menu is over may be, in pixels between the eyes, for the menu to
/// be as near as what opens over the rest of an app's view.
const MENU_ON: f32 = 2.7;
/// How far the plates that chrome and notices are on go beyond their text: left and right, and
/// above and below; and how round their corners are.
const PLATE: [f32; 2] = [16.0, 2.0];
/// How far the chrome of a panel at the top goes over that one's upper edge, or of one at the bottom under its lower
/// one, with its plate, in its pixels.
pub const OVER_EDGE: f32 = panels::LINE_HEIGHT * CHROME / 2.0 + PLATE[1];
const PLATE_RADIUS: f32 = 12.0;

/// What a view's thread hands over: the newest levels it made and boxes it drew, or a
/// notice before it made any, and whether the view ended.
struct Handover {
    shown: Shown,
    ended: bool,
}

/// What a press is for, if it is for anything: a key of those on the screen, or a target of the view.
#[derive(Debug, PartialEq)]
enum Aimed {
    Pad(Option<Does>),
    View(Option<Target>),
}

/// What a view's thread shares: its handover, how many keys and selects wait for it, whether
/// after the last it took the user is typing in the view, or the next keys are for none; whether
/// its app has yet to settle something with the user, and what stands in its world, if it has one,
/// both as it last said, and where that rests; what it is to be told of how the user pulls at that, if it asks
/// for it; the field that they type in, and what a keyboard of the system's made of those they typed in since;
/// whether a select put anything down that the shell was not told of yet, or a finger was on a text that it is to
/// offer `clips` for; which of those the user pressed, in order; and the CPU time the thread took, in nanoseconds.
struct Shared {
    handover: Mutex<Handover>,
    waiting: AtomicU64,
    typing: AtomicBool,
    lost: AtomicBool,
    unsettled: AtomicBool,
    world: Mutex<Option<Things>>,
    rests: Mutex<Option<Pose>>,
    pulls: Mutex<Option<Pulls>>,
    /// Whether the shell's own sign is to be there, whatever the app shows: it took longer than `HANGS`. And how far
    /// left the place is there that the user pressed for the shell's own menu, and whether there is a room for that
    /// beside it, until it opens.
    needs_sign: AtomicBool,
    asks_menu: Mutex<Option<(f32, bool)>>,
    field: Mutex<Option<Field>>,
    edits: Mutex<VecDeque<Edit>>,
    went_down: AtomicBool,
    touched: AtomicBool,
    pressed: Mutex<VecDeque<Clip>>,
    cpu: AtomicU64,
}

impl Shared {
    fn asks_menu(&self) -> MutexGuard<'_, Option<(f32, bool)>> {
        self.asks_menu.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn world(&self) -> MutexGuard<'_, Option<Things>> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where its world rests now, if it is the one that shows.
    fn rests(&self) -> MutexGuard<'_, Option<Pose>> {
        self.rests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pulls(&self) -> MutexGuard<'_, Option<Pulls>> {
        self.pulls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn field(&self) -> MutexGuard<'_, Option<Field>> {
        self.field.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pressed(&self) -> MutexGuard<'_, VecDeque<Clip>> {
        self.pressed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn edits(&self) -> MutexGuard<'_, VecDeque<Edit>> {
        self.edits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the next keys are for the view alone or for none, or may be by what waits for its
    /// thread.
    fn may_hold(&self) -> bool {
        self.waiting.load(Ordering::Acquire) > 0
            || self.typing.load(Ordering::Relaxed)
            || self.lost.load(Ordering::Relaxed)
    }
}

/// The field that the user types in, for a keyboard of the system's, which edits a text of its own: which it is, on
/// which panel, what it holds, and what is in it, a password too; and whether there is anything for `Key::Undo`.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub panel: usize,
    pub target: Target,
    pub holds: Holds,
    pub written: Written,
    pub undoes: bool,
}

/// The text that such a keyboard had for the field that this is, and what it made of that; or none if the user closed
/// it.
type Edit = (Target, Option<(String, Written)>);

/// How the user pulls at a world, from when its app asked for that on.
#[derive(Default)]
struct Pulls {
    /// Whether they do so now, and began since.
    goes_on: bool,
    /// What the app has yet to take, in order: it may have been told of the first already.
    waits: VecDeque<Pull>,
    /// How many of these were there before the thread last took its inputs, and with these all that was pressed before.
    /// Only an end has to wait for that: a pull that goes on keeps the turn of the one it is told in place of.
    due: usize,
}

impl Pulls {
    fn goes(&mut self, pull: Pull) {
        if !self.goes_on {
            return;
        }
        self.goes_on = pull.speed.is_none();
        let is_full = self.waits.len() >= PULLS;
        match self.waits.back_mut() {
            Some(last) if last.speed.is_none() || is_full => {
                *last = pull;
                if pull.speed.is_some() {
                    self.due = self.due.min(self.waits.len() - 1);
                }
            }
            _ => self.waits.push_back(pull),
        }
    }
}

/// What was typed on a keyboard, or on the keys on the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Typed {
    /// This key, or a `repeat` of it.
    Key { key: Key, repeat: bool },
    /// What has the user heard in this language, or mutes that; in English it mutes whatever is heard.
    Speak(Language),
    /// What opens the shell's own menu, or closes it.
    Menu,
    /// What is for the sound, whatever the other keys are for.
    Sound(Turn),
}

/// What a key for the sound does with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    /// By a press, or a `repeat` of it, which goes less far.
    Louder {
        repeat: bool,
    },
    Quieter {
        repeat: bool,
    },
    /// Mutes it, or has it heard again.
    Mutes,
}

impl Typed {
    /// What Ctrl+Space is, by whether Shift is down too.
    pub fn speak(shift: bool) -> Self {
        Self::Speak(if shift { Language::SPANISH } else { Language::ENGLISH })
    }
}

/// The apps' views, by panel.
#[derive(Default)]
pub struct Views {
    views: [Option<AppView>; PANELS],
    /// Of the view last given a key or a select, which may have gone since: the next keys are
    /// for it alone while the user is typing in it, and for none once its thread says so.
    last: Option<Arc<Shared>>,
    /// Whether there was no view for a key, or no room for it or for a select: the next keys are
    /// for no view, until Escape or a select.
    lost: bool,
    /// Whether a pointer stands for the gaze.
    pointer: bool,
    /// What each view's thread calls once it handed over anything, for a shell that waits.
    wake: Option<Wake>,
    clipboard: Option<Arc<dyn Clipboard>>,
    /// The sizes of the panels that stand elsewhere.
    sizes: Sizes,
    /// When the user last closed the window, if that counted.
    closed: Option<Instant>,
    /// What hears the user speak.
    voice: Voice,
    /// The shell's own menu, if it has one.
    menu: Option<Own>,
}

/// The shell's own menu, whose view stands beside the panel ahead.
struct Own {
    menu: Arc<Menu>,
    /// What it asks of the system, and what the system has yet to reply to, by the ids of that.
    asks: Receiver<Request>,
    asked: Vec<(u32, Request)>,
    /// A restart, or switching off, that waits for its sound to be over, and until when.
    ends: Option<(Request, Instant)>,
    view: AppView,
    /// The panel ahead; where it stands, as it was told last; how far left the place is that it opened from, if that is
    /// an app's; whose room there it is to be in, if it is, and since when; and whether the microphone may listen, if
    /// there is any.
    ahead: usize,
    spot: Spot,
    over: Option<f32>,
    inside: Option<(Arc<Shared>, Instant)>,
    listens: Option<bool>,
}

impl Own {
    fn is_open(&self) -> bool {
        self.menu.is_open() && !self.view.ended()
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// What an app says, or is about to: until when that waits for its panel to be before the user, and for what
/// speaks, and for which of the two it does.
struct Says {
    what: Utterance,
    until: Instant,
    speech: Result<Speech, Unsaid>,
    /// The app's call that is to be answered, once there is something new to tell.
    call: Option<u64>,
    /// Whether the app knows that the sound has begun.
    begun: bool,
}

/// Has the `log` say what came first of a text of the app on this `panel`. Never the text.
fn log_said(log: &mut Rare, panel: usize, said: Result<speaker::Said, Unsaid>) {
    let of = format!("Speech for panel {}", panel + 1);
    let unsaid = |why| format!("{of}: a text is not said: {why}");
    match said {
        Ok(speaker::Said::Begun | speaker::Said::Spoken) => log.happened(format!("{of}: it begins")),
        Ok(speaker::Said::NotKept) => log.happened(unsaid("its sound isn't made yet")),
        Ok(speaker::Said::Cut) => log.happened(unsaid("it was cut, or what speaks went away")),
        Ok(speaker::Said::Refused) => log.happened(unsaid("what speaks can't say it")),
        // That may stay so for hours, however often the app tries.
        Err(why) => log.says(Some(unsaid(why.text()))),
    }
}

/// The same of one to be kept, if it isn't.
fn log_kept(log: &mut Rare, panel: usize, kept: Result<speaker::Kept, Unsaid>) {
    let unkept = |why| format!("Speech for panel {}: a sound is not made ahead: {why}", panel + 1);
    match kept {
        Ok(speaker::Kept::Yes) => {}
        Ok(speaker::Kept::No) => log.happened(unkept("what speaks can't make it, or went away")),
        Ok(speaker::Kept::TooLong) => log.happened(unkept("it is too long")),
        Err(why) => log.says(Some(unkept(why.text()))),
    }
}

/// What an app has kept, to be said later: until when that waits for what speaks, and the call to answer.
struct Keeps {
    what: Utterance,
    until: Instant,
    keep: Option<Keep>,
    call: u64,
}

/// What an app may do beside showing its view.
#[derive(Clone, Copy, Debug, Default)]
pub struct May {
    /// Have a world behind the panels, if it wants one.
    pub have_world: bool,
    /// Have texts said aloud, while its panel is the one before the user.
    pub speak: bool,
}

/// A desktop's clipboard. A view's thread asks for it, and waits, so that the keys after a paste
/// come after it.
pub trait Clipboard: Send + Sync {
    fn copy(&self, text: String);
    /// The text there, if any comes soon.
    fn paste(&self) -> Option<String>;
}

/// An app's view, kept by its thread.
struct AppView {
    app: String,
    shared: Arc<Shared>,
    inputs: Giver,
    /// Where the gaze is on its panel, as its thread was told last.
    told: Option<Aim>,
    /// Where it is on the view on a screen in its world, likewise.
    told_behind: Option<Looked>,
    /// What the place for the shell's own menu shows, likewise.
    told_system: Option<System>,
    /// The sizes of the panels that stand elsewhere, and whether its app is named there, as its thread was
    /// told last.
    told_sizes: (Sizes, bool),
    /// Whether its thread is still to be told that the user types no more in it.
    left: bool,
    /// Whether it is the one ahead, or was and its thread is still to be told that it isn't.
    ahead: bool,
    /// Whether its thread was told last to say that the keys are for no view, and that they are for the menu.
    says_lost: bool,
    hides_focus: bool,
    /// How often its app was asked to close since the user last did anything in a view, if it was
    /// asked at all; and as its thread was told last, or its panel says if that ended.
    asked: Option<usize>,
    told_asked: usize,
    /// Whether the user closed the window with it ahead since each says that one more ends it.
    warned: bool,
    /// Whether its app runs, as far as the system said.
    runs: bool,
    /// The CPU time its thread took, as `Views::spent` saw it last.
    spent: Duration,
}

/// What the shell gives a view's thread.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    /// A key, whether the view is the one ahead, as if not it is only for typing, and whether
    /// it is a repeat, whose loss does not count.
    Key { key: Key, faced: bool, repeat: bool },
    /// The user is heard from now on, in this language, or muted, if they are in it already; and whether
    /// the view is the one ahead.
    Speak { language: Language, faced: bool },
    /// The glasses' select, made `at` a time: a press of the target looked at on the view's panel,
    /// if any is there. If it begins typing, keys of the layout `keymap` show on the screen, if any. One that `holds`
    /// is a finger's, held on a word ([`Views::hold`]).
    Select { aim: Aim, keymap: Option<Keymap>, at: Instant, holds: bool },
    /// Where the gaze is on the view's panel; none once it left.
    Gaze(Option<Aim>),
    /// A mouse's wheel turned with the pointer there on the view's panel, by so many pixels.
    Scroll([f32; 2], f64),
    /// The user has no line of a splitter in hand here any more: one that isn't set goes back.
    PutBack,
    /// Whether the user sees the marker, and with it the view, which is another now.
    Seen(bool),
    /// What goes across there is to go on that way (`Views::swipe`).
    Swipe { gaze: [f32; 2], way: Way, pressed: bool },
    /// The app is told of one there (`Views::swiped`).
    Swiped { gaze: [f32; 2], swipe: Swipe },
    /// Where the user looks on the view that shows on a screen in its world; none once they left.
    Behind(Option<Looked>),
    /// A press of what they look at there.
    PressBehind,
    /// The first of the `Shared::edits` is to be made.
    Edit,
    /// What can be done by this field is to show, if the user types there (`Views::offer`).
    Offer { target: Target, pastes: bool },
    /// The user types no more in the view, as after a select in another.
    StopTyping,
    /// Whether the view is to say that the keys are for none.
    SayLost(bool),
    /// Whether the keys are for the shell's own menu, for the focus not to show here too.
    HideFocus(bool),
    /// How often the app was asked to close, for the view to say: once more, unless it is none.
    Asked(usize),
    /// The panels that stand elsewhere have these sizes now, and whether the app is named there.
    Sizes(Sizes, bool),
    /// Where the shell's own menu is to stand.
    Stands(Spot),
    /// What the place for the shell's own menu shows in the view, if it has one.
    System(System),
}

impl Input {
    /// Where the user does something by it on the view, if it is that with a finger.
    fn at(self) -> Option<[f32; 2]> {
        match self {
            Input::Select { aim: Aim { gaze, .. }, .. } => Some(gaze),
            Input::Scroll(gaze, _) | Input::Swipe { gaze, .. } | Input::Swiped { gaze, .. } => Some(gaze),
            _ => None,
        }
    }

    /// Whether it is something that the user presses, or its end.
    fn is_press(self) -> bool {
        matches!(self, Input::Key { .. } | Input::Speak { .. } | Input::Select { .. } | Input::StopTyping)
    }
}

/// The most inputs that wait for a view's thread, and the bytes that woke it read at a time.
const INPUTS: usize = 256;

/// The most bytes that a view's pictures have in files not read yet: those of no more than a pixel, which
/// no frame has to draw, could be any number.
const UNREAD: u64 = 16 << 20;

/// The end of a view's inputs that the shell gives them at: a queue, and a pipe, a byte in
/// it for each, for the thread to wait on with its conduit. Dropped, it stops the thread.
struct Giver {
    queue: SyncSender<Input>,
    wake: OwnedFd,
}

/// The end that the thread takes them at.
struct Inputs {
    queue: Receiver<Input>,
    wake: OwnedFd,
}

/// Whether the look is elsewhere now than it `was`, by `GAZE_MOVES` or more.
fn moved(was: Option<[f32; 2]>, now: Option<[f32; 2]>) -> bool {
    match (was, now) {
        (Some(was), Some(now)) => was.iter().zip(now).any(|(was, now)| (was - now).abs() >= GAZE_MOVES),
        (was, now) => was != now,
    }
}

/// The two ends of a view's inputs, neither of which waits.
fn inputs() -> io::Result<(Giver, Inputs)> {
    let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
    let (give, take) = mpsc::sync_channel(INPUTS);
    Ok((Giver { queue: give, wake: write }, Inputs { queue: take, wake: read }))
}

impl Giver {
    /// Gives `input` to the thread: false if too many wait, for it to be given later. One
    /// for a thread that ended is lost.
    fn give(&self, input: Input) -> bool {
        let given = !matches!(self.queue.try_send(input), Err(TrySendError::Full(_)));
        self.wakes();
        given
    }

    /// Wakes the thread. A pipe that is full does as well, and Rust's runtime ignores SIGPIPE.
    fn wakes(&self) {
        let _ = rustix::io::write(&self.wake, &[0]);
    }
}

impl Inputs {
    /// Those that wait, in order. The bytes are read first, so that an input given since
    /// wakes the thread again.
    fn take(&self) -> Result<Vec<Input>, &'static str> {
        match rustix::io::read(&self.wake, &mut [0; INPUTS]) {
            Ok(_) | Err(Errno::AGAIN | Errno::INTR) => Ok(self.queue.try_iter().take(INPUTS).collect()),
            Err(_) => Err("failed"),
        }
    }
}

impl AppView {
    /// Gives its thread `input`, a key or a select: false if too many wait, which drops it.
    fn give(&mut self, input: Input) -> bool {
        // The user is here again.
        self.left = false;
        self.shared.waiting.fetch_add(1, Ordering::Relaxed);
        let given = self.inputs.give(input);
        if !given {
            self.shared.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        given
    }

    fn ended(&self) -> bool {
        lock(&self.shared).ended
    }

    /// Tells its thread where the user looks on its panel, if they do, once that is elsewhere than it was told:
    /// false if there is no room.
    fn look(&mut self, aim: Option<Aim>) -> bool {
        let part = |of: fn(Aim) -> [f32; 2]| moved(self.told.map(of), aim.map(of));
        let moved = part(|aim| aim.gaze) || part(|aim| aim.steady);
        if moved && self.inputs.give(Input::Gaze(aim)) {
            self.told = aim;
        }
        !moved || self.told == aim
    }

    /// Whether its app `runs` and has something to settle with the user.
    fn unsettled(&self, runs: impl Fn(&str) -> bool) -> bool {
        self.shared.unsettled.load(Ordering::Relaxed) && runs(&self.app)
    }

    /// Has the app asked to close if it is to be, and its panel say so: false if there is no
    /// room to tell its thread.
    ///
    /// A view that ended stays as it was last drawn, but if the user closes a window over what its app has yet to
    /// settle, its panel shows a line in its place from then on, as the thread that draws its chrome is no more.
    fn tell_asked(&mut self) -> bool {
        let asked = self.asked.unwrap_or(0);
        if self.told_asked == asked {
            return true;
        }
        if self.ended() {
            // Its thread is no more, which would say it.
            let says = closing(asked).unwrap_or("stopped");
            let shown = &mut lock(&self.shared).shown;
            if let Some(&Level { panel, size, .. }) = shown.levels.first() {
                let says = format!("{} · {says}", self.app);
                *shown = Shown { place: shown.place, ..notice(panel, size, &says) };
            }
        } else if !self.inputs.give(Input::Asked(asked)) {
            return false;
        }
        self.told_asked = asked;
        true
    }
}

impl Views {
    /// None yet, for a window. A pointer stands for the gaze there: where it rests, the focus
    /// goes neither into a field nor out of one, so that what is typed goes where a click or a
    /// key put it. And each view calls `wake` once what it shows changed, from a thread of its
    /// own. What is copied and pasted goes by the `clipboard`.
    pub fn for_window(wake: impl Fn() + Send + Sync + 'static, clipboard: impl Clipboard + 'static) -> Views {
        let (wake, clipboard) = (Some(Arc::new(wake) as Wake), Some(Arc::new(clipboard) as Arc<dyn Clipboard>));
        Views { pointer: true, wake, clipboard, ..Views::default() }
    }

    /// Has the panels that stand elsewhere be of these `sizes`, other than on the glasses. Each view is told at
    /// the next `gaze`.
    pub fn have_sizes(&mut self, sizes: Sizes) {
        self.sizes = sizes;
    }

    /// Whether the user sees the marker. The microphone is to be open only if they do: a field that they
    /// picked and are still in listens again once they see it again. A line in hand goes back if they don't.
    pub fn marker_seen(&self, seen: bool) {
        if !self.voice.seen(seen) {
            return;
        }
        for view in self.views.iter().flatten() {
            view.inputs.give(Input::Seen(seen));
        }
    }

    /// The user lets go of a line of a splitter in hand, in any view, which isn't set then: they pressed
    /// beside the panel, or the gaze that it follows is no more.
    pub fn put_back(&self) {
        for view in self.views.iter().flatten() {
            view.inputs.give(Input::PutBack);
        }
    }

    /// Whether a process hears the user, and the shell has not let go of it.
    pub fn can_hear(&self) -> bool {
        self.voice.can_hear()
    }

    /// What the shell shows `now` of a dictation, over all else, if anything.
    pub fn marker(&self, now: Instant) -> Option<Marker> {
        self.voice.marker(now)
    }

    /// When the marker goes by itself, if it does after `now`.
    pub fn marker_due(&self, now: Instant) -> Option<Instant> {
        self.voice.due(now)
    }

    /// Shows the view of `app` over its conduit `socket` in place of its last, or
    /// else on the first panel free, or else on the first whose view ended; with
    /// none of these, closes the conduit. Only `VOICE` and `SPEAKER` have no view: one hears what
    /// the user says, and the other speaks. The app `may` do so much beside.
    ///
    /// The first app's view is ahead, the next ones' on the panels after it.
    pub fn connect(&mut self, app: &str, socket: OwnedFd, may: May) {
        match app {
            VOICE => {
                let wake = self.wake.clone();
                return self.voice.hear_by(socket, move || wake.iter().for_each(|wake| wake()));
            }
            SPEAKER => return self.voice.speak_by(socket),
            _ => {}
        }
        let mine = |view: &Option<AppView>| view.as_ref().is_some_and(|view| view.app == app);
        let ended = |view: &Option<AppView>| view.as_ref().is_some_and(AppView::ended);
        let views = &self.views;
        let found = views.iter().position(mine).or_else(|| views.iter().position(Option::is_none));
        let Some(panel) = found.or_else(|| views.iter().position(ended)) else {
            eprintln!("App {app}: no panel is free for its view");
            return;
        };
        let (wake, clipboard) = (self.wake.clone(), self.clipboard.clone());
        let (pointer, sizes, voice) = (self.pointer, self.sizes, self.voice.clone());
        let viewer = Viewer::new(panel, VIEWPORT, app);
        let has_system = may.have_world && self.menu.is_some();
        let mut viewer = Viewer { pointer, wake, clipboard, sizes, voice, may, has_system, ..viewer };
        if pointer {
            viewer.kept.points();
        }
        match viewer.begin(socket) {
            Ok(view) => {
                eprintln!("App {app}: its view has slot {}", panel + 1);
                self.views[panel] = Some(view);
            }
            Err(e) => eprintln!("App {app}: no thread for its view: {e}"),
        }
    }

    /// Has the shell have a menu of its own for what is the system's, as where it is all the user has of that.
    pub fn have_menu(&mut self) {
        let voice = self.voice.clone();
        let begun = Menu::begin(voice.clone()).and_then(|(menu, asks, socket)| {
            let spot = Spot::of_menu(0, None);
            let viewer = Viewer { voice, menu: Some((menu.clone(), spot)), ..Viewer::new(PANELS, MENU, "menu") };
            let (view, asked) = (viewer.begin(socket)?, Vec::new());
            Ok(Own { menu, asks, asked, ends: None, view, ahead: 0, spot, over: None, inside: None, listens: None })
        });
        match begun {
            Ok(own) => self.menu = Some(own),
            Err(e) => eprintln!("No menu: {e}"),
        }
    }

    /// What the menu shows, once it does; in the room that an app's main menu has for it only as long as that is there;
    /// and not its sign alone while the main menu of the app ahead has a place for it, unless the battery is nearly
    /// empty.
    pub fn menu(&self) -> Option<Shown> {
        let own = self.menu.as_ref()?;
        let handover = lock(&own.view.shared);
        let ahead = self.views.get(own.ahead).and_then(Option::as_ref).filter(|view| view.runs && !view.ended());
        let has_place =
            |view: &AppView| !view.shared.needs_sign.load(Ordering::Relaxed) && lock(&view.shared).shown.has_main_menu;
        let shows_sign = own.menu.is_battery_empty() || !ahead.is_some_and(has_place);
        let shows = |shown: &Shown| match shown.room {
            None => own.inside.is_none() && shown.place.is_some() && (shown.goes_back || shows_sign),
            room => own.menu.is_open() && room == self.room(),
        };
        Some(handover.shown.clone()).filter(|shown| !handover.ended && shows(shown))
    }

    /// Whether nothing else is to show, as the user types a password in the menu.
    pub fn is_menu_alone(&self) -> bool {
        self.menu.as_ref().is_some_and(|own| own.is_open() && own.menu.is_alone())
    }

    /// The room for the menu in the app's main menu that it opened from, while that has one.
    fn room(&self) -> Option<Spot> {
        let (inside, _) = self.menu.as_ref()?.inside.as_ref()?;
        let view = self.worlds().find(|view| Arc::ptr_eq(&view.shared, inside))?;
        lock(&view.shared).shown.room
    }

    /// The menu, while it is open: it alone is for the user then.
    fn open_menu(&mut self) -> Option<&mut Own> {
        self.menu.as_mut().filter(|own| own.is_open())
    }

    /// Opens the menu, if there is one, `over` a place so far left, if it is an app's, in the room `inside` of that
    /// one's main menu if there is one. The next keys are for it, and none is for the view that the user typed in.
    fn opens_menu(&mut self, over: Option<f32>, inside: Option<Arc<Shared>>) {
        let Some(own) = &mut self.menu else { return };
        own.menu.opens_inside(inside.is_some());
        (own.over, own.inside) = (over, inside.map(|shared| (shared, Instant::now())));
        self.lost = false;
        self.stop_typing();
    }

    /// Gives the glasses' select to the menu if it is for that, with where the user looks on it, their `aim`, if they
    /// do: whether so. One beside it, while it is open, only closes it; but if that is in an app's main menu, the
    /// select is for what is there too, unless the menu shows alone. It cuts nothing that is said.
    pub fn select_menu(&mut self, aim: Option<Aim>, keymap: Option<Keymap>) -> bool {
        match (self.open_menu(), aim) {
            (Some(own), Some(aim)) => {
                self.lost = !own.view.give(Input::Select { aim, keymap, at: Instant::now(), holds: false });
            }
            (Some(own), None) => {
                let is_only_for_it = own.inside.is_none() || own.menu.is_alone();
                own.menu.opens(false);
                return is_only_for_it;
            }
            // It is only its sign.
            (None, Some(_)) => self.opens_menu(None, None),
            (None, None) => return false,
        }
        true
    }

    /// Tells the menu that the panel `ahead` is, and where the user looks on it, their `aim`, if they do; and wakes it
    /// if whether the microphone may listen changed. It opens if they pressed its place in an app's main menu, which is
    /// told what is so.
    pub fn gaze_menu(&mut self, ahead: usize, aim: Option<Aim>) {
        let listens = self.voice.can_hear().then(|| !self.voice.is_muted());
        let asks = self.worlds().find_map(|view| view.shared.asks_menu().take().zip(Some(view.shared.clone())));
        if let Some(((left, has_room), shared)) = asks {
            self.opens_menu(Some(left), Some(shared).filter(|_| has_room));
        }
        let room = self.room();
        let Some(own) = &mut self.menu else { return };
        own.inside.take_if(|_| !own.menu.is_open());
        // It has a place of its own after all if none came soon, or if the room that it is in goes or moves then.
        if own.inside.take_if(|(_, since)| room != Some(own.spot) && since.elapsed() >= TWICE).is_some() {
            own.menu.opens_inside(false);
        }
        let system = own.menu.system();
        for view in self.views.iter_mut().flatten() {
            let has_menu = own.inside.as_ref().is_some_and(|(shared, _)| Arc::ptr_eq(shared, &view.shared));
            let system = System { room: has_menu.then_some(INSIDE), ..system };
            if view.told_system != Some(system) && view.inputs.give(Input::System(system)) {
                view.told_system = Some(system);
            }
        }
        own.ahead = ahead;
        // As it closes it stays there until its page is gone.
        let shows = own.is_open() || lock(&own.view.shared).shown.goes_back;
        let room = room.filter(|_| own.inside.is_some());
        let spot = room.unwrap_or_else(|| Spot::of_menu(ahead, own.over.filter(|_| shows)));
        if own.spot != spot && own.view.inputs.give(Input::Stands(spot)) {
            own.spot = spot;
        }
        own.view.look(aim);
        if own.listens != listens {
            own.listens = listens;
            own.menu.wakes();
        }
    }

    /// Has the device say by a sound that it begins, or is about to sleep or to end.
    pub fn sounds(&self, sign: Sign) {
        self.voice.sign(sign, Instant::now());
    }

    /// When the menu's wait for a sound is over at the latest, if it waits.
    pub fn ends_by(&self) -> Option<Instant> {
        self.menu.as_ref()?.ends.as_ref().map(|(_, until)| *until)
    }

    /// Asks the `system`, which gives each request an id, for what the menu asks of it: to restart or switch off only
    /// after the sound for that.
    pub fn asks<E>(
        &mut self,
        mut system: impl FnMut(Request) -> std::result::Result<u32, E>,
    ) -> std::result::Result<(), E> {
        let now = Instant::now();
        let Some(own) = &mut self.menu else { return Ok(()) };
        while let Ok(request) = own.asks.try_recv() {
            if let Request::Power(Power::Shutdown | Power::Reboot) = request {
                self.voice.sign(Sign::Off, now);
                own.ends = Some((request, now + ENDS));
            } else {
                own.asked.push((system(request.clone())?, request));
            }
        }
        if let Some((request, _)) = own.ends.take_if(|(_, until)| now >= *until || !self.voice.signs(now)) {
            own.asked.push((system(request.clone())?, request));
        }
        Ok(())
    }

    /// Tells the menu the system's `reply` to the request of this `id`, if that is the menu's.
    pub fn replied(&mut self, id: u32, reply: Reply) {
        let Some(own) = &mut self.menu else { return };
        if let Some(at) = own.asked.iter().position(|&(asked, _)| asked == id) {
            own.menu.says(Told::Reply(own.asked.swap_remove(at).1, reply));
        }
    }

    /// Tells the menu what the system tells, which takes what is about the networks, the sound and the battery: nothing
    /// is so any more if that is `None`, and comes anew.
    pub fn hears(&self, event: Option<Event>) {
        if let Some(own) = &self.menu {
            own.menu.says(event.map_or(Told::Lagged, Told::Event));
        }
    }

    /// Has the `app` that ended have no world: another process may hold its conduit open still.
    pub fn app_ended(&mut self, app: &str) {
        self.views.iter_mut().flatten().filter(|view| view.app == app).for_each(|view| view.runs = false);
    }

    /// What stands in the world, if one is to show now: while an app says so that may have one, and runs,
    /// and its view goes on.
    pub fn world(&self) -> Option<Things> {
        self.worlds().find_map(|view| view.shared.world().clone())
    }

    /// Takes in where the world that shows rests now, if it does: its app is told once that is the place it named last.
    pub fn rests(&self, at: Option<Pose>) {
        let Some(view) = self.worlds().find(|view| view.shared.world().is_some()) else { return };
        if mem::replace(&mut *view.shared.rests(), at) != at && at.is_some() {
            view.inputs.wakes();
        }
    }

    /// Whether the app whose world shows is told as the user pulls at that.
    pub fn is_pulled(&self) -> bool {
        self.worlds().any(|view| view.shared.pulls().is_some())
    }

    /// The user begins to pull at it, of which its app is [`pulled`](Views::pulled) on.
    pub fn begins_pull(&self) {
        self.worlds().filter_map(|view| view.shared.pulls().as_mut().map(|pulls| pulls.goes_on = true)).for_each(drop);
    }

    /// Tells its app that they pulled so far by now, if it is told of that and was as they began.
    pub fn pulled(&self, pull: Pull) {
        for view in self.worlds() {
            if let Some(pulls) = &mut *view.shared.pulls() {
                pulls.goes(pull);
                view.inputs.wakes();
            }
        }
    }

    /// The views whose world may show.
    fn worlds(&self) -> impl Iterator<Item = &AppView> {
        self.views.iter().flatten().filter(|view| view.runs && !view.ended())
    }

    /// Tells the view whose world shows where the user looks on what a screen in that shows, if they do, and the menu
    /// is not open.
    pub fn looks_behind(&mut self, at: Option<Looked>) {
        let mut at = at.filter(|_| self.open_menu().is_none());
        for view in self.views.iter_mut().flatten() {
            let has_world = view.runs && !view.ended() && view.shared.world().is_some();
            let at = if has_world { at.take() } else { None };
            let part = |of: Option<Looked>| (of.map(|of| of.nth), of.map(|of| of.at));
            let ((was_on, was), (on, now)) = (part(view.told_behind), part(at));
            if (was_on != on || moved(was, now)) && view.inputs.give(Input::Behind(at)) {
                view.told_behind = at;
            }
        }
    }

    /// Presses what they look at there, as told last, and says whether they do. It cuts what is said, as a key does.
    pub fn press_behind(&mut self) -> bool {
        self.voice.hush(Instant::now());
        let looked_on = self.views.iter().flatten().find(|view| view.told_behind.is_some());
        let Some(view) = looked_on else { return false };
        view.inputs.give(Input::PressBehind);
        self.goes_on();
        true
    }

    /// The same for who cannot pull at the world, as with the glasses: to its app a press beside all that takes one
    /// there is a pull with no way, as a finger's is. Unless one `tracks` where they look, nobody knows
    /// what it is beside.
    pub fn press_beside(&mut self, tracks: bool) {
        if !self.press_behind() && tracks {
            self.begins_pull();
            self.pulled(Pull { by: Move::default(), speed: Some(Move::default()) });
        }
    }

    /// Closes what is open on the panel `ahead`, for a press beside all that shows, which does nothing else then: whether
    /// there is any ([`Shown::is_open`]).
    ///
    /// While the head isn't tracked a press does only this, or closes the shell's own menu.
    pub fn closes(&mut self, ahead: usize) -> bool {
        let beside = Aim::from([-1.0; 2]);
        let view = self.views.get_mut(ahead).and_then(Option::as_mut);
        let Some(view) = view.filter(|view| lock(&view.shared).shown.is_open()) else { return false };
        view.look(Some(beside));
        self.select(ahead, beside, None);
        true
    }

    /// Whether a select put anything down since this was last asked, on a panel or on a screen in the world: a phone
    /// has the finger feel that.
    pub fn went_down(&self) -> bool {
        // Of each, so that none is told twice.
        self.views.iter().flatten().filter(|view| view.shared.went_down.swap(false, Ordering::Relaxed)).count() > 0
    }

    /// Gives what was `typed` on a keyboard, with the panel `ahead`.
    pub fn typed(&mut self, ahead: usize, typed: Typed) {
        match typed {
            Typed::Key { key, repeat } => self.key(ahead, key, repeat),
            Typed::Speak(language) => self.speak(ahead, language),
            Typed::Menu => match self.open_menu() {
                Some(own) => own.menu.opens(false),
                None => self.opens_menu(None, None),
            },
            Typed::Sound(turn) => self.menu.iter().for_each(|own| own.menu.says(Told::Turn(turn))),
        }
    }

    /// Takes what was `typed` while no picture shows, so that the user saw nothing to type in: but for the sound it is
    /// for no view. If a key or a select went to one since the last Escape, or the menu is open, it is lost as a key is
    /// that there is no room for ([`Views::press`]): they may be in a field there, though they typed nothing in it yet.
    pub fn typed_unseen(&mut self, typed: Typed) {
        match typed {
            Typed::Sound(_) => self.typed(0, typed),
            Typed::Key { repeat: true, .. } => {}
            Typed::Key { .. } | Typed::Speak(_) | Typed::Menu => {
                if self.open_menu().is_some() || self.last.is_some() {
                    self.lost = true;
                    self.voice.unpick();
                    self.stop_typing();
                }
            }
        }
    }

    /// The glasses were taken off, or the picture was gone for so long that somebody else may see the next: no field is
    /// typed in any more, or listens by itself, and the menu closes. What is typed on in the dark is lost still
    /// ([`Views::typed_unseen`]), and the next keys are for no view if the menu was open, as they may be a password's.
    pub fn forget(&mut self) {
        self.voice.unpick();
        self.views.iter_mut().flatten().for_each(|view| view.left = !view.inputs.give(Input::StopTyping));
        if let Some(own) = self.open_menu() {
            own.menu.opens(false);
            self.lost = true;
        }
    }

    /// None of the next keys is for the view that the user typed in, if they did.
    fn stop_typing(&mut self) {
        let Some(last) = self.last.take() else { return };
        for view in self.views.iter_mut().flatten().filter(|view| Arc::ptr_eq(&last, &view.shared)) {
            view.left = !view.inputs.give(Input::StopTyping);
        }
    }

    /// Gives `key`, or a `repeat` of it, to the view the user is typing in, or else to the one on
    /// the panel `ahead`, if any. Once that view ended, or a key may have been lost, it is for
    /// none, and so is each after it, until a select, or an Escape, which does only that. A press
    /// is lost too with no view there, not yet or no more: the next one's isn't what it was for.
    fn key(&mut self, ahead: usize, key: Key, repeat: bool) {
        // It ends typing, whatever its thread has yet to take.
        self.press(ahead, key == Key::Escape, repeat, |faced| Input::Key { key, faced, repeat });
    }

    /// Has the user heard from now on where a key would go, in this `language`; or if they are already, mutes
    /// it, as [`Typed::Speak`] says, for all fields. While the menu is open it works the switch there.
    fn speak(&mut self, ahead: usize, language: Language) {
        if self.open_menu().is_some() {
            if self.voice.can_hear() {
                self.voice.mute(!self.voice.is_muted());
            }
            return;
        }
        self.press(ahead, false, false, |faced| Input::Speak { language, faced });
    }

    /// Gives the `input` that a press, or a `repeat` of it, is, by whether the view is the one on the
    /// panel `ahead`, to the one it is for, as [`Views::key`] says. It `ends` typing, or not. It cuts what
    /// is said, and before the app can answer it with more. One for the menu, as each is while that is open, cuts
    /// nothing.
    ///
    /// **Which view.** While the user types in a view (`Typing::on` in `panels` says from when until when), the keys go
    /// to it, not to the one ahead. `Views` says which that is, in the order the user did things: the last given a key
    /// or a select, until its thread took them all and says that they are not typing. Only the thread knows whether a
    /// key, as Enter, ended that, so each key says whether its view was the one ahead, and a view that was not takes it
    /// only while the user types there.
    ///
    /// **Lost keys.** So no view gets a key that was not for it, but a key may be lost:
    ///
    /// - any that the user presses with the head turned to another view before the last took all it was given, unless
    ///   they are typing there;
    /// - one for which there is no room, as may be a select;
    /// - one that comes before its view's first layout;
    /// - one that is typed on once its field has gone;
    /// - one that is typed while no picture shows, if another went to a view since the last Escape;
    /// - one that no view is there for, as one ended or has yet to come.
    ///
    /// What follows a key that is lost, as a password after a Tab, would go in the wrong field. So from then on the
    /// keys are for no view, until a select, or an Escape, which does only that. And so they are after any key but
    /// Escape that ends typing in a view that is not the one ahead, as the user may go on for either. The loss of a
    /// key's repeat does not count, as of a held arrow while the head turns: who holds a key looks before typing on.
    /// While it is so, the view the head is on says it, if it shows, and to press Escape.
    fn press(&mut self, ahead: usize, ends: bool, repeat: bool, input: impl Fn(bool) -> Input) {
        self.goes_on();
        if self.lost {
            self.lost = !ends;
            return;
        }
        if let Some(own) = self.open_menu() {
            // In an app's main menu it has no sign, which an Escape on its first page would press.
            if ends && own.inside.is_some() && !lock(&own.view.shared).shown.goes_back {
                own.menu.opens(false);
            } else {
                self.lost = !own.view.give(input(true)) && !ends && !repeat;
            }
            return;
        }
        self.voice.hush(Instant::now());
        self.last.take_if(|last| !last.may_hold());
        // Until a view has room for it.
        self.lost = !ends && !repeat;
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view.as_mut().filter(|view| !view.ended()) else { continue };
            let faced = panel == ahead;
            if self.last.as_ref().map_or(faced, |last| Arc::ptr_eq(last, &view.shared)) {
                view.left = !view.give(input(faced)) && !repeat;
                self.lost = view.left && !ends;
                self.last = Some(view.shared.clone());
            }
        }
        self.last.take_if(|_| ends || self.lost);
    }

    /// Gives the glasses' select to the view on the panel `ahead`, if any, with where the user
    /// looks on it, its `aim`. It ends typing in another: the next keys are not for that one, whatever
    /// it has yet to take. One there is no room for is lost as a key is. If it begins typing,
    /// keys on the screen show, of the layout `keymap`, if any. It cuts what is said, as a key does.
    ///
    /// What it presses is the target at the point looked at as it was read, if any; out of an open menu it only closes
    /// that.
    ///
    /// The keys on the screen (`pad`) stand by the field and in front of the view, and show only if the select began
    /// the typing and there is no keyboard. Gaze and select are theirs while the user looks at them, and one pressed
    /// goes the way of a key. The user can speak by them too; Done then waits for the last words. A system with a
    /// keyboard of its own for that, as a phone, is told of the field instead ([`Views::field`]), and what it makes of
    /// the text goes in as a whole ([`Views::edit`]).
    pub fn select(&mut self, ahead: usize, aim: Aim, keymap: Option<Keymap>) {
        self.press_view(ahead, aim, keymap, false);
    }

    /// The same with a finger that is held on the text of a field ([`Shown::is_text`]): the word there is selected at
    /// once, or all of a password, also as that begins the typing.
    pub fn hold(&mut self, ahead: usize, aim: Aim, keymap: Option<Keymap>) {
        self.press_view(ahead, aim, keymap, true);
    }

    fn press_view(&mut self, ahead: usize, aim: Aim, keymap: Option<Keymap>, holds: bool) {
        self.voice.hush(Instant::now());
        self.goes_on();
        let last = self.last.take();
        self.lost = false;
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view else { continue };
            if panel == ahead && !view.ended() {
                view.left = !view.give(Input::Select { aim, keymap, at: Instant::now(), holds });
                self.lost = view.left;
                self.last = Some(view.shared.clone()).filter(|_| !self.lost);
            } else if last.as_ref().is_some_and(|last| Arc::ptr_eq(last, &view.shared)) {
                view.left = !view.inputs.give(Input::StopTyping);
            }
        }
    }

    /// The user closes the window, with panel `ahead` before them: has each app asked that `runs`,
    /// by its name, and has something to settle with them. The panels of those to wait for, of which
    /// one is to be ahead next; none if all may be ended now. Each is asked at the next `gaze`.
    ///
    /// A window is not closed over what an app has yet to settle with the user, as a text that isn't saved: the app
    /// declares the command `CLOSE` for as long as it has any. The user's first close asks each such app, by that
    /// command, to settle it and end, and its view says it is closing. The next asks again, and each says that one more
    /// ends it.
    ///
    /// What a view says can be read only on the panel ahead. So of several apps each takes one more close with its view
    /// ahead, and a close before that turns to the next instead; the last ends them all. A close within `STANDS` of the
    /// one before does nothing, as by a double click. So no app ends but after what its view says could be read.
    ///
    /// What the app answers changes none of this: one with a timer that is always due may never be asked, but the user
    /// is warned of it all the same. A key or a select in any view begins it anew, and so does an app that has
    /// something to settle only since.
    pub fn close(&mut self, ahead: usize, now: Instant, runs: impl Fn(&str) -> bool) -> Vec<usize> {
        if self.closed.is_some_and(|last| now.saturating_duration_since(last) < STANDS) {
            let waits = |view: &Option<AppView>| view.as_ref().is_some_and(|view| view.unsettled(&runs));
            return (0..PANELS).filter(|&panel| waits(&self.views[panel])).collect();
        }
        if let Some(Some(view)) = self.views.get_mut(ahead) {
            // Until each says that one more ends it, `ask` takes this back.
            view.warned = true;
        }
        self.ask(now, runs)
    }

    /// What follows once the apps that the window waited for have ended: `None` while one still
    /// `runs`, if the user has not closed the window, or if that was `WISH` ago. Else as `close`
    /// does, for others that have something to settle by now: their panels, or none, and then the
    /// window closes by itself.
    ///
    /// That the user goes on in one doesn't end this wish, as the shell can't tell whether they chose to save or to
    /// stay. Whether an app ended is said of its process, as it may close its view and still save.
    pub fn settled(&mut self, now: Instant, runs: impl Fn(&str) -> bool) -> Option<Vec<usize>> {
        for view in self.views.iter_mut().flatten() {
            view.asked.take_if(|_| !runs(&view.app));
        }
        let waits = self.views.iter().flatten().any(|view| view.asked.is_some());
        let wanted = self.closed.is_some_and(|last| now.saturating_duration_since(last) < WISH);
        (wanted && !waits).then(|| self.ask(now, runs))
    }

    /// Asks the apps that `runs` and have something to settle, once more than any of them was, and
    /// gives their panels; or, if each was as often as they are, only of those not `warned` of.
    fn ask(&mut self, now: Instant, runs: impl Fn(&str) -> bool) -> Vec<usize> {
        let mut unsettled = Vec::new();
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view else { continue };
            let asked = view.asked.take().unwrap_or(0);
            if view.unsettled(&runs) {
                unsettled.push((panel, view, asked));
            }
        }
        let least = unsettled.iter().map(|&(.., asked)| asked).min();
        let mut waits = Vec::new();
        for (panel, view, _) in unsettled {
            view.asked = least.map(|least| CLOSING.len().min(least + 1));
            view.warned &= least == Some(CLOSING.len());
            if !view.warned {
                waits.push(panel);
            }
        }
        self.closed = (!waits.is_empty()).then_some(now);
        waits
    }

    /// The user goes on in a view: no app counts as asked to close before.
    fn goes_on(&mut self) {
        self.views.iter_mut().flatten().for_each(|view| view.asked = view.asked.map(|_| 0));
    }

    /// The field that the user types in, if they do, once its view's thread took all that it was given.
    pub fn field(&self) -> Poll<Option<Field>> {
        match &self.last {
            Some(last) if last.waiting.load(Ordering::Acquire) > 0 => Poll::Pending,
            Some(last) if !lock(last).ended => Poll::Ready(last.field().clone()),
            _ => Poll::Ready(None),
        }
    }

    /// Has the field `target` on that `panel` hold what a keyboard of the system's made of the text before it, or only
    /// what is new in that, if the field has another by now, as after its app sent it. With none, the user closed
    /// the keyboard, and types no more there. Nothing is done if they type elsewhere by then. False if there is no
    /// room yet.
    pub fn edit(&mut self, panel: usize, target: Target, written: Option<(String, Written)>) -> bool {
        self.goes_on();
        self.voice.hush(Instant::now());
        let Some(view) = self.views.get_mut(panel).and_then(Option::as_mut) else { return true };
        view.shared.edits().push_back((target, written));
        let given = view.give(Input::Edit);
        if !given {
            view.shared.edits().pop_back();
        }
        given
    }

    /// Whether the user selected something in the field that they type in by pressing it, or held a finger in that,
    /// cleared it or came to one that they cleared, or copied something, since this was last asked. Who has a clipboard
    /// then [`offers`](Views::offer) what can be done with that.
    pub fn touched(&self) -> bool {
        self.last.as_ref().is_some_and(|last| last.touched.swap(false, Ordering::Relaxed))
    }

    /// Shows what the user can do by the field `target` on that `panel` in place of its app's bar, as long as anything
    /// is selected there: cut and copy that, unless it is a password, and paste, if there is anything for that; and
    /// undo, as once the field was cleared. If nothing is selected, it goes with the next thing that they do. Nothing
    /// shows if they type elsewhere by then. False if there is no room yet.
    pub fn offer(&mut self, panel: usize, target: Target, pastes: bool) -> bool {
        let view = self.views.get(panel).and_then(Option::as_ref);
        view.is_none_or(|view| view.inputs.give(Input::Offer { target, pastes }))
    }

    /// The next that they pressed of that, which is done by who offered it: undo by [`Key::Undo`].
    pub fn clip(&self) -> Option<Clip> {
        self.last.as_ref()?.pressed().pop_front()
    }

    /// Scrolls what is under the `gaze` in the view on the panel `ahead`, if any, `by` so many
    /// pixels, down or, if negative, up: a mouse's wheel turned.
    pub fn scroll(&mut self, ahead: usize, gaze: [f32; 2], by: f64) {
        if let Some(view) = self.views.get(ahead).and_then(Option::as_ref) {
            view.inputs.give(Input::Scroll(gaze, by));
        }
    }

    /// Has what goes across at the `gaze` in the view on the panel `ahead` go on that `way`: the user swiped
    /// it there, or if `pressed`, pulled at it since the select before, which does nothing if that was on
    /// something to press.
    pub fn swipe(&mut self, ahead: usize, gaze: [f32; 2], way: Way, pressed: bool) {
        if let Some(view) = self.views.get(ahead).and_then(Option::as_ref) {
            view.inputs.give(Input::Swipe { gaze, way, pressed });
        }
    }

    /// Tells the app of the view on the panel `ahead` of this `swipe`, which began at the `gaze`, if that is on something
    /// that is told of it.
    pub fn swiped(&mut self, ahead: usize, gaze: [f32; 2], swipe: Swipe) {
        if let Some(view) = self.views.get_mut(ahead).and_then(Option::as_mut) {
            view.give(Input::Swiped { gaze, swipe });
        }
    }

    /// Whether there is a view on this `panel` whose app hasn't ended.
    pub fn is_there(&self, panel: usize) -> bool {
        self.views.get(panel).and_then(Option::as_ref).is_some_and(|view| !view.ended())
    }

    /// The user has the `panel` before them: only its app is to speak, and none while the menu shows alone. A pointer
    /// may be on another.
    pub fn faces(&self, panel: usize) {
        self.voice.faces(if self.is_menu_alone() { PANELS } else { panel }, Instant::now());
    }

    /// Tells the view on `ahead` where the user looks on its panel, their `aim`, if they do, and
    /// each other view that they do not look on its panel: each once the look came or left, or moved
    /// `GAZE_MOVES` pixels since it was told, with the head's tremble or without. A line in hand in one goes
    /// back once they turned to another. And has the view on `ahead` say it while the keys are for none; and
    /// each what sizes the panels that stand elsewhere have, and whether its app is named there, as it is
    /// unless no other has a view. A view whose thread has many inputs waiting is told later, as it is that
    /// the user left, or closes the window: at the next call, which is due if this is false. While the menu is
    /// open the look is on none, and no focus shows but the menu's.
    pub fn gaze(&mut self, ahead: usize, aim: Option<Aim>) -> bool {
        let mut told = true;
        let menu = self.open_menu().map(|own| own.view.shared.clone());
        let aim = aim.filter(|_| menu.is_none());
        let on_menu = menu.is_some();
        let is_lost = |shared: &Arc<Shared>| shared.lost.load(Ordering::Relaxed);
        let lost = self.lost || menu.or(self.last.clone()).as_ref().is_some_and(is_lost);
        let named = self.views.iter().flatten().count() > 1;
        let sizes = (self.sizes, named);
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view else { continue };
            view.left = view.left && !view.inputs.give(Input::StopTyping);
            view.ahead = panel == ahead || view.ahead && !view.inputs.give(Input::PutBack);
            let looks = view.look(aim.filter(|_| panel == ahead));
            let lost = lost && panel == ahead;
            if view.says_lost != lost && view.inputs.give(Input::SayLost(lost)) {
                view.says_lost = lost;
            }
            if view.hides_focus != on_menu && view.inputs.give(Input::HideFocus(on_menu)) {
                view.hides_focus = on_menu;
            }
            if view.told_sizes != sizes && view.inputs.give(Input::Sizes(self.sizes, named)) {
                view.told_sizes = sizes;
            }
            let asked = view.tell_asked();
            told &= !view.left && looks && view.says_lost == lost && asked;
            told &= view.hides_focus == on_menu && view.told_sizes == sizes && view.ahead == (panel == ahead);
        }
        told
    }

    /// What each panel shows, placed in the world: the newest its view's thread handed
    /// over, if it has a view; and with no view at all, on the first, that there is none.
    pub fn shown(&self) -> [Option<Shown>; PANELS] {
        // One for good, for a shell that draws only what changed.
        static NOTHING: LazyLock<Shown> = LazyLock::new(|| notice(Stand::default(), VIEWPORT, "Nothing is open yet"));
        let mut shown = self.views.each_ref().map(|view| Some(lock(&view.as_ref()?.shared).shown.clone()));
        if shown.iter().all(Option::is_none) {
            shown[0] = Some(NOTHING.clone());
        }
        shown
    }

    /// The panel where the view of `app` is, if it has one.
    pub fn panel(&self, app: &str) -> Option<usize> {
        self.views.iter().position(|view| view.as_ref().is_some_and(|view| view.app == app))
    }

    /// Each view's app, and the CPU time its thread took since the last call, or
    /// since it started.
    pub fn spent(&mut self) -> Vec<(&str, Duration)> {
        let views = self.views.iter_mut().flatten().chain(self.menu.as_mut().map(|own| &mut own.view));
        let spent = views.map(|view| {
            let total = Duration::from_nanos(view.shared.cpu.load(Ordering::Relaxed));
            (view.app.as_str(), total.saturating_sub(mem::replace(&mut view.spent, total)))
        });
        spent.collect()
    }
}

/// What a view's thread keeps.
struct Viewer {
    panel: usize,
    /// The panel's size, as of what shows.
    size: Viewport,
    /// The size that the app was told last; until its answer comes, the event it was told that by; and
    /// until when a layout waits for that, and the app is told no other.
    told_size: Viewport,
    answers: Option<u64>,
    answers_by: Instant,
    /// The first event of the user's that the app has not answered, and when it was sent; and since when no place for
    /// the shell's own menu has shown, though they pressed what opens the app's main menu.
    sent: Option<(u64, Instant)>,
    lacks: Option<Instant>,
    /// Whether such a place showed since they last pressed that: the next press may close the app's menu.
    had_place: bool,
    /// The sizes of the panels that stand elsewhere, and whether the app is named there.
    sizes: Sizes,
    named: bool,
    /// Where the panel of what shows is to stand, if not as any other, and how it went there.
    place: Option<panel::Place>,
    glides: [Went; 2],
    /// Since when what goes across in it, or a text, is on its way to where it shows, and how long that takes.
    slides: [Duration; 2],
    /// Whether the last select was on something to press.
    pressed: bool,
    /// If by a pill it brought a scroll to its end, what of that pill was around it, until the user looks elsewhere on
    /// the panel: the next one there was for that pill too, and not for what is in its place now.
    ends: Option<Rect>,
    /// If one past the edge of a long text brought its end, and with that what is beside it, where that was, and when
    /// the last one there was.
    past: Option<([f32; 2], Instant)>,
    may: May,
    app: String,
    /// If it is the shell's own menu, that, and where it is; and where it is to be once it is laid out again, if
    /// elsewhere.
    menu: Option<(Arc<Menu>, Spot)>,
    moves: Option<Spot>,
    /// Whether the app may have a place for that.
    has_system: bool,
    shared: Arc<Shared>,
    /// As of the `Views`.
    pointer: bool,
    wake: Option<Wake>,
    clipboard: Option<Arc<dyn Clipboard>>,
    /// Its last layout, as drawn.
    shown: Option<Laid>,
    /// The pictures that the app sent, of those that its document names.
    pictures: Vec<Arc<Picture>>,
    /// Whether the log says that it has more of them than there is room for.
    overfull: bool,
    /// And whether that it names more ahead than there is room for.
    ahead_overfull: bool,
    /// What stands in its world, and the view on a screen there.
    stands: Stands,
    on_screen: Option<OnScreen>,
    /// Where the app has it go in the end, and whether the app was told that it is there.
    goes: (Option<Pose>, bool),
    /// What the user did in it, and where the focus is.
    kept: Kept,
    /// Whether the next keys are for no view, until Escape or a select.
    lost: bool,
    /// Whether this view is to say that the keys are for none, which another may have found.
    says_lost: bool,
    /// How often its app was asked to close since the user last did anything in a view.
    asked: usize,
    /// Where the user looks on the panel, if they do.
    aim: Option<Aim>,
    /// Whether they ever did, as there may be no gaze; and from then on, which pills show.
    looked: bool,
    pills: Pills,
    /// The target the gaze came on, and when the focus moves there, unless the
    /// gaze or the focus moves first.
    dwell: Option<(Target, Instant)>,
    /// What hears the user, and what they say in the field that they picked, while it listens.
    voice: Voice,
    speaks: Option<Dictation>,
    /// What the app says.
    says: Option<Says>,
    /// What came of that, for the log.
    says_log: Rare,
    keeps: Option<Keeps>,
    /// Whether what shows is of an older document than the app's last.
    behind: bool,
    /// Until when a press waits for all of that to be in the field, or in the menu for a layout, if one does, and the
    /// drawing it was made on; and it and those behind it, each with what it is for if it is to do nothing once that is
    /// another.
    holds_until: Option<(Instant, Drawing)>,
    held: VecDeque<(Input, Option<Aimed>)>,
    /// Whether a press was for nothing since those wait: the keys after them are for none.
    dropped: bool,
    /// The keys on the screen, while the user types with them.
    pad: Option<Pad>,
    /// What they can do by the field instead, where the keyboard is the system's.
    clips: Option<Clips>,
    /// Until when a select is taken for a press of what is there no more.
    deaf: Option<Instant>,
    /// The last press in a field, if the user did nothing since, for one soon after it at the same place to select the
    /// word there.
    put: Option<Put>,
    /// When what is down comes up: `HELD` after it was pressed.
    comes_up: Option<Instant>,
    /// Until when a press holds the next layout off: until it comes up. One before that holds it
    /// off no longer, so that quick presses show what they do; the page of a key held on a slider,
    /// which presses at each repeat, may still come as late as the next press lets it.
    lays_out_from: Instant,
    /// Where what goes over, or rises, was last handed over.
    places: Vec<Place>,
    /// The view's volumes, and whether its chrome says content was left out, as
    /// last handed over.
    volumes: Volumes,
    cut: bool,
    /// Whether the document changed since it was last laid out, and when `RELAYOUT` lets it be
    /// laid out next; whether poses came since the volumes were last drawn, and when they may be
    /// drawn next.
    changed: bool,
    next_layout: Instant,
    posed: bool,
    next_draw: Instant,
}

/// A press in a field, the one that the user types in from then.
struct Put {
    gaze: [f32; 2],
    at: Instant,
    /// Where the field was, if the press began the typing: the caret didn't go there then, but to the end.
    opened: Option<Rect>,
}

impl Put {
    /// Whether a press `at` some time, where the user looks then, is the second of two on the same word.
    fn is_first_of(&self, aim: Aim, at: Instant) -> bool {
        at < self.at + pad::TWICE && is_near(self.gaze, aim.gaze)
    }
}

/// Whether two presses there are on the same thing, as the head may shake.
fn is_near(one: [f32; 2], other: [f32; 2]) -> bool {
    one.iter().zip(other).all(|(one, other)| (one - other).abs() <= STAYS_ON)
}

/// A layout, the drawing of the app's document it was laid out from, and the view drawn
/// of it.
struct Laid {
    layout: Layout,
    drawing: Drawing,
    view: View,
}

impl Viewer {
    /// The view of `app` on `panel`, of this `size`, connecting.
    fn new(panel: usize, size: Viewport, app: &str) -> Viewer {
        let handover = Handover { shown: waits(Stand::new(panel, None), size, app, false), ended: false };
        let mut kept = Kept::default();
        kept.glides(0.0);
        Viewer {
            panel,
            size,
            told_size: size,
            answers: None,
            answers_by: Instant::now(),
            sent: None,
            lacks: None,
            had_place: false,
            sizes: Sizes::default(),
            named: false,
            place: None,
            glides: Default::default(),
            slides: Default::default(),
            pressed: false,
            ends: None,
            past: None,
            may: May::default(),
            app: app.into(),
            menu: None,
            moves: None,
            has_system: false,
            shared: Arc::new(Shared {
                handover: Mutex::new(handover),
                waiting: AtomicU64::new(0),
                typing: AtomicBool::new(false),
                lost: AtomicBool::new(false),
                unsettled: AtomicBool::new(false),
                world: Mutex::default(),
                rests: Mutex::default(),
                pulls: Mutex::default(),
                needs_sign: AtomicBool::new(false),
                asks_menu: Mutex::default(),
                field: Mutex::default(),
                edits: Mutex::default(),
                went_down: AtomicBool::new(false),
                touched: AtomicBool::new(false),
                pressed: Mutex::default(),
                cpu: AtomicU64::new(0),
            }),
            pointer: false,
            wake: None,
            clipboard: None,
            shown: None,
            pictures: Vec::new(),
            overfull: false,
            ahead_overfull: false,
            stands: Stands::default(),
            on_screen: None,
            goes: (None, false),
            kept,
            lost: false,
            says_lost: false,
            asked: 0,
            aim: None,
            looked: false,
            pills: Pills::default(),
            dwell: None,
            voice: Voice::default(),
            speaks: None,
            says: None,
            says_log: Rare::default(),
            keeps: None,
            behind: false,
            holds_until: None,
            held: VecDeque::new(),
            dropped: false,
            pad: None,
            clips: None,
            deaf: None,
            put: None,
            comes_up: None,
            lays_out_from: Instant::now(),
            places: Vec::new(),
            volumes: Volumes::default(),
            cut: false,
            changed: false,
            next_layout: Instant::now(),
            posed: false,
            next_draw: Instant::now(),
        }
    }

    /// Has a thread of its own [`run`](Viewer::run) it.
    fn begin(self, socket: OwnedFd) -> io::Result<AppView> {
        let (giver, inputs) = inputs()?;
        let view = AppView {
            app: self.app.clone(),
            shared: self.shared.clone(),
            inputs: giver,
            told: None,
            told_behind: None,
            told_system: None,
            told_sizes: (self.sizes, false),
            left: false,
            ahead: false,
            says_lost: false,
            hides_focus: false,
            asked: None,
            told_asked: 0,
            warned: false,
            runs: true,
            spent: Duration::ZERO,
        };
        thread::Builder::new().name(format!("view {}", self.app)).spawn(move || {
            cores::leave_fast();
            self.run(socket, &inputs)
        })?;
        Ok(view)
    }

    /// Shows the app's view over its conduit `socket`, with the `inputs` given, until the
    /// view ends, and says so, or the inputs do.
    ///
    /// A view whose conduit closes or fails stays as it was last drawn, if it was, and its chrome says it stopped. How
    /// it ended is in the log, in a few words of the shell's.
    fn run(mut self, socket: OwnedFd, inputs: &Inputs) {
        if let Err(why) = self.serve(socket, inputs) {
            self.kept.put_back();
            // What that has set out is there at once.
            self.draw();
            self.kept.glides(0.0);
            self.draw();
            self.hand_over(true);
            eprintln!("App {}: its view ended: {why}", self.app);
        }
    }

    /// Takes the `inputs` given and what the app sends over `socket`, lays its document out
    /// again once it changed, at most once in `RELAYOUT`, draws its volumes again once poses
    /// came, at most once in `REDRAW`, and moves the focus once the gaze dwelt, until the
    /// inputs end; or fails with why the view ended.
    ///
    /// A layout is always of the app's latest document.
    fn serve(&mut self, socket: OwnedFd, inputs: &Inputs) -> Result<(), &'static str> {
        let offers = Offers { world: self.may.have_world, speech: self.may.speak, system: self.has_system };
        let mut client = Client::connect(socket, self.size, offers).map_err(|e| ended(&e))?;
        loop {
            let draws = self.posed || self.kept.is_on_way();
            let (draw, dwells) = (draws.then_some(self.next_draw), self.dwell.map(|(_, at)| at));
            // A report, a pull or a size there was no room for.
            let pulls = !client.is_pull_open() && self.shared.pulls().as_ref().is_some_and(|of| !of.waits.is_empty());
            let there = !client.is_arrival_open() && self.is_there().is_some();
            let waits = self.kept.is_due() || self.owes(&client).is_some() || there || pulls;
            let again = waits.then(|| Instant::now() + RELAYOUT);
            let tells = self.says.as_ref().is_some_and(|says| says.call.is_some());
            let speech = self.speaks.is_some() || self.is_to_listen() || tells || self.keeps.is_some();
            let speech = speech.then(|| Instant::now() + READS);
            self.sent.take_if(|(sequence, _)| client.acknowledged() >= *sequence);
            if self.shown.as_ref().is_some_and(|shown| shown.view.system().is_some()) {
                (self.lacks, self.had_place) = (None, true);
            }
            let sign = self.sign_at();
            let needs_sign = sign.is_some_and(|at| Instant::now() >= at);
            self.shared.needs_sign.store(needs_sign, Ordering::Relaxed);
            let sign = sign.filter(|_| !needs_sign);
            let behind = self.on_screen.as_ref().and_then(|screen| screen.comes_up);
            let log = self.says_log.after(Instant::now()).map(|after| Instant::now() + after);
            let (lays, up, pills) = (self.lays_out_at(), self.comes_up, self.pills.goes());
            let due = [lays, draw, dwells, up, behind, pills, again, speech, sign, log].into_iter().flatten().min();
            let wait = due.map(|due| Timespec::try_from(due.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&client, PollFlags::IN), PollFd::new(&inputs.wake, PollFlags::IN)];
            match poll(&mut fds, wait.flatten().as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(_) => return Err("failed"),
            }
            let [sent, given] = fds.map(|fd| fd.revents());
            if given.contains(PollFlags::HUP) {
                return Ok(());
            }
            // Before the inputs are taken: what was pressed before these pulls is then among those.
            if let Some(pulls) = &mut *self.shared.pulls() {
                pulls.due = pulls.waits.len();
            }
            // First, as the user saw the view as last drawn.
            let given = inputs.take()?;
            if !given.is_empty() {
                self.input(&mut client, given, Instant::now())?;
            }
            if !sent.is_empty() {
                self.receive(&mut client)?;
            }
            self.spoke(&mut client)?;
            self.kept(&mut client)?;
            let now = Instant::now();
            if let Some(line) = self.says_log.due(now) {
                eprintln!("{line}");
            }
            self.resize(&mut client, now)?;
            // Before the page that a press brings, for the spring to go on in that.
            self.come_up(now);
            if self.lays_out_at().is_some_and(|at| now >= at) {
                self.lay_out(&mut client, inputs)?;
                self.next_layout = Instant::now() + RELAYOUT;
            }
            // After the layout: `heard` waits while there is a document yet to be laid out, and an app that
            // changes by itself may have sent the next by the next turn. What was said would then never go in.
            self.heard(Instant::now());
            if self.holds_until.is_some() {
                self.input(&mut client, [], Instant::now())?;
            }
            self.slide();
            if self.posed && Instant::now() >= self.next_draw {
                self.draw_volumes();
            }
            self.dwelt(Instant::now());
            self.watch(Instant::now());
            self.report(&mut client)?;
            self.tells_pulls(&mut client)?;
            let spent = u64::try_from(clock(ClockId::ThreadCPUTime).as_nanos()).unwrap_or(u64::MAX);
            self.shared.cpu.store(spent, Ordering::Relaxed);
        }
    }

    /// When the document is to be laid out again, if it changed, or the user moved the line of a splitter:
    /// once `RELAYOUT`, a press, and an app that is to answer with a view of another size, all let it.
    fn lays_out_at(&self) -> Option<Instant> {
        let from = self.next_layout.max(self.lays_out_from);
        let is_stale = || self.shown.as_ref().is_some_and(|shown| shown.layout.is_stale(&self.kept));
        (self.changed || is_stale()).then_some(self.answers.map_or(from, |_| from.max(self.answers_by)))
    }

    /// Where the panel of the view of `client`'s app is to stand, and its size there.
    fn panel_of(&self, client: &Client) -> (Option<panel::Place>, Viewport) {
        let place = client.place();
        (place, self.spot().map_or_else(|| self.sizes.at(place), |spot| spot.size))
    }

    /// Where it is to be, if it is the shell's own menu.
    fn spot(&self) -> Option<Spot> {
        self.moves.or(self.menu.as_ref().map(|(_, spot)| *spot))
    }

    /// The size that the app is still to be told, once it has a view.
    fn owes(&self, client: &Client) -> Option<Viewport> {
        Some(self.panel_of(client).1).filter(|&size| client.drawing().is_some() && size != self.told_size)
    }

    /// Tells the app its panel's size at `now`, if it was not told that and there is room to, and
    /// takes in that it answered. Before a view shows, the line in its place goes to the panel of that
    /// size at once.
    fn resize(&mut self, client: &mut Client, now: Instant) -> Result<(), &'static str> {
        if self.shown.is_none() && (self.place, self.size) != self.panel_of(client) {
            (self.place, self.size) = self.panel_of(client);
            self.hand_over(false);
        }
        if now >= self.answers_by
            && let Some(size) = self.owes(client)
            && let Some(sequence) = client.resize(size).map_err(|e| ended(&e))?
        {
            (self.told_size, self.answers, self.answers_by) = (size, Some(sequence), now + ANSWERS);
        }
        self.answers.take_if(|sequence| client.acknowledged() >= *sequence);
        Ok(())
    }

    /// Takes what the app sent, up to `RECEIVES` changes of what is drawn: poses
    /// of the volumes' boxes, which are drawn later, until a document, whose
    /// volumes are taken at once, and which is laid out later. A value the user gave that
    /// the app answered with no change is drawn as it was at once.
    ///
    /// Volumes are taken again at each document, never coalesced, so that poses that come between two documents move
    /// the boxes of the first.
    fn receive(&mut self, client: &mut Client) -> Result<(), &'static str> {
        let mut pictured = false;
        for _ in 0..RECEIVES {
            match client.try_recv().map_err(|e| ended(&e))? {
                None => break,
                Some(Received::Document) => {
                    self.volumes.changed(client.documents());
                    self.kept.received(client.documents());
                    self.shared.unsettled.store(close(client).is_some(), Ordering::Relaxed);
                    let world = client.world();
                    let files: BTreeSet<_> = world.iter().flat_map(|world| world.bodies()).flatten().copied().collect();
                    // It comes to no end while it only follows.
                    let last = world.as_ref().and_then(|world| world.seen.as_ref()?.way.last());
                    let end = last.filter(|(_, time)| !time.is_zero()).and_then(|&(to, _)| to);
                    if end != self.goes.0 {
                        self.goes = (end, false);
                    }
                    if world.as_ref().is_some_and(|world| world.pulled) {
                        self.shared.pulls().get_or_insert_default();
                    } else {
                        *self.shared.pulls() = None;
                    }
                    let things = self.stands.named(world);
                    self.shows_things(things);
                    let named = named(client);
                    // For the log. Each counts once.
                    let each: BTreeSet<_> = named.iter().map(|of| (of.digest, of.width, of.height)).collect();
                    let pixels = each.iter().map(|&(_, width, height)| u64::from(width) * u64::from(height)).sum();
                    self.has_room(each.len() + files.len(), pixels, 0);
                    self.pictures.retain(|picture| named.contains(&picture.of));
                    (self.changed, self.behind) = (true, true);
                    break;
                }
                Some(Received::Poses { volume, poses }) => {
                    self.volumes.pose(volume, &poses);
                    self.posed = true;
                }
                Some(Received::Rest(volume)) => {
                    self.volumes.rest(volume);
                    self.posed = true;
                }
                Some(Received::Say { call, voice, text }) => {
                    let until = Instant::now() + SAYS_BY;
                    let what = Utterance { app: (&*self.app).into(), voice, text };
                    let says = Says { what, until, speech: Err(Unsaid::NotTried), call: Some(call), begun: false };
                    // The newer cuts the older.
                    if let Some(last) = self.says.replace(says) {
                        if !last.begun {
                            let said = last.speech.map(|speech| speech.said().unwrap_or(speaker::Said::Cut));
                            log_said(&mut self.says_log, self.panel, said);
                        }
                        if let Some(call) = last.call {
                            client.said(call, speaker::Said::Cut).map_err(|e| ended(&e))?;
                        }
                    }
                }
                Some(Received::Keep { call, voice, text }) => {
                    if self.keeps.is_some() {
                        // An app of ours has one at a time.
                        client.kept(call, speaker::Kept::No).map_err(|e| ended(&e))?;
                        continue;
                    }
                    let what = Utterance { app: (&*self.app).into(), voice, text };
                    self.keeps = Some(Keeps { what, until: Instant::now() + SAYS_BY, keep: None, call });
                }
                Some(Received::Over { call }) => match &mut self.says {
                    Some(says) if says.begun => says.call = Some(call),
                    _ => client.said(call, speaker::Said::Cut).map_err(|e| ended(&e))?,
                },
                Some(Received::Picture { picture, bytes }) => pictured |= self.keep(client, picture, bytes),
                Some(Received::File { name, bytes }) => {
                    let things = self.stands.came(name, &bytes);
                    self.shows_things(things);
                }
                Some(Received::NoRoom(name)) => {
                    if !mem::replace(&mut self.ahead_overfull, true) {
                        let mib = AHEAD_BYTES >> 20;
                        eprintln!("{}: its world names more ahead than {AHEAD_FILES} files or {mib} MiB", self.app);
                    }
                    let things = self.stands.no_room(name);
                    self.shows_things(things);
                }
            }
        }
        if !self.changed {
            self.settle(client, None);
            if pictured {
                self.shows_on_screen();
            }
            if self.draw() || pictured && self.shown.is_some() {
                self.hand_over(false);
            }
        }
        Ok(())
    }

    /// Has the app's text said once its view shows and is before the user. Tells it that the sound of that
    /// began, and once it is over, if it asked and doesn't know. The log has the first of these.
    fn spoke(&mut self, client: &mut Client) -> Result<(), &'static str> {
        let Some(says) = &mut self.says else { return Ok(()) };
        let now = Instant::now();
        if says.speech.is_err() {
            let may = if self.may.speak { Ok(()) } else { Err(Unsaid::NotAllowed) };
            let shows = may.and(self.shown.as_ref().ok_or(Unsaid::NotAhead));
            says.speech = shows.and_then(|_| self.voice.say(self.panel, &says.what, now));
        }
        let said = match &says.speech {
            Ok(speech) => speech.said().map(Ok),
            Err(Unsaid::NotAhead | Unsaid::NoSpeaker) if now < says.until => None,
            Err(unsaid) => Some(Err(*unsaid)),
        };
        let said = said.filter(|&said| said != Ok(speaker::Said::Begun) || !says.begun);
        let Some((said, call)) = said.and_then(|said| Some((said, says.call.take()?))) else { return Ok(()) };
        if !mem::replace(&mut says.begun, true) {
            log_said(&mut self.says_log, self.panel, said);
        }
        if said != Ok(speaker::Said::Begun) {
            self.says = None;
        }
        client.said(call, said.unwrap_or(speaker::Said::Refused)).map_err(|e| ended(&e))
    }

    /// Has the app's text kept, whether or not it is before the user, and tells it once that is so, or can't be,
    /// which the log has, too.
    fn kept(&mut self, client: &mut Client) -> Result<(), &'static str> {
        let Some(keeps) = &mut self.keeps else { return Ok(()) };
        if keeps.keep.is_none() && self.may.speak {
            keeps.keep = self.voice.keep(&keeps.what);
        }
        let kept = match &keeps.keep {
            Some(keep) => keep.kept().map(Ok),
            None if !self.may.speak => Some(Err(Unsaid::NotAllowed)),
            None => (Instant::now() >= keeps.until).then_some(Err(Unsaid::NoSpeaker)),
        };
        let Some(kept) = kept else { return Ok(()) };
        let call = keeps.call;
        self.keeps = None;
        log_kept(&mut self.says_log, self.panel, kept);
        client.kept(call, kept.unwrap_or(speaker::Kept::No)).map_err(|e| ended(&e))
    }

    /// Gives the frames what stands in the world, with the view on a screen there as laid out last. What stood there
    /// is freed only once they can go on.
    fn shows_things(&mut self, mut things: Option<Things>) {
        let screen = self.on_screen.as_ref().filter(|screen| screen.is_on(&self.stands));
        // One on another screen is laid out with the panel, though the document may be the same.
        self.changed |= screen.is_none() && self.stands.screen().is_some();
        if let Some(things) = &mut things {
            things.small = screen.map(|screen| screen.small.clone());
            things.pictures = self.on_things();
        } else {
            *self.shared.rests() = None;
        }
        let last = mem::replace(&mut *self.shared.world(), things);
        drop(last);
    }

    /// Gives them the view on a screen as last drawn, and the pictures that came for others, for the next of them.
    fn shows_on_screen(&self) {
        if let Some(things) = &mut *self.shared.world() {
            things.small = self.on_screen.as_ref().map(|screen| screen.small.clone());
            things.pictures = self.on_things();
        }
    }

    /// The pictures that fill things' screens, and those that are still to come.
    fn on_things(&self) -> Arc<[Fills]> {
        let fills = self.stands.pictures().map(|(node, screen, of)| {
            let picture = self.pictures.iter().find(|picture| picture.of == of).cloned();
            Fills { node, screen: screen.into(), picture }
        });
        fills.collect()
    }

    /// Drops what is kept that the app of `client` has answered, whose document has this new `layout`, if it isn't the
    /// one that shows. If the user speaks in a field that asks for something else now, or has gone, that ends, and the
    /// marker says so.
    fn settle(&mut self, client: &Client, layout: Option<&Layout>) {
        let listened = self.kept.listens();
        let shown = self.shown.as_ref().map(|shown| &shown.layout);
        let written = shown.and_then(|shown| self.kept.written(shown));
        self.kept.settle(client.documents());
        let is = layout.or(shown).and_then(|layout| self.kept.written(layout));
        if let Some(((_, was), (_, is))) = written.zip(is)
            && was.text != is.text
        {
            // The app changed it: another word may be where the user pressed.
            self.put = None;
            if was.from_selected() != is.from_selected() {
                self.kept.unmark();
            }
        }
        if listened && !self.kept.listens() {
            self.speaks = None;
            let now = Instant::now();
            self.drops_held(now);
            self.voice.says(Why::FieldChanged, now);
        }
    }

    /// Whether it has room for so many `files`, with pictures of so many `pixels`, and so many bytes
    /// `unread`. If not, the log says so once: an app's author has nothing else to find by why one doesn't
    /// show.
    fn has_room(&mut self, files: usize, pixels: u64, unread: u64) -> bool {
        let over = [
            (files as u64, VIEW_FILES.into(), "files"),
            (pixels, VIEW_PIXELS, "pixels of pictures"),
            (unread, UNREAD, "bytes of pictures not read yet"),
        ];
        let over = over.into_iter().find(|(all, room, _)| all > room);
        if let Some((all, room, what)) = over
            && !mem::replace(&mut self.overfull, true)
        {
            eprintln!("{}: it has {all} {what}, and a view has room for {room}", self.app);
        }
        over.is_none()
    }

    /// Keeps `file`, of the picture `of`, if the document of `client` still names that, and there is
    /// room: an app may take back a file it sent, and send others. The conduit goes by the size that the
    /// document names first with a hash, and this by the file's own. Whether it did.
    fn keep(&mut self, client: &Client, of: PictureRef, file: Bytes) -> bool {
        let Some(picture) = Picture::new(of, file) else { return false };
        if !named(client).contains(&picture.of) || self.pictures.iter().any(|kept| kept.of == picture.of) {
            return false;
        }
        let all = || self.pictures.iter().map(|kept| &**kept).chain([&picture]);
        let (pixels, unread) = (all().map(Picture::pixels).sum(), all().map(Picture::unread).sum());
        let keeps = self.has_room(all().count(), pixels, unread);
        if keeps {
            self.pictures.push(Arc::new(picture));
        }
        keeps
    }

    /// Lays out the document `client` has, if any, draws it and hands it over; the `inputs`
    /// given meanwhile are taken first, as the user saw the view before. A layout never
    /// starts a dwell: one under way goes on only if the focus stayed and the same target is
    /// under the gaze.
    fn lay_out(&mut self, client: &mut Client, inputs: &Inputs) -> Result<(), &'static str> {
        self.changed = false;
        let (Some(document), Some(drawing)) = (client.documents().document(), client.drawing()) else { return Ok(()) };
        let ((place, size), spot) = (self.panel_of(client), self.spot());
        self.kept.stands_within(spot.and_then(|spot| spot.room));
        self.moves = None;
        let layout = Layout::kept(document, size, &self.kept);
        let layout = if place.is_some_and(panel::Place::is_clear) { layout.clear() } else { layout };
        let layout = if place == Some(panel::Place::Bottom) { layout.toasts_at_top() } else { layout };
        let layout = if self.menu.is_some() { layout.over(MENU_ON) } else { layout };
        self.input(client, inputs.take()?, Instant::now())?;
        if let Some(((_, at), spot)) = self.menu.as_mut().zip(spot) {
            *at = spot;
        }
        self.goes(place, size);
        let (focus, gazed) = (self.kept.focus(), self.gazed());
        self.settle(client, Some(&layout));
        self.kept.look_at(gazed);
        let view = layout.draw(&mut self.kept);
        if self.shown.as_ref().is_some_and(|last| last.drawing.document != drawing.document) {
            self.places.clear();
        }
        self.shown = Some(Laid { layout, drawing, view });
        self.behind = false;
        self.draw();
        self.on_screen = OnScreen::of(self.on_screen.take(), client, &self.stands);
        self.shows_on_screen();
        if self.kept.focus() != focus || self.gazed() != gazed {
            self.dwell = None;
        }
        self.tells();
        self.hand_over(false);
        Ok(())
    }

    /// Takes `inputs`, given by `now`: does what each key asks of the view as last drawn,
    /// and dwells on each target the gaze comes on. The last drawing is handed over. An app
    /// is told where the focus is before what is pressed there.
    fn input(
        &mut self,
        client: &mut Client,
        inputs: impl IntoIterator<Item = Input>,
        now: Instant,
    ) -> Result<(), &'static str> {
        let mut drawn = self.lets_go(client, now)?;
        for input in inputs {
            let holds = self.holds_until.is_some();
            let ends = matches!(input, Input::Key { key: Key::Escape, faced, .. } if self.is_for_here(faced));
            if holds && ends && self.menu.is_none() {
                // With the words that were still to come.
                self.drops_held(now);
            } else if holds && input.is_press() || self.is_to_wait(&input) {
                self.holds(input, now);
                continue;
            }
            drawn |= self.act(client, input, false, now)?;
        }
        self.keep_listening(now);
        self.tells();
        if self.draw() || drawn {
            self.hand_over(false);
        }
        Ok(())
    }

    /// Does what this `input` asks by `now`, a key that was `accepted` as one for here before it waited, or
    /// not: whether the view is drawn again.
    fn act(&mut self, client: &mut Client, input: Input, accepted: bool, now: Instant) -> Result<bool, &'static str> {
        if let Some(clip) = input.at().and_then(|at| self.clip_at(at)) {
            return Ok(self.act_on(clip, input));
        }
        let mut drawn = false;
        if input.at().is_some() || input.is_press() {
            drawn |= self.clips.take_if(|clips| !clips.are_for_text()).is_some();
        }
        match input {
            Input::Gaze(gaze) => drawn |= self.look(gaze, now),
            Input::PutBack | Input::Seen(false) => {
                self.kept.put_back();
                drawn |= self.draw();
            }
            Input::Seen(true) => {}
            Input::Key { key, faced, .. } if accepted || self.is_for_here(faced) => {
                // There is a keyboard after all.
                drawn |= self.pad.take().is_some();
                // Before any other key the field does so itself.
                if matches!(key, Key::Copy | Key::Cut) {
                    self.keep_heard(now);
                }
                let elsewhere = !faced && key != Key::Escape;
                let clipboard = self.clipboard.clone();
                drawn |=
                    self.does(client, now, elsewhere, |Laid { layout, view, .. }, kept| match (key, clipboard) {
                        (Key::Copy, Some(clipboard)) => {
                            clipboard.copy(layout.copied(kept)?.into());
                            None
                        }
                        (Key::Cut, Some(clipboard)) => {
                            clipboard.copy(layout.copied(kept)?.into());
                            layout.key(view, kept, Key::Delete)
                        }
                        (Key::Paste, Some(clipboard)) => {
                            layout.paste(view, kept, || clipboard.paste());
                            None
                        }
                        _ => layout.key(view, kept, key),
                    })?;
            }
            Input::Key { key, repeat, .. } => drawn |= self.loses(key == Key::Escape, repeat),
            Input::Speak { language, faced } if self.is_for_here(faced) => {
                drawn |= self.pad.take().is_some();
                self.speak(language, now);
                self.taken();
                drawn |= self.draw();
            }
            Input::Speak { .. } => drawn |= self.loses(false, false),
            Input::Select { at, .. } if self.deaf.is_some_and(|until| at < until) => self.taken(),
            Input::Select { aim, keymap, at, holds } => {
                drawn |= self.look(Some(aim), now);
                self.dwell = None;
                if self.press_pad(client, aim, at, now)? {
                    return Ok(true);
                }
                let (on, typed_in, pointer) = (self.gazed(), self.typed_in(), self.pointer);
                let is_on_way = self.kept.is_on_way();
                self.pressed = on.is_some();
                // One too many for a pill that is gone does nothing.
                let was_last = self.ends.take().is_some() && !on.is_some_and(|on| matches!(on.part, Part::Scroll(_)));
                // Nor do those right after the one that brought a text's end, however many.
                let late = self.past.take().filter(|&(was, last)| at < last + DEAF && is_near(was, aim.gaze));
                self.past = late.map(|(was, _)| (was, at));
                let is_over = was_last || late.is_some();
                let taken = on.filter(|&on| !is_over && self.takes(on, at));
                let pill = taken.filter(|&on| !self.is_page(on)).and_then(|on| {
                    let mut targets = self.shown.as_ref()?.view.targets().iter();
                    Some((on, targets.find(|(target, _)| *target == on)?.1?))
                });
                // One that they are in already is picked anew.
                if taken.is_some() && taken == self.kept.focus() {
                    self.pick(now);
                }
                let is_at = taken.and_then(|on| self.stands(on));
                // One that has moved since the user opened it, or its text in it, has another word there.
                let stays = |put: &Put| put.opened.is_none_or(|was| is_at == Some(was) && self.kept.shows_at_rest());
                let edge = self.shown.as_ref().and_then(|shown| shown.view.edge(aim.gaze));
                // One past an edge has the text go on, and so is alone, however soon the next comes.
                let is_past = |gaze| self.shown.as_ref().is_some_and(|shown| shown.view.is_past(gaze));
                let first = self.put.take().filter(|put| {
                    let is_inside = ![put.gaze, aim.gaze].into_iter().any(is_past);
                    put.is_first_of(aim, at) && typed_in == taken && stays(put) && is_inside
                });
                // The word is that of the first press, as the head may shake.
                let caret_to = match &first {
                    Some(put) => put.opened.map(|_| put.gaze),
                    None => Some(aim.gaze),
                };
                // What is open would close, were it not for a pill of its own that the press is on.
                if taken.is_some() || !is_over && !on.is_some_and(|on| self.kept.holds(on)) {
                    drawn |= self.does(client, now, false, |Laid { layout, view, .. }, kept| {
                        if pointer && taken.is_some() {
                            kept.points();
                        }
                        if holds {
                            return layout.select_word(view, kept, taken?, aim.gaze);
                        }
                        if let Some(at) = caret_to.filter(|_| taken.is_some() && taken == kept.focus()) {
                            layout.caret_to(view, kept, at);
                        }
                        let beside = if on.is_none() { layout.beside(view, kept, aim.gaze) } else { None };
                        let asks = layout.select(view, kept, taken).or(beside);
                        if first.is_some() {
                            layout.mark(kept);
                        }
                        asks
                    })?;
                    // Of a text on its way another word is there by the second.
                    if taken.is_some() && self.typed_in() == taken && !is_on_way && !holds {
                        self.put = Some(Put { gaze: aim.gaze, at, opened: is_at.filter(|_| typed_in != taken) });
                    }
                    // As they clear a field, or come to one that they cleared.
                    let comes = taken.is_some_and(|on| on.part == Part::Clear) || self.typed_in() != typed_in;
                    if holds || first.is_some() || comes && self.field().is_some_and(|field| field.undoes) {
                        self.shared.touched.store(true, Ordering::Relaxed);
                    }
                    self.shared.went_down.fetch_or(self.kept.pressed().is_some(), Ordering::Relaxed);
                    // One that this took goes as far as the look does from here.
                    self.line_follows();
                    if edge == Some(Way::Down) {
                        drawn |= self.draw();
                        self.past = self.has_parts().then_some((aim.gaze, at));
                    }
                    if let Some((Target { node, part: Part::Scroll(way) }, [[left, top], [right, bottom]])) = pill
                        && !self.kept.more(node, way)
                    {
                        let [x, _] = aim.gaze;
                        self.ends = Some([[left.max(x - STAYS_ON), top], [right.min(x + STAYS_ON), bottom]]);
                    }
                } else {
                    self.taken();
                }
                // The keys stay as they are while it is the same field.
                if self.pad.is_none() || keymap.is_none() || self.typed_in() != typed_in {
                    let was = self.pad.take();
                    // In the menu for a password that shows too, for the keys to be the same.
                    let (opened, digits) = (keymap.zip(self.typed_on()), self.menu.is_some() || self.is_secret());
                    self.pad = opened.map(|(keymap, line)| Pad::new(keymap, line, self.size, self.speaks_in(), digits));
                    drawn |= was.is_some() || self.pad.is_some();
                    self.draw();
                }
            }
            Input::Scroll(gaze, by) => {
                drawn |= self.look(Some(gaze.into()), now);
                // What is under the pointer then takes no focus as it holds still.
                (self.dwell, self.put) = (None, None);
                if let Some(shown) = &self.shown {
                    shown.view.scroll(&mut self.kept, gaze, by);
                }
                drawn |= self.draw();
            }
            Input::Swipe { gaze, way, pressed } => {
                // One that waits may be on something to press.
                let is_pull = !pressed || !self.pressed && self.held.is_empty();
                self.put = None;
                if let Some(Laid { layout, view, .. }) = self.shown.as_ref().filter(|_| is_pull) {
                    layout.swipe(view, &mut self.kept, gaze, way);
                }
                drawn |= self.draw();
            }
            Input::Swiped { gaze, swipe } => {
                drawn |=
                    self.does(client, now, false, |Laid { layout, view, .. }, _| layout.swiped(view, gaze, swipe))?;
            }
            Input::Behind(at) => {
                if let Some(screen) = &mut self.on_screen {
                    screen.look(at);
                }
            }
            Input::PressBehind => {
                let pressed = self.on_screen.as_mut().and_then(|screen| screen.press(now));
                self.shared.went_down.fetch_or(pressed.is_some(), Ordering::Relaxed);
                // What was typed goes before it.
                if let Some((event, drawing)) = pressed
                    && self.report(client)?
                {
                    match client.try_send(event, drawing) {
                        Ok(_) | Err(Error::Stale) => {}
                        Err(e) => return Err(ended(&e)),
                    }
                }
                if self.on_screen.as_mut().is_some_and(OnScreen::draws) {
                    self.shows_on_screen();
                    self.wakes();
                }
            }
            Input::Edit => {
                self.put = None;
                let edit = self.shared.edits().pop_front();
                if let Some((target, written)) = edit
                    && self.typed_in() == Some(target)
                    && let Some(Laid { layout, .. }) = &self.shown
                {
                    match written {
                        Some((was, written)) => layout.write(&mut self.kept, &was, &written),
                        None => self.kept.set_typing(false),
                    }
                }
                self.taken();
                drawn |= self.draw();
            }
            Input::Offer { target, pastes } => {
                if let Some((field, (at, _))) = self.field().zip(self.bar())
                    && field.target == target
                {
                    self.clips = Clips::new(field, pastes, at);
                    self.draw();
                    drawn = true;
                }
            }
            Input::StopTyping => drawn |= self.stop_typing(now),
            Input::SayLost(lost) => {
                self.says_lost = lost;
                // Until it shows, a notice is all there is.
                drawn |= self.shown.is_some();
            }
            Input::HideFocus(hides) => self.kept.hide_focus(hides),
            Input::Asked(times) => {
                self.asked = times;
                // Only of what it was told all of: one with no room for that is asked again at
                // the next close.
                if times > 0 && self.report(client)? {
                    self.ask(client)?;
                }
                drawn |= self.shown.is_some();
            }
            Input::Sizes(sizes, named) => {
                self.changed |= sizes.at(client.place()) != self.sizes.at(client.place());
                drawn |= self.place.is_some() && self.named != named;
                (self.sizes, self.named) = (sizes, named);
            }
            Input::Stands(at) => {
                self.moves = Some(at);
                self.changed = true;
            }
            Input::System(system) if self.has_system => self.kept.shows_system(system),
            Input::System(_) => {}
        }
        Ok(drawn)
    }

    /// Does what this `input` asks on that `clip`, and nothing under it: whether the view is drawn again.
    fn act_on(&mut self, clip: Clip, input: Input) -> bool {
        let mut drawn = false;
        match input {
            Input::Select { at, .. } if self.deaf.is_none_or(|until| at >= until) => {
                self.shared.pressed().push_back(clip);
                self.shared.went_down.store(true, Ordering::Relaxed);
                // One press too many would be on another that is there by then. But once a word is selected, Select all
                // changes none of them, though a long text may have them make way, and Copy may come at once.
                if clip != Clip::All || !self.clips.as_ref().is_some_and(Clips::are_for_text) {
                    self.deaf = Some(at + DEAF);
                }
                match clip {
                    Clip::Undo | Clip::Cut | Clip::Paste => {
                        self.clips = None;
                        self.draw();
                        drawn = true;
                    }
                    // It may be all that there is to paste.
                    Clip::Copy => self.shared.touched.store(true, Ordering::Relaxed),
                    Clip::All => {}
                }
                self.taken();
            }
            Input::Select { .. } | Input::Swiped { .. } => self.taken(),
            _ => {}
        }
        drawn
    }

    /// Whether this `input` is to wait: it takes the user out of the field where they speak, or sends that, and
    /// not all that they said is in it yet.
    ///
    /// Or in the menu it is Enter where they type, and what shows is not its last page. It would be dropped, as another
    /// field may be in that place by then; but those of the menu have ids of their own.
    fn is_to_wait(&self, input: &Input) -> bool {
        let unfinished = self.kept.listens() && self.speaks.as_ref().is_some_and(Dictation::is_unfinished);
        let leaves = |key| self.shown.as_ref().is_some_and(|Laid { layout, .. }| layout.leaves(&self.kept, key));
        if self.menu.is_some() {
            let sends = |key| key == Key::Enter && self.kept.typing() && leaves(key);
            return self.behind
                && match *input {
                    Input::Key { key, faced, .. } => self.is_for_here(faced) && sends(key),
                    Input::Select { aim, .. } => {
                        matches!(self.aimed(aim), Aimed::Pad(Some(Does::Types(key))) if sends(key))
                    }
                    _ => false,
                };
        }
        unfinished
            && match *input {
                Input::Key { key, faced, .. } => self.is_for_here(faced) && leaves(key),
                Input::Select { at, .. } if self.deaf.is_some_and(|until| at < until) => false,
                Input::Select { aim, at, .. } => match self.aimed(aim) {
                    // Done, which keeps what was said.
                    Aimed::Pad(Some(Does::Types(Key::Escape))) => true,
                    Aimed::Pad(does) => matches!(does, Some(Does::Types(key)) if leaves(key)),
                    Aimed::View(on) => {
                        // What they clear they stay in.
                        let stays = |on: Target| {
                            let focus = self.kept.focus();
                            Some(on) == focus || on.part == Part::Clear && focus.is_some_and(|at| at.node == on.node)
                        };
                        on.is_some_and(|on| !stays(on) && self.takes(on, at))
                    }
                },
                Input::StopTyping => true,
                _ => false,
            }
    }

    /// Has this `input` wait, the first until `HOLDS` after `now` at most. The microphone closes at once, and
    /// only the last text is still to come. More than `HOLDS_MOST` presses are dropped.
    ///
    /// A press waits that would take the user out of the field, or send it. Once the last text is in, or after `HOLDS`,
    /// it does what it was for, if that is still there, and those behind it do so in order. The shell can't tell
    /// whether anything is still to come, so it asks each time what hears, which answers at once if not. One that is
    /// for something else by then, or for which too many wait, is lost as a key is: the next are for no view. Escape
    /// drops all that waits, but in the menu, where it waits too.
    fn holds(&mut self, input: Input, now: Instant) {
        if self.held.len() >= HOLDS_MOST {
            return self.drops(&input, now);
        }
        let aimed = match input {
            Input::Select { aim, .. } => Some(self.aimed(aim)),
            // The keys behind the first go where that leads.
            Input::Key { .. } if self.held.is_empty() => Some(Aimed::View(self.kept.focus())),
            _ => None,
        };
        self.held.push_back((input, aimed));
        if self.holds_until.is_none() {
            self.holds_until = self.shown.as_ref().map(|shown| (now + HOLDS, shown.drawing));
            self.speaks.iter().for_each(Dictation::finish);
        }
    }

    /// Does what those that wait ask, once all that the user said is in the field, or the menu is laid out; or if it
    /// isn't by `now` for too long, with the words that show. One that would be for something else now does nothing,
    /// and so do those behind it, and the keys after them; in the menu also one that may be. Whether the view is drawn
    /// again.
    fn lets_go(&mut self, client: &mut Client, now: Instant) -> Result<bool, &'static str> {
        let Some((until, drawn_in)) = self.holds_until else { return Ok(false) };
        let unfinished = self.kept.listens() && self.speaks.as_ref().is_some_and(Dictation::is_unfinished);
        if (unfinished || self.menu.is_some() && self.behind) && now < until {
            return Ok(false);
        }
        let field = self.kept.focus();
        let mut drawn = false;
        while let Some((input, aimed)) = self.held.pop_front() {
            let now_for = match input {
                Input::Select { aim, .. } => self.aimed(aim),
                _ => Aimed::View(self.kept.focus()),
            };
            let on = if let Aimed::View(on) = now_for { on } else { self.kept.focus() };
            let is_another = self.menu.is_some() && on.is_some_and(|on| {
                // The field has an id of its own, and all else goes by its place.
                let is_same = Some(on) == field && client.generation(on.node, drawn_in).is_some();
                !is_same && client.may_be_another(on.node, drawn_in)
            });
            if is_another || aimed.as_ref().is_some_and(|aimed| *aimed != now_for) {
                self.drops(&input, now);
                self.drops_held(now);
            } else {
                let looks = matches!(input, Input::Select { .. }).then_some(self.aim);
                drawn |= self.act(client, input, aimed.is_some(), now)?;
                if let Some(looks) = looks {
                    // The user looks elsewhere since they pressed, and came on nothing by this.
                    drawn |= self.look(looks, now);
                    self.dwell = None;
                }
            }
        }
        // Only now, for no microphone to open in a field that one of them only comes by.
        self.holds_until = None;
        self.loses_after();
        Ok(drawn)
    }

    /// What a press with this `aim` is for, as all shows now.
    fn aimed(&self, aim: Aim) -> Aimed {
        match self.pad.as_ref().filter(|pad| pad.holds(aim)) {
            Some(pad) => Aimed::Pad(pad.does_at(aim)),
            None if self.clip_at(aim.gaze).is_some() => Aimed::View(None),
            None => Aimed::View(self.shown.as_ref().and_then(|shown| shown.view.target(aim.gaze))),
        }
    }

    /// Whether the select, made `at` a time, was of `target` as far as the user saw: a pill comes and goes, but
    /// not the page that peeks there.
    fn takes(&self, target: Target, at: Instant) -> bool {
        self.is_page(target) || self.pills.takes(target, at)
    }

    fn is_page(&self, target: Target) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.view.is_page(target))
    }

    /// Takes it that this `input` was for nothing; but where the user left, they type no more.
    fn drops(&mut self, input: &Input, now: Instant) {
        if matches!(input, Input::StopTyping) {
            self.stop_typing(now);
            self.dropped = false;
        } else {
            self.dropped |= !matches!(input, Input::Key { repeat: true, .. });
            self.taken();
        }
    }

    /// Does so with those that wait by `now`.
    fn drops_held(&mut self, now: Instant) {
        self.holds_until = None;
        for (input, _) in mem::take(&mut self.held) {
            self.drops(&input, now);
        }
        self.loses_after();
    }

    /// Once none waits: if one was for nothing, what follows it, typed or said, would go in the wrong field.
    fn loses_after(&mut self) {
        if mem::take(&mut self.dropped) {
            self.lost = true;
            self.kept.unpick();
        }
    }

    /// Takes it that the user types elsewhere from `now` on, and keeps the words that show. Whether the view
    /// is drawn again.
    fn stop_typing(&mut self, now: Instant) -> bool {
        self.keep_heard(now);
        self.kept.set_typing(false);
        self.lost = false;
        self.tells();
        self.draw()
    }

    /// Takes it that a press, or a `repeat` of one, was for nothing here, and so the next ones are for
    /// no view, unless it `ends` that. Whether the view is drawn again.
    fn loses(&mut self, ends: bool, repeat: bool) -> bool {
        self.lost = !ends && (self.lost || !repeat);
        if !repeat {
            // In a field that has gone.
            self.kept.set_typing(false);
        }
        self.taken();
        self.draw()
    }

    /// Has the user heard from `now` on in the field with the focus, in this `language`, or mutes it if they
    /// are already, or if nothing hears: they may mean either, and the next process is not to take it for less.
    /// English mutes any language, as the marker says of Ctrl+Space.
    fn speak(&mut self, language: Language, now: Instant) {
        let mutes = self.is_picked() && [Language::ENGLISH, self.voice.language()].contains(&language);
        // One that is to close and has not still looks open to them.
        let closes = mutes && self.speaks.as_ref().is_some_and(Dictation::finish_again);
        let listens = closes || mutes && self.voice.may_listen();
        if !self.voice.can_hear() {
            self.voice.mute(true);
            self.voice.says(Why::Muted, now);
        } else if !self.takes_speech() {
            self.voice.says(if self.is_secret() { Why::Password } else { Why::NoField }, now);
        } else {
            if !listens {
                self.voice.speak_in(language);
            }
            if listens {
                self.voice.mute(true);
            }
            // Before it is unmuted, which so is why the microphone opens.
            self.pick(now);
            self.voice.mute(listens);
            self.keep_listening(now);
        }
        // The marker shows.
        self.wakes();
    }

    /// Takes it that the user picked what has the focus, if it is a field, which so is to listen. Where
    /// nothing hears by then it is not to later either: that would come as a surprise.
    fn pick(&mut self, now: Instant) {
        // The last dictation may be over by now, and is not to be mistaken for the next.
        self.heard(now);
        let Some(Laid { layout, .. }) = self.shown.as_ref().filter(|_| self.voice.can_hear()) else {
            return self.kept.unpick();
        };
        if layout.pick(&mut self.kept) {
            self.voice.pick(self.panel);
        }
    }

    /// Whether the user is in a field here that they picked, and picked none on another panel since.
    fn is_picked(&self) -> bool {
        self.kept.is_picked() && self.voice.picked_on(self.panel)
    }

    /// Whether the field that the user picked is to listen. The microphone opens by this alone: in the field
    /// that they picked last, of all views, for as long as they are there (`Typing::picked` in `panels` says
    /// until when) and the same process hears, and once no press waits. It is not for a password, the user sees
    /// the marker, and they have not muted it. If a dictation breaks off, or the field is full, they are to pick it
    /// anew.
    fn is_to_listen(&self) -> bool {
        self.holds_until.is_none() && self.may_listen()
    }

    /// The same, but for the presses that wait.
    fn may_listen(&self) -> bool {
        self.is_picked() && self.voice.may_listen() && self.takes_speech()
    }

    /// Whether the user types here or is heard, or is once no press waits: the keys are for this view.
    fn is_at_work(&self) -> bool {
        self.kept.is_at_work() || self.holds_until.is_some() && self.may_listen()
    }

    /// Has the user heard by `now` in the field they picked, for as long as they are there and it may
    /// listen, in the language they chose.
    ///
    /// The keys are for the field as if they typed there. Another key ends the sentence there, and what is said next
    /// goes after that key.
    fn keep_listening(&mut self, now: Instant) {
        let writes = |dictation: &Dictation| dictation.is_done() && self.kept.listens() && self.kept.is_picked();
        if self.speaks.as_ref().is_some_and(writes) {
            return;
        }
        if !self.is_picked() || self.speaks.is_some() && !self.kept.listens() {
            self.kept.unpick();
        }
        let listens = self.is_to_listen();
        match &mut self.speaks {
            Some(_) if !self.kept.is_picked() => {
                if self.kept.listens() {
                    self.keep_heard(now);
                    self.kept.stop_listening();
                }
                self.speaks = None;
            }
            Some(dictation) if listens => {
                let language = self.voice.language();
                if self.kept.parts() || dictation.language != language {
                    dictation.next(language);
                }
                return;
            }
            // Out of sight it ends by itself.
            Some(dictation) if self.voice.is_muted() => dictation.finish(),
            None if listens && !self.changed => {
                let Some(Laid { layout, view, .. }) = &self.shown else { return };
                self.speaks = self.voice.listen(self.pad.is_none(), now);
                if self.speaks.is_none() {
                    return;
                }
                layout.listen(view, &mut self.kept);
            }
            _ => return,
        }
        self.wakes();
    }

    /// Shows by `now` what the user was heard to say in the field that listens, or puts it in there, once a
    /// sentence is over, and keeps it listening. With a document yet to be laid out it waits, as the field
    /// may be another in that.
    fn heard(&mut self, now: Instant) {
        let heard = self.speaks.as_ref().filter(|_| !self.changed).map(Dictation::words);
        self.kept.knows_names((self.voice.language() == Language::ENGLISH).then_some(words::is_name));
        for words in heard.unwrap_or_default() {
            // What was said before the press leaves the caret where that put it.
            if matches!(words, Words::SoFar(_) | Words::Sentence(Some(_))) && !self.kept.awaits() {
                self.put = None;
            }
            match words {
                Words::SoFar(words) => _ = self.kept.hears(words.as_str()),
                Words::Sentence(text) => {
                    let text = text.as_ref().map_or("", |text| text.as_str());
                    self.said(now, |layout, kept| layout.said(kept, text));
                }
                Words::Next => self.kept.parted(),
                Words::Over { broke } => {
                    self.keep_heard(now);
                    self.kept.stop_listening();
                    self.speaks = None;
                    if broke {
                        self.kept.unpick();
                    }
                }
            }
        }
        self.keep_listening(now);
        self.tells();
        if self.draw() {
            self.hand_over(false);
        }
    }

    /// Has the field take what the user said by `now`. If that was cut, it listens no more, and the marker
    /// says why.
    fn said(&mut self, now: Instant, says: impl FnOnce(&Layout, &mut Kept) -> Said) {
        let Some(Laid { layout, .. }) = &self.shown else { return };
        if says(layout, &mut self.kept) == Said::Cut {
            self.kept.unpick();
            self.voice.says(Why::Full, now);
        }
    }

    /// Puts in the words heard so far, if the user speaks, before what comes after them by `now`.
    fn keep_heard(&mut self, now: Instant) {
        self.said(now, |layout, kept| layout.keep_heard(kept));
    }

    /// Takes where the user looks, their `aim`, if they do, by `now`, and dwells on the target that
    /// comes on. Whether the view is drawn again, without what stays only while it is looked at.
    ///
    /// Resting `DWELL` on a target that shows, a button or a list's row, counted from when the thread takes it, the
    /// gaze moves the focus there, but not out of an open menu, and it never presses: the glasses' select does. What is
    /// looked at shows already, so nothing scrolls under the gaze for the focus. The focus is moved in
    /// [`dwelt`](Viewer::dwelt), which says what a window's pointer doesn't do.
    ///
    /// Whichever moved the focus last wins: the gaze moves it only once it comes on a target anew, and a dwell under
    /// way ends as the focus moves, by a key or the document, or a layout puts another target under the gaze. So a gaze
    /// held still never takes the focus: not back from a key, not as the view scrolls under it, and not from where a
    /// layout puts it.
    fn look(&mut self, aim: Option<Aim>, now: Instant) -> bool {
        let gazed = self.gazed();
        self.ends
            .take_if(|[from, to]| aim.is_some_and(|aim| (0..2).any(|n| !(from[n]..=to[n]).contains(&aim.gaze[n]))));
        self.aim = aim;
        self.looked |= aim.is_some();
        let on = self.gazed();
        if on != gazed {
            self.dwell = on.map(|on| (on, now + DWELL));
        }
        let ringed = self.pad.as_mut().is_some_and(|pad| pad.look(aim));
        self.line_follows();
        self.draw() || ringed
    }

    /// Has the line of a splitter in hand go with where the user looks, if they look on the panel: without
    /// the head's tremble, by which it could go to and fro.
    fn line_follows(&mut self) {
        if let (Some(aim), Some(Laid { layout, .. })) = (self.aim, &self.shown) {
            layout.line_follows(&mut self.kept, aim.steady);
        }
    }

    /// Presses by `now` the key on the screen that the user looked `at` some time at, if they looked
    /// at such keys: whether they did.
    fn press_pad(&mut self, client: &mut Client, aim: Aim, at: Instant, now: Instant) -> Result<bool, &'static str> {
        let Some(pad) = self.pad.as_mut().filter(|pad| pad.holds(aim)) else { return Ok(false) };
        let typed = pad.press(aim, at, &self.voice);
        for typed in &typed {
            match *typed {
                Typed::Speak(language) => self.speak(language, now),
                // Done ends the typing as Escape does, but keeps the words that show.
                Typed::Key { key: Key::Escape, .. } => self.keep_heard(now),
                Typed::Key { .. } | Typed::Menu | Typed::Sound(_) => {}
            }
        }
        self.does(client, now, false, |Laid { layout, view, .. }, kept| {
            let mut asks = None;
            for typed in typed {
                if let Typed::Key { key, .. } = typed {
                    asks = layout.key(view, kept, key).or(asks);
                }
            }
            asks
        })?;
        // The key is down for `HELD`, which nothing waits for.
        self.comes_up = Some(now + HELD);
        self.deaf = (!self.kept.typing()).then_some(at + DEAF);
        Ok(true)
    }

    /// Whether the user can speak in the field with the focus, as last drawn. In the shell's own menu they can't: a
    /// password that shows there is in a field like any other.
    fn takes_speech(&self) -> bool {
        self.menu.is_none()
            && self.shown.as_ref().is_some_and(|Laid { layout, view, .. }| layout.takes_speech(view, &self.kept))
    }

    /// The language that they can do so in now, if something hears.
    fn speaks_in(&self) -> Option<Language> {
        Some(self.voice.language()).filter(|_| self.voice.can_hear() && self.takes_speech())
    }

    /// Whether what has the focus is a field for a password.
    fn is_secret(&self) -> bool {
        self.shown.as_ref().zip(self.kept.focus()).is_some_and(|(Laid { layout, .. }, on)| layout.is_password(on))
    }

    /// The field that the user is typing in, if it is still there.
    fn typed_in(&self) -> Option<Target> {
        self.kept.focus().filter(|_| self.kept.typing() && self.takes_keys())
    }

    /// Where `target` shows, if it does.
    fn stands(&self, target: Target) -> Option<Rect> {
        self.shown.as_ref()?.view.targets().iter().find(|(on, _)| *on == target)?.1
    }

    /// The same, for a keyboard of the system's. The menu has none: nothing that is typed there is for another program.
    fn field(&self) -> Option<Field> {
        let target = self.typed_in().filter(|_| self.menu.is_none())?;
        let (holds, written) = self.kept.written(&self.shown.as_ref()?.layout)?;
        Some(Field { panel: self.panel, target, holds, written, undoes: self.undoes() })
    }

    /// Where that shows, if it does: of one of many lines, around the line that the caret is on.
    fn typed_on(&self) -> Option<Rect> {
        let (view, field) = (&self.shown.as_ref()?.view, self.typed_in()?);
        let [[left, top], [right, bottom]] = self.stands(field)?;
        let [[_, from], [_, to]] = view.caret()?;
        Some([[left, top.max(from - FIELD)], [right, bottom.min(to + FIELD)]])
    }

    /// Whether Undo would take anything back.
    fn undoes(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.layout.undoes(&shown.view, &self.kept))
    }

    /// Keeps the keys on the screen up with the view as last drawn, and with what is typed; or
    /// takes them away once the user types no more, or the field has gone, by surprise: a press on
    /// its way to a key is not for what was under it. Whether what is on them changed.
    fn keep_pad(&mut self) -> bool {
        if self.typed_in().is_none() {
            if self.pad.take().is_some() && self.kept.typing() {
                self.deaf = Some(Instant::now() + DEAF);
            }
            return false;
        }
        let line = self.typed_on();
        let (language, undoes) = (self.speaks_in(), self.undoes());
        let Some((pad, shown)) = self.pad.as_mut().zip(self.shown.as_ref()) else { return false };
        // The words that the keys complete are no names or passwords.
        let typed = self.kept.around_caret(&shown.layout).filter(|_| self.menu.is_none());
        pad.fits(self.size, line);
        pad.keep_up(&shown.view, line, typed, undoes, language, self.speaks.as_ref().map(Dictation::wave))
    }

    /// Where what they can do by the field shows: in place of the app's bar, over which it stands out if that is low,
    /// or else along the panel's lower edge, or its upper, wherever it isn't over the line that they are on. And
    /// whether it is the bar's.
    fn bar(&self) -> Option<(Rect, bool)> {
        let ([[_, from], [_, to]], [wide, high]) = (self.typed_on()?, pixels(self.size));
        let along = |top| [[0.0, top], [wide, top + BAR]];
        let bar = self.shown.as_ref()?.view.bar();
        let bar = bar.map(|[[left, top], to]| ([[left, top.min(to[1] - BAR)], to], true));
        let places = [bar, Some((along(high - BAR), false)), Some((along(0.0), false))];
        places.into_iter().flatten().find(|([[_, top], [_, bottom]], _)| *bottom <= from || *top >= to)
    }

    /// Keeps that up with the field and the view as last drawn, in place of the app's bar: whether what shows changed.
    fn keep_clips(&mut self) -> bool {
        let Some(clips) = self.clips.take() else {
            self.kept.leave_out_bar(false);
            return false;
        };
        let was = (clips.all.clone(), clips.at);
        let (field, place) = (self.field(), self.bar());
        self.clips = field.zip(place).and_then(|(field, (at, _))| clips.goes_on(field, at));
        self.kept.leave_out_bar(self.clips.is_some() && place.is_some_and(|(_, is_bars)| is_bars));
        self.clips.as_ref().is_none_or(|clips| clips.all != was.0 || clips.at != was.1)
    }

    /// Whether a key is for this view, by whether it is the one ahead.
    fn is_for_here(&self, faced: bool) -> bool {
        !self.lost && self.takes_keys() && (faced || self.is_at_work())
    }

    /// Whether there is anything here for a key: the view shows, and what the user is typing in, if
    /// they are, is still there.
    fn takes_keys(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| !shown.layout.field_gone(&self.kept))
    }

    /// Takes it that a key or a select was taken, once whose the next are is known.
    fn taken(&self) {
        self.tells();
        self.shared.waiting.fetch_sub(1, Ordering::Release);
    }

    /// Tells the shell whether the user is typing or heard in the view, in which field, and whether the next keys are
    /// for none: one that waits is woken to say so.
    fn tells(&self) {
        *self.shared.field() = self.field();
        self.shared.typing.store(self.is_at_work(), Ordering::Relaxed);
        if self.shared.lost.swap(self.lost, Ordering::Relaxed) != self.lost {
            self.wakes();
        }
    }

    /// Does what the user `asks` by `now` of the view as last drawn, which gives what to send, and
    /// draws it again if that changed it: whether it did. A field that it moves the focus to is picked. If
    /// that ends typing with the head `elsewhere`, the next keys are for no view.
    fn does(
        &mut self,
        client: &mut Client,
        now: Instant,
        elsewhere: bool,
        asks: impl FnOnce(&Laid, &mut Kept) -> Option<UiEvent>,
    ) -> Result<bool, &'static str> {
        let (focus, gazed) = (self.kept.focus(), self.gazed());
        // What was pressed before is let go.
        self.kept.release();
        self.put = None;
        let event = self.shown.as_ref().and_then(|shown| asks(shown, &mut self.kept));
        if self.kept.pressed().is_some() {
            let up = now + HELD;
            self.comes_up = Some(up);
            if now >= self.lays_out_from {
                self.lays_out_from = up;
            }
        }
        if self.kept.focus() != focus {
            self.pick(now);
        }
        self.keep_listening(now);
        self.lost = elsewhere && !self.is_at_work();
        self.taken();
        if let Some((target, shown)) = self.kept.asks_system().zip(self.shown.as_ref())
            && let Some(&(_, Some([from, to]))) = shown.view.targets().iter().find(|(at, _)| *at == target)
        {
            let middle = [0, 1].map(|n| (from[n] + to[n]) / 2.0);
            let has_room = shown.layout.has_room();
            *self.shared.asks_menu() = Some((self.stand().left_of(self.size, middle), has_room));
            self.wakes();
        }
        let told = self.report(client)?;
        // Dropped if there was no room for all before it: a name is not to be submitted
        // without its end.
        if let Some(event) = event.filter(|_| told) {
            self.send(client, event)?;
        }
        let drawn = self.draw();
        // What that moved, the focus or what is under the gaze, stays so until the gaze
        // comes on a target anew.
        if self.kept.focus() != focus || self.gazed() != gazed {
            self.dwell = None;
        }
        Ok(drawn)
    }

    /// Moves the focus to the target the gaze is on, once it rested there for `DWELL` by
    /// `now`, and hands the view over drawn so; a pointer moves it neither into a field
    /// nor out of one.
    fn dwelt(&mut self, now: Instant) {
        if let Some((on, at)) = self.dwell
            && now >= at
        {
            self.dwell = None;
            let field = |at| self.shown.as_ref().is_some_and(|shown| shown.layout.is_field(at));
            if !self.pointer || !(field(on) || self.kept.focus().is_some_and(field)) {
                let was = self.kept.focus();
                self.kept.rest_on(on);
                if self.pointer && self.kept.focus() != was {
                    self.kept.points();
                }
            }
            if self.draw() {
                self.hand_over(false);
            }
        }
    }

    /// Has the pills of the scrolls that the user is at by `now` come, and those of the others go after a
    /// while, and hands the view over so.
    fn watch(&mut self, now: Instant) {
        let Some(Laid { layout, view, .. }) = self.shown.as_ref().filter(|_| self.looked) else { return };
        let scrolls = view.levels().iter().flat_map(|level| &level.pills).map(|pill| pill.scroll).collect();
        let attended = layout.attended(view, &self.kept, self.looks_at());
        if self.pills.watch(scrolls, &attended, self.kept.scrolled_by_key(), now) {
            self.hand_over(false);
        }
    }

    /// Lets go of what was pressed, once it was down for `HELD` by `now`, and hands the view over
    /// drawn so.
    fn come_up(&mut self, now: Instant) {
        if let Some(screen) = self.on_screen.as_mut().filter(|screen| screen.comes_up.is_some_and(|at| now >= at)) {
            screen.come_up();
            if screen.draws() {
                self.shows_on_screen();
                self.wakes();
            }
        }
        if self.comes_up.take_if(|at| now >= *at).is_some() {
            self.kept.release();
            let came_up = self.pad.as_mut().is_some_and(Pad::release);
            if self.draw() || came_up {
                self.hand_over(false);
            }
        }
    }

    /// Draws what scrolls, or a text, where it is by now, if it is on its way, at most once in `REDRAW`.
    fn slide(&mut self) {
        if self.kept.is_on_way() && Instant::now() >= self.next_draw {
            let [since, takes] = self.slides;
            let gone = clock(ClockId::Monotonic).saturating_sub(since).div_duration_f32(takes).min(1.0);
            // It slows down towards the end.
            self.kept.glides((1.0 - gone).powi(3));
            let gazed = self.gazed();
            if self.draw() {
                self.hand_over(false);
            }
            // What only comes by under the gaze is not dwelt on.
            if self.gazed() != gazed {
                self.dwell = None;
            }
        }
    }

    /// Where the user looks on the view, if they do, and not at what is over it here.
    fn looks_at(&self) -> Option<[f32; 2]> {
        let aim = self.aim.filter(|&aim| !self.pad.as_ref().is_some_and(|pad| pad.holds(aim)))?;
        self.clip_at(aim.gaze).is_none().then_some(aim.gaze)
    }

    /// Which of what they can do by the field is there, if any.
    fn clip_at(&self, at: [f32; 2]) -> Option<Clip> {
        self.clips.as_ref()?.pressed(at)
    }

    /// The target there, in the view as last drawn.
    fn gazed(&self) -> Option<Target> {
        self.shown.as_ref()?.view.target(self.looks_at()?)
    }

    /// Draws the view again if what is kept of it changed: whether it did, or the keys on the screen. It is
    /// flat under those, and so drawn once more if they go with what it shows now.
    fn draw(&mut self) -> bool {
        let mut drawn = false;
        // The menu's sign has no focus while the user is elsewhere.
        if self.menu.as_ref().is_some_and(|(menu, _)| !menu.is_open()) && self.aim.is_none() {
            self.kept.focus_on(None);
        }
        loop {
            drawn |= self.keep_pad() | self.keep_clips();
            self.kept.look_at(self.gazed());
            let edge = self.looks_at().and_then(|at| self.shown.as_ref()?.view.edge(at));
            self.kept.look_past(edge);
            self.kept.flatten(self.pad.is_some());
            let Some(shown) = &mut self.shown else { return drawn };
            if !self.kept.changed() {
                return drawn;
            }
            shown.view = shown.layout.draw(&mut self.kept);
            drawn = true;
        }
    }

    /// Whether anything else shows in the field that they type in, as a search's × does at the end of its text.
    fn has_parts(&self) -> bool {
        let (Some(field), Some(shown)) = (self.typed_in(), &self.shown) else { return false };
        shown.view.targets().iter().any(|(on, shows)| on.node == field.node && *on != field && shows.is_some())
    }

    /// Where its world is to be in the end, once it is there and until the app is told.
    fn is_there(&self) -> Option<Pose> {
        let (to, is_told) = self.goes;
        to.filter(|_| !is_told && *self.shared.rests() == to)
    }

    /// Tells the app what it is to know of its world and of what is kept, and was not told. Whether it was
    /// told all that comes before a press.
    ///
    /// Where the focus is, which items of a long collection show and what was typed are told again until they are sent,
    /// and so is a value a press gave, but only until the document changes. A press that only activates is dropped if
    /// there is no room for it after those ([`does`](Viewer::does)), as are one that a patch since made stale and keys
    /// left when the view is replaced.
    fn report(&mut self, client: &mut Client) -> Result<bool, &'static str> {
        if let Some(to) = self.is_there()
            && client.arrived(to).map_err(|e| ended(&e))?
        {
            self.goes.1 = true;
        }
        while let Some(event) = self.kept.report() {
            // Nothing pressed goes by what shows of a collection.
            let may_wait = matches!(event, UiEvent::Scrolled { .. });
            if !self.send(client, event)? {
                return Ok(may_wait);
            }
        }
        Ok(true)
    }

    /// Tells the app how the user pulls at its world, after all that they pressed before: a press that is a pull too
    /// is for what they saw, whatever the app does once they let go.
    fn tells_pulls(&mut self, client: &mut Client) -> Result<(), &'static str> {
        if let Some(Pulls { waits, due, .. }) = &mut *self.shared.pulls() {
            while *due > 0
                && let Some(&pull) = waits.front()
                && client.pulled(pull).map_err(|e| ended(&e))?
            {
                waits.pop_front();
                *due -= 1;
            }
        }
        Ok(())
    }

    /// Sends `client`'s app `event`, bound to the drawing its target came from, if the
    /// conduit has room; one that a patch since made stale is dropped. Whether it went.
    fn send(&mut self, client: &mut Client, event: UiEvent) -> Result<bool, &'static str> {
        let Some(shown) = &self.shown else { return Ok(false) };
        match client.try_send(event.clone(), shown.drawing) {
            Ok(Some(sequence)) => {
                self.sent.get_or_insert((sequence, Instant::now()));
                if panels::opens_main_menu(&event) {
                    let had_place = mem::take(&mut self.had_place) || shown.view.system().is_some();
                    self.lacks = self.lacks.or_else(|| (!had_place).then(Instant::now));
                }
                self.kept.sent(&event, sequence, &shown.layout);
                Ok(true)
            }
            Ok(None) | Err(Error::Stale) => Ok(false),
            Err(e) => Err(ended(&e)),
        }
    }

    /// When the shell's own sign is to be there, whatever the app shows, unless it answers and has a place for it.
    fn sign_at(&self) -> Option<Instant> {
        let since = [self.sent.map(|(_, at)| at), self.lacks];
        since.into_iter().flatten().min().map(|since| since + HANGS)
    }

    /// Asks the app to close, if it still has something to settle and there is room to.
    fn ask(&mut self, client: &mut Client) -> Result<(), &'static str> {
        if let (Some(close), Some(drawing)) = (close(client), client.drawing()) {
            match client.try_send(close, drawing) {
                Ok(_) | Err(Error::Stale) => {}
                Err(e) => return Err(ended(&e)),
            }
        }
        Ok(())
    }

    /// Where its panel stands in the ring. A window has every one stand as any other, and shifts what it
    /// shows instead.
    fn stand(&self) -> Stand {
        match self.menu {
            Some((_, spot)) => spot.stand,
            None => Stand::new(self.panel, self.place.filter(|_| !self.pointer)),
        }
    }

    /// The view is to be drawn for a panel of this `size` at `place`: it glides there from where it is.
    fn goes(&mut self, place: Option<panel::Place>, size: Viewport) {
        let (was, now) = (self.stand(), clock(ClockId::Monotonic));
        (self.place, self.size) = (place, size);
        let off = was.off(self.stand());
        if off != [0.0; 2] && self.shown.is_some() {
            for (went, off) in self.glides.iter_mut().zip(off) {
                *went = Went { from: off + went.away(now), since: now };
            }
        }
    }

    /// Hands over the view as last drawn, `ended` if it did, its volumes drawn on it; or the
    /// line in its place, if it was not drawn yet.
    ///
    /// A view that stands elsewhere has its app's name above it only while there is another view, or once it ended.
    fn hand_over(&mut self, ended: bool) {
        self.pad.take_if(|_| ended);
        let drawn = self.volumes_drawn();
        let (cut, place) = (self.left_out(&drawn), self.stand());
        let shown = match &self.shown {
            Some(Laid { view, layout, .. }) => {
                let status = status(ended, self.asked, self.says_lost, cut);
                let app = Some(&*self.app).filter(|_| self.place.is_none() || self.named || ended);
                let chrome = chrome(app, status, self.place.map(|place| (place, self.size)));
                let mut levels = levels(place, self.size, view, &chrome);
                for (level, of) in levels.iter_mut().zip(view.levels()) {
                    let is_text = |on: Option<Target>| on.is_some_and(|on| layout.is_field(on));
                    level.presses = of.presses().map(|(rect, on)| (rect, is_text(on))).collect();
                }
                for (pill, shows, _) in levels.iter_mut().flat_map(|level| &mut level.pills) {
                    *shows = self.pills.shows(pill.scroll);
                }
                let now = clock(ClockId::Monotonic);
                self.places = go(&mut levels, view.levels(), &self.places, now);
                for (place, picture) in levels.iter_mut().flat_map(|level| &mut level.pictures) {
                    *picture = self.pictures.iter().find(|picture| picture.of == place.of).cloned();
                }
                if ended {
                    // A spinner that turns would say that the app works.
                    levels.iter_mut().for_each(|level| level.moving.clear());
                }
                levels.extend(self.pad.as_mut().map(|pad| pad.level(place, now)));
                levels.extend(self.clips.as_ref().map(|clips| clips.level(place, self.size)));
                levels.iter_mut().for_each(|level| level.glides = self.glides);
                let room = match self.menu {
                    Some((_, spot)) => Some(spot).filter(|spot| spot.room.is_some()),
                    None => view.room().map(|room| {
                        let tab = view.system();
                        Spot { stand: place, size: self.size, room: Some(room), tab }
                    }),
                };
                // All of the room is the menu's, also where nothing stands in it, and so is its tab while that shows.
                if let Some(((menu, spot), first)) = self.menu.as_ref().zip(levels.first_mut()) {
                    let tab = spot.tab.filter(|_| !menu.is_alone());
                    let all = spot.room.into_iter().chain(tab).map(|rect| (rect, layout.height));
                    first.surfaces.splice(0..0, all);
                }
                Shown {
                    levels: levels.into(),
                    boxes: drawn.boxes.into(),
                    place: self.place,
                    holds_line: self.kept.holds_line(),
                    goes_back: !ended && layout.goes_back(view, &self.kept),
                    closes: !ended && layout.closes(&self.kept),
                    has_main_menu: !ended && self.has_system && view.has_main_menu(),
                    room: room.filter(|_| !ended),
                }
            }
            None => Shown { place: self.place, ..waits(place, self.size, &self.app, ended) },
        };
        (self.cut, self.posed, self.next_draw) = (cut, false, Instant::now() + REDRAW);
        if let Some(takes) = self.kept.sets_out() {
            self.slides = [clock(ClockId::Monotonic), takes];
        }
        let last = mem::replace(&mut *lock(&self.shared), Handover { shown, ended });
        // Freed once the lock is not held.
        drop(last);
        self.wakes();
    }

    /// Draws the volumes again, of their latest poses, and hands them over with
    /// the levels handed over last; or, once whether the chrome says content was
    /// left out changed, with the view and its chrome drawn again.
    ///
    /// So a pose replaces only the boxes, unless that changes, as when one is posed out of its volume.
    fn draw_volumes(&mut self) {
        let drawn = self.volumes_drawn();
        if self.left_out(&drawn) != self.cut {
            return self.hand_over(false);
        }
        (self.posed, self.next_draw) = (false, Instant::now() + REDRAW);
        let boxes: Arc<[Cuboid]> = drawn.boxes.into();
        let last = mem::replace(&mut lock(&self.shared).shown.boxes, boxes);
        // Freed once the lock is not held.
        drop(last);
        self.wakes();
    }

    /// Wakes a shell that waits, once there is something new to show or to be told of.
    fn wakes(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    /// The boxes of the volumes that show in the view as last drawn, on its panel.
    fn volumes_drawn(&self) -> spatial::Drawn {
        let shown = self.shown.as_ref().map_or(&[][..], |shown| shown.view.volumes());
        let covered = |rect| self.pad.as_ref().is_some_and(|pad| pad.covers(rect));
        let shown: Vec<_> = shown.iter().copied().filter(|&(_, rect)| !covered(rect)).collect();
        self.volumes.draw(&shown, &scene::panel(self.stand(), self.size))
    }

    /// Whether content was left out of the view as last drawn, with the boxes of
    /// its volumes `drawn`.
    fn left_out(&self, drawn: &spatial::Drawn) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.view.cut() || drawn.cut)
    }
}

/// The pictures that the document of `client` names.
fn named(client: &Client) -> Vec<PictureRef> {
    client.documents().document().map(|document| PictureRef::all_in(&document.root)).unwrap_or_default()
}

/// What asks the app of `client` to close, if its document says that it has something to settle.
fn close(client: &Client) -> Option<UiEvent> {
    let root = &client.documents().document()?.root;
    let close = root.interaction.commands.iter().find(|command| command.enabled && command.id.as_str() == CLOSE)?;
    Some(UiEvent::Invoke { node: root.id, command: close.id.clone(), pressed: None })
}

fn lock(shared: &Shared) -> MutexGuard<'_, Handover> {
    shared.handover.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `panel`, of this `size`, shows of a `view`, placed in the world, with its `chrome` on its
/// first level.
fn levels(panel: Stand, size: Viewport, view: &View, chrome: &[Quad]) -> Vec<Level> {
    let mut levels: Vec<_> = view.levels().iter().map(|level| Level::new(panel, size, level)).collect();
    if let Some(first) = levels.first_mut() {
        first.ink.extend(placed(panel, size, chrome));
    }
    levels
}

/// What there is to say of a view, if anything, in the order of these: that it `ended`, why
/// being for the log; how often its app was `asked` to close; that the keys are `lost`; that
/// content was left out of it, `cut`.
fn status(ended: bool, asked: usize, lost: bool, cut: bool) -> Option<&'static str> {
    let [lost, cut] = [(lost, LOST), (cut, "content left out")].map(|(is, says)| is.then_some(says));
    ended.then_some("stopped").or(closing(asked)).or(lost).or(cut)
}

/// What a view says of its app having been `asked` so often to close, if it was.
fn closing(asked: usize) -> Option<&'static str> {
    CLOSING.get(asked.checked_sub(1)?).copied()
}

/// What `panel`, of this `size`, shows with no view drawn: a line of `text` alone, quiet, on its
/// plate, in the panel's middle across and `CLEAR` above it; `CHROME_QUADS` at most.
pub fn notice(panel: Stand, size: Viewport, text: &str) -> Shown {
    let [width, height] = pixels(size);
    let left = (width - panels::measure(text) * NOTICE) / 2.0;
    let top = height / 2.0 - CLEAR - panels::LINE_HEIGHT * NOTICE;
    let [below, right] = [top + panels::LINE_HEIGHT * NOTICE, width - left];
    let plate = plate([[left, top], [right, below]]);
    let text = panels::quads(text, NOTICE, [left, top], Role::Muted.color());
    let line: Vec<_> = plate.into_iter().chain(text).take(CHROME_QUADS).collect();
    let level = Level { ink: placed(panel, size, &line), ..Level::empty(panel, size) };
    Shown { levels: [level].into(), ..Shown::default() }
}

/// What `panel`, of this `size`, shows in place of the view of `app`: that it is starting, or that
/// it `ended`.
fn waits(panel: Stand, size: Viewport, app: &str, ended: bool) -> Shown {
    let how = if ended { "stopped before it showed anything" } else { "is starting…" };
    notice(panel, size, &format!("{app} {how}"))
}

/// The chrome of a panel, in its pixels, on its plate: the name of its `app`, if any, quiet, then
/// its `status`, if any, which is not; `CHROME_QUADS` at most. It is above the panel, or for one that
/// `stands` elsewhere, of that size, on the upper edge of what is there, or on the lower one at the bottom, in the
/// middle.
///
/// The name is as the system named the app, never as the app says.
fn chrome(app: Option<&str>, status: Option<&str>, stands: Option<(panel::Place, Viewport)>) -> Vec<Quad> {
    let status = match (app, status) {
        (None, None) => return Vec::new(),
        (Some(_), Some(status)) => format!(" · {status}"),
        (_, status) => status.unwrap_or_default().into(),
    };
    let app = app.unwrap_or_default();
    let [name, says] = [app, &status].map(|text| panels::measure(text) * CHROME);
    let height = panels::LINE_HEIGHT * CHROME;
    let [left, top] = stands.map_or([PLATE[0], -ABOVE], |(place, size)| {
        let [wide, high] = pixels(size);
        let edge = match place {
            panel::Place::Side => -panels::MARGIN,
            panel::Place::Top => 0.0,
            panel::Place::Bottom => high,
        };
        [(wide - name - says) / 2.0, edge - height / 2.0]
    });
    let after = left + name;
    let plate = plate([[left, top], [after + says, top + height]]);
    let app = panels::quads(app, CHROME, [left, top], Role::Muted.color());
    let status = panels::quads(&status, CHROME, [after, top], Role::Text.color());
    plate.into_iter().chain(app).chain(status).take(CHROME_QUADS).collect()
}

/// The plate of a text that takes up `rect`, to be read whatever is behind it.
fn plate([[left, top], [right, bottom]]: Rect) -> [Quad; 6] {
    let [aside, above] = PLATE;
    panels::plate([[left - aside, top - above], [right + aside, bottom + above]], PLATE_RADIUS, Role::Panel.color())
}

/// What ended a view, in a few words.
fn ended(e: &Error) -> &'static str {
    match e {
        Error::Closed => "closed",
        Error::Conduit(_) => "the conduit failed",
        Error::Decode(_) => "a message that does not decode",
        Error::Encode(_) => "a message that does not encode",
        Error::Protocol(_) | Error::Stale => "out of S4's rules",
        Error::Failed(_) => "the app failed",
        Error::TooLarge { .. } => "too large",
        Error::Session(_) | Error::Effect | Error::Turns | Error::App(_) | Error::System(_) => "failed",
    }
}

#[cfg(test)]
pub(crate) mod tests;
