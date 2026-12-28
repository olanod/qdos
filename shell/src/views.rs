//! The apps' views, in S4 over their conduits to the shell, each on a panel of the
//! ring: the first app's ahead, the next ones' on the panels after it. A new
//! conduit from an app replaces its view, on its panel. An app with no panel free
//! takes one whose view ended, or else gets none: its conduit is closed. Above
//! each view is chrome: the app's name, as the system named it, never as the app
//! says, and how its view is if not plainly shown. A view at the side has that on its
//! upper edge, and the name only while there is another view, or once it ended. Until an
//! app's first document is laid out, its panel has only a line that says it is starting, or
//! that it stopped before it showed anything. A panel with no view shows nothing; with no
//! view at all, the first says that nothing is open.
//!
//! Each view has a thread of its own, apart from the frames, so that an app that
//! sends much costs its own thread alone. It waits on the app's conduit, takes in
//! what the app sends, and lays the document out again once it changed, at most
//! once in `RELAYOUT`, and always of its latest document. A layout took up to about
//! 65 ms on the A733 when last measured, before widgets had surfaces, which are more
//! to lay out. The thread draws the layout, adds the chrome, places it all on the
//! view's panel, and hands the levels over; each frame shows the newest each view
//! handed over.
//!
//! The thread keeps the view's volumes too (`spatial`), moved by the app's pose
//! flows, and takes them again at each document the app sends, never coalesced, so
//! that poses that come between two documents move the boxes of the first. It draws the
//! boxes whenever it draws the view, and again when poses arrive, at most once in
//! `REDRAW`. A pose replaces only the boxes; the quads are redrawn only when the
//! chrome's "content left out" changes, as when a box is posed out of its volume.
//! Each thread tells the CPU time it took too.
//!
//! The keys for a view go to its thread, and `panels` says what each does in the view as
//! last drawn (`Layout::key`): it moves the focus, for the view to be drawn again, the
//! focused target outlined, and handed over, or presses what the focus is on. What
//! comes of it is sent to the app, bound to the drawing its target came from, if the
//! conduit has room. Where the focus is, which items of a long collection show and what was
//! typed are told again until they are sent, and so is a value a press gave, but only until
//! the document changes. A press that only activates is dropped if there is no room for it after
//! those, as are one that a patch since made stale and keys left when the view is replaced.
//! Keys typed while a layout is made are taken before it is shown, as the user saw the view.
//!
//! The gaze, where the head looks on the panel ahead, if glasses track it, goes to its
//! view's thread too, once it moved a few pixels, came or left; while too many inputs
//! wait, it is told later. Resting `DWELL` on a target that shows, a button or a list's
//! row, counted from when the thread takes it, it moves the focus there, but not out of an
//! open menu, and it never presses: the glasses' select does, the target at the point
//! looked at as it was read, if any; out of an open menu it only closes that, and while the
//! head isn't tracked it does nothing. What is looked at shows already, so nothing scrolls
//! under the gaze for the focus. Whichever moved the focus last wins: the gaze moves it only
//! once it comes on a target anew, and a dwell under way ends as the focus moves, by a key
//! or the document, or a layout puts another target under the gaze. So a gaze held still
//! never takes the focus: not back from a key, not as the view scrolls under it, and not
//! from where a layout puts it. A window's pointer that stands for the gaze moves the focus
//! neither into a field nor out of one (`Views::for_window`).
//!
//! While the user types in a view (`Typing::on` in `panels` says from when until when), the
//! keys go to it, not to the one ahead. `Views` says which that is, in the order the user did
//! things: the last given a key or a select, until its thread took them all and says that
//! they are not typing. Only the thread knows whether a key, as Enter, ended that, so each
//! key says whether its view was the one ahead, and a view that was not takes it only while
//! the user types there. So no view gets a key that was not for it, but a key may be lost: any
//! that the user presses with the head turned to another view before the last took all it was
//! given, unless they are typing there; one for which there is no room, as may be a select; one
//! that comes before its view's first layout; one that is typed on once its field has gone; and
//! one that no view is there for, as one ended or has yet to come.
//!
//! What follows a key that is lost, as a password after a Tab, would go in the wrong field. So
//! from then on the keys are for no view, until a select, or an Escape, which does only that.
//! And so they are after any key but Escape that ends typing in a view that is not the one
//! ahead, as the user may go on for either. The loss of a key's repeat does not count, as of a
//! held arrow while the head turns: who holds a key looks before typing on. While it is so, the
//! view the head is on says it, if it shows, and to press Escape.
//!
//! A field that the user picks listens (`Viewer::keep_listening`), and the keys are for it as if they
//! typed there. Its view's thread holds the dictation (`voice`), shows the words so far, and puts in each
//! sentence as one. Another key ends the sentence there, and what is said next goes after that key. A
//! press that would take the user out of the field, or send it, waits (`Viewer::is_to_wait`): the
//! microphone closes, and once the last text is in, or after `HOLDS`, the press does what it was for, if
//! that is still there, and those behind it do so in order. The shell can't tell whether anything is still
//! to come, so it asks each time what hears, which answers at once if not. One that is for something
//! else by then, or for which too many wait, is lost as a key is: the next are for no view. Escape drops all
//! that waits.
//!
//! If the glasses' select began the typing and there is no keyboard, keys on the screen show
//! too (`pad`), by the field and in front of the view. Gaze and select are theirs while the
//! user looks at them, and one pressed goes the way of a key. The user can speak by them too; Done then
//! waits for the last words. A system with a keyboard of its own for that, as a phone, is told of the field instead
//! (`Views::field`), and what it makes of the text goes in as a whole (`Views::edit`).
//!
//! A window is not closed over what an app has yet to settle with the user, as a text that isn't
//! saved: the app declares the command `CLOSE` for as long as it has any. Then the user's first
//! close (`Views::close`) asks each such app, by that command, to settle it and end, and its view
//! says it is closing. The next asks again, and each says that one more ends it. What a view says
//! can be read only on the panel ahead. So of several apps each takes one more close with its view
//! ahead, and a close before that turns to the next instead; the last ends them all. A close within
//! `STANDS` of the one before does nothing, as by a double click. So no app ends but after what its
//! view says could be read. What the app answers changes none of this: one with a timer that is
//! always due may never be asked, but the user is warned of it all the same. A key or a select in
//! any view begins it anew, and so does an app that has something to settle only since.
//!
//! The window closes by itself (`Views::settled`) once the apps that were asked have ended, unless
//! that took `WISH`. That the user goes on in one doesn't end this wish, as the shell can't tell
//! whether they chose to save or to stay. Whether an app ended is said of its process, as it may
//! close its view and still save.
//!
//! A view whose conduit closes or fails stays as it was last drawn, if it was, and its
//! chrome says it stopped. But if the user closes a window over what its app has yet to settle, its
//! panel shows a line in its place from then on, as the thread that draws its chrome is no more.
//! How it ended is in the log, in a few words of the shell's: what an app says is never logged.
//! A panic ends the shell, as the release profile aborts; what parses and lays out what apps
//! send, `s4-conduit` and `panels`, may not panic.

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
use qdos::{Event, Reply, Request};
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
    speaker::{self, Utterance},
};

use crate::{
    clock,
    gpu::{Fills, Looked, Picture, Things},
    keymap::Keymap,
    menu::{INSIDE, Menu, TWICE, Told},
    on_screen::OnScreen,
    pad::{Does, Pad},
    pills::Pills,
    scene::{
        self, Aim, CHROME_QUADS, Level, MENU, PANELS, Place, Shown, Sizes, Spot, Stand, VIEWPORT, Went, go, pixels,
        placed,
    },
    things::Stands,
    voice::{Dictation, Keep, Marker, READS, Speech, Unsaid, Voice, Why, Words},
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
/// How far to the side of the last press on a pill one is at the same place, in these too.
const STAYS_ON: f32 = 60.0;
/// How long after the keys on the screen closed, by a press or as their field went, a press does
/// nothing: what was under them is under the gaze then.
const DEAF: Duration = Duration::from_millis(400);
/// How long a press waits for what the user said before it, and how many inputs wait behind it.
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
/// whether a select put anything down that the shell was not told of yet; and the CPU time the thread took, in
/// nanoseconds.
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
/// which panel, what it holds, and what is in it, a password too.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub panel: usize,
    pub target: Target,
    pub holds: Holds,
    pub written: Written,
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
/// speaks.
struct Says {
    what: Utterance,
    until: Instant,
    speech: Option<Speech>,
    /// The app's call that is to be answered, once there is something new to tell.
    call: Option<u64>,
    /// Whether the app knows that the sound has begun.
    begun: bool,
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
    /// if any is there. If it begins typing, keys of the layout `keymap` show on the screen, if any.
    Select { aim: Aim, keymap: Option<Keymap>, at: Instant },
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
        let viewer = Viewer { pointer, wake, clipboard, sizes, voice, may, has_system, ..viewer };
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
            Ok(Own { menu, asks, asked, view, ahead: 0, spot, over: None, inside: None, listens: None })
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
        own.menu.opens_over(over.is_some(), inside.is_some());
        (own.over, own.inside) = (over, inside.map(|shared| (shared, Instant::now())));
        self.lost = false;
        let Some(last) = self.last.take() else { return };
        for view in self.views.iter_mut().flatten().filter(|view| Arc::ptr_eq(&last, &view.shared)) {
            view.left = !view.inputs.give(Input::StopTyping);
        }
    }

    /// Gives the glasses' select to the menu if it is for that, with where the user looks on it, their `aim`, if they
    /// do: whether so. One beside it, while it is open, only closes it; but if that is in an app's main menu, the
    /// select is for what is there too, unless the menu shows alone. It cuts nothing that is said.
    pub fn select_menu(&mut self, aim: Option<Aim>, keymap: Option<Keymap>) -> bool {
        match (self.open_menu(), aim) {
            (Some(own), Some(aim)) => {
                self.lost = !own.view.give(Input::Select { aim, keymap, at: Instant::now() });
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
            own.menu.opens_over(true, false);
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

    /// Asks the `system`, which gives each request an id, for what the menu asks of it.
    pub fn asks<E>(
        &mut self,
        mut system: impl FnMut(Request) -> std::result::Result<u32, E>,
    ) -> std::result::Result<(), E> {
        let Some(own) = &mut self.menu else { return Ok(()) };
        while let Ok(request) = own.asks.try_recv() {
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
    pub fn select(&mut self, ahead: usize, aim: Aim, keymap: Option<Keymap>) {
        self.voice.hush(Instant::now());
        self.goes_on();
        let last = self.last.take();
        self.lost = false;
        for (panel, view) in self.views.iter_mut().enumerate() {
            let Some(view) = view else { continue };
            if panel == ahead && !view.ended() {
                view.left = !view.give(Input::Select { aim, keymap, at: Instant::now() });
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
    /// How what goes across in it went to where it shows, as a part of that way.
    slides: Went,
    /// Whether the last select was on something to press.
    pressed: bool,
    /// If by a pill it brought a scroll to its end, what of that pill was around it, until the user looks elsewhere on
    /// the panel: the next one there was for that pill too, and not for what is in its place now.
    ends: Option<Rect>,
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
    keeps: Option<Keeps>,
    /// Until when a press waits for all of that to be in the field, if one does; and it and those behind it,
    /// each with what it is for if it is to do nothing once that is another.
    holds_until: Option<Instant>,
    held: VecDeque<(Input, Option<Aimed>)>,
    /// Whether a press was for nothing since those wait: the keys after them are for none.
    dropped: bool,
    /// The keys on the screen, while the user types with them.
    pad: Option<Pad>,
    /// Until when a select is taken for a press of what is there no more.
    deaf: Option<Instant>,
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
            slides: Went::default(),
            pressed: false,
            ends: None,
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
            keeps: None,
            holds_until: None,
            held: VecDeque::new(),
            dropped: false,
            pad: None,
            deaf: None,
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
            cores::leave();
            self.run(socket, &inputs)
        })?;
        Ok(view)
    }

    /// Shows the app's view over its conduit `socket`, with the `inputs` given, until the
    /// view ends, and says so, or the inputs do.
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
            let (lays, up, pills) = (self.lays_out_at(), self.comes_up, self.pills.goes());
            let due = [lays, draw, dwells, up, behind, pills, again, speech, sign].into_iter().flatten().min();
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
                    self.changed = true;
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
                    let says = Says { what, until, speech: None, call: Some(call), begun: false };
                    // The newer cuts the older.
                    if let Some(call) = self.says.replace(says).and_then(|last| last.call) {
                        client.said(call, speaker::Said::Cut).map_err(|e| ended(&e))?;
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
            self.settle(client);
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
    /// began, and once it is over, if it asked and doesn't know.
    fn spoke(&mut self, client: &mut Client) -> Result<(), &'static str> {
        let Some(says) = &mut self.says else { return Ok(()) };
        let said = match &says.speech {
            Some(speech) => speech.said(),
            None if !self.may.speak => Some(speaker::Said::Refused),
            None => {
                let now = Instant::now();
                let shows = self.shown.as_ref().ok_or(Unsaid::NotYet);
                match shows.and_then(|_| self.voice.say(self.panel, &says.what, now)) {
                    Ok(speech) => {
                        says.speech = Some(speech);
                        None
                    }
                    Err(Unsaid::NotYet) if now < says.until => None,
                    Err(_) => Some(speaker::Said::Refused),
                }
            }
        };
        let said = said.filter(|&said| said != speaker::Said::Begun || !says.begun);
        let Some((said, call)) = said.and_then(|said| Some((said, says.call.take()?))) else { return Ok(()) };
        says.begun = true;
        if said != speaker::Said::Begun {
            self.says = None;
        }
        client.said(call, said).map_err(|e| ended(&e))
    }

    /// Has the app's text kept, whether or not it is before the user, and tells it once that is so, or can't be.
    fn kept(&mut self, client: &mut Client) -> Result<(), &'static str> {
        let Some(keeps) = &mut self.keeps else { return Ok(()) };
        if keeps.keep.is_none() && self.may.speak {
            keeps.keep = self.voice.keep(&keeps.what);
        }
        let kept = match &keeps.keep {
            Some(keep) => keep.kept(),
            None => (!self.may.speak || Instant::now() >= keeps.until).then_some(speaker::Kept::No),
        };
        let Some(kept) = kept else { return Ok(()) };
        let call = keeps.call;
        self.keeps = None;
        client.kept(call, kept).map_err(|e| ended(&e))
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

    /// Drops what is kept that the app of `client` has answered. If the user speaks in a field that asks
    /// for something else now, or has gone, that ends, and the marker says so.
    fn settle(&mut self, client: &Client) {
        let listened = self.kept.listens();
        self.kept.settle(client.documents());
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
        self.settle(client);
        self.kept.look_at(gazed);
        let view = layout.draw(&mut self.kept);
        if self.shown.as_ref().is_some_and(|last| last.drawing.document != drawing.document) {
            self.places.clear();
        }
        self.shown = Some(Laid { layout, drawing, view });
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
            if holds && ends {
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
        let mut drawn = false;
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
            Input::Select { aim, keymap, at } => {
                drawn |= self.look(Some(aim), now);
                self.dwell = None;
                if self.press_pad(client, aim, at, now)? {
                    return Ok(true);
                }
                let (on, typed_in) = (self.gazed(), self.typed_in());
                self.pressed = on.is_some();
                // One too many for a pill that is gone does nothing.
                let is_over = self.ends.take().is_some() && !on.is_some_and(|on| matches!(on.part, Part::Scroll(_)));
                let taken = on.filter(|&on| !is_over && self.takes(on, at));
                let pill = taken.filter(|&on| !self.is_page(on)).and_then(|on| {
                    let mut targets = self.shown.as_ref()?.view.targets().iter();
                    Some((on, targets.find(|(target, _)| *target == on)?.1?))
                });
                // One that they are in already is picked anew.
                if taken.is_some() && taken == self.kept.focus() {
                    self.pick(now);
                }
                // What is open would close, were it not for a pill of its own that the press is on.
                if taken.is_some() || !is_over && !on.is_some_and(|on| self.kept.holds(on)) {
                    drawn |= self.does(client, now, false, |Laid { layout, view, .. }, kept| {
                        let beside = if on.is_none() { layout.beside(view, kept, aim.gaze) } else { None };
                        layout.select(view, kept, taken).or(beside)
                    })?;
                    self.shared.went_down.fetch_or(self.kept.pressed().is_some(), Ordering::Relaxed);
                    // One that this took goes as far as the look does from here.
                    self.line_follows();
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
                    let opened = keymap.zip(self.typed_on());
                    self.pad = opened.map(|(keymap, line)| Pad::new(keymap, line, self.size, self.speaks_in()));
                    drawn |= was.is_some() || self.pad.is_some();
                    self.draw();
                }
            }
            Input::Scroll(gaze, by) => {
                drawn |= self.look(Some(gaze.into()), now);
                // What is under the pointer then takes no focus as it holds still.
                self.dwell = None;
                if let Some(shown) = &self.shown {
                    shown.view.scroll(&mut self.kept, gaze, by);
                }
                drawn |= self.draw();
            }
            Input::Swipe { gaze, way, pressed } => {
                // One that waits may be on something to press.
                let is_pull = !pressed || !self.pressed && self.held.is_empty();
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

    /// Whether this `input` is to wait: it takes the user out of the field where they speak, or sends that, and
    /// not all that they said is in it yet.
    fn is_to_wait(&self, input: &Input) -> bool {
        let unfinished = self.kept.listens() && self.speaks.as_ref().is_some_and(Dictation::is_unfinished);
        let leaves = |key| self.shown.as_ref().is_some_and(|Laid { layout, .. }| layout.leaves(&self.kept, key));
        unfinished
            && match *input {
                Input::Key { key, faced, .. } => self.is_for_here(faced) && leaves(key),
                Input::Select { at, .. } if self.deaf.is_some_and(|until| at < until) => false,
                Input::Select { aim, at, .. } => match self.aimed(aim) {
                    // Done, which keeps what was said.
                    Aimed::Pad(Some(Does::Types(Key::Escape))) => true,
                    Aimed::Pad(does) => matches!(does, Some(Does::Types(key)) if leaves(key)),
                    Aimed::View(on) => on.is_some_and(|on| Some(on) != self.kept.focus() && self.takes(on, at)),
                },
                Input::StopTyping => true,
                _ => false,
            }
    }

    /// Has this `input` wait, the first until `HOLDS` after `now` at most. The microphone closes at once, and
    /// only the last text is still to come. More than `HOLDS_MOST` presses are dropped.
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
            self.holds_until = Some(now + HOLDS);
            self.speaks.iter().for_each(Dictation::finish);
        }
    }

    /// Does what those that wait ask, once all that the user said is in the field; or if it isn't by `now`
    /// for too long, with the words that show. One that would be for something else now does nothing, and
    /// so do those behind it, and the keys after them. Whether the view is drawn again.
    fn lets_go(&mut self, client: &mut Client, now: Instant) -> Result<bool, &'static str> {
        let unfinished = self.kept.listens() && self.speaks.as_ref().is_some_and(Dictation::is_unfinished);
        if self.holds_until.is_none_or(|until| unfinished && now < until) {
            return Ok(false);
        }
        let mut drawn = false;
        while let Some((input, aimed)) = self.held.pop_front() {
            let now_for = match input {
                Input::Select { aim, .. } => self.aimed(aim),
                _ => Aimed::View(self.kept.focus()),
            };
            if aimed.as_ref().is_some_and(|aimed| *aimed != now_for) {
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
            let secret = |Laid { layout, .. }: &Laid| self.kept.focus().is_some_and(|on| layout.is_password(on));
            let secret = self.shown.as_ref().is_some_and(secret);
            self.voice.says(if secret { Why::Password } else { Why::NoField }, now);
        } else {
            if !listens {
                self.voice.speak_in(language);
            }
            self.voice.mute(listens);
            self.pick(now);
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
        for words in heard.unwrap_or_default() {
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
        let typed = pad.press(aim, &self.voice);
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

    /// The field that the user is typing in, if it is still there.
    fn typed_in(&self) -> Option<Target> {
        self.kept.focus().filter(|_| self.kept.typing() && self.takes_keys())
    }

    /// The same, for a keyboard of the system's. The menu has none: nothing that is typed there is for another program.
    fn field(&self) -> Option<Field> {
        let target = self.typed_in().filter(|_| self.menu.is_none())?;
        let (holds, written) = self.kept.written(&self.shown.as_ref()?.layout)?;
        Some(Field { panel: self.panel, target, holds, written })
    }

    /// Where that shows, if it does: of one of many lines, around the line that the caret is on.
    fn typed_on(&self) -> Option<Rect> {
        let (view, field) = (&self.shown.as_ref()?.view, self.typed_in()?);
        let [[left, top], [right, bottom]] = view.targets().iter().find(|&&(target, _)| target == field)?.1?;
        let [[_, from], [_, to]] = view.caret()?;
        Some([[left, top.max(from - FIELD)], [right, bottom.min(to + FIELD)]])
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
        let language = self.speaks_in();
        let Some((pad, shown)) = self.pad.as_mut().zip(self.shown.as_ref()) else { return false };
        // The words that the keys complete are no names or passwords.
        let typed = self.kept.before_caret(&shown.layout).filter(|_| self.menu.is_none());
        let undoes = shown.layout.undoes(&shown.view, &self.kept);
        pad.fits(self.size, line);
        pad.keep_up(&shown.view, line, typed, undoes, language, self.speaks.as_ref().map(Dictation::wave))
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
                self.kept.rest_on(on);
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

    /// Draws what goes across where it is by now, if it is on its way, at most once in `REDRAW`.
    fn slide(&mut self) {
        if self.kept.is_on_way() && Instant::now() >= self.next_draw {
            self.kept.glides(self.slides.away(clock(ClockId::Monotonic)));
            if self.draw() {
                self.hand_over(false);
            }
        }
    }

    /// Where the user looks on the view, if they do, and not at the keys on the screen.
    fn looks_at(&self) -> Option<[f32; 2]> {
        let aim = self.aim.filter(|&aim| !self.pad.as_ref().is_some_and(|pad| pad.holds(aim)))?;
        Some(aim.gaze)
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
            drawn |= self.keep_pad();
            self.kept.look_at(self.gazed());
            self.kept.flatten(self.pad.is_some());
            let Some(shown) = &mut self.shown else { return drawn };
            if !self.kept.changed() {
                return drawn;
            }
            shown.view = shown.layout.draw(&mut self.kept);
            drawn = true;
        }
    }

    /// Where its world is to be in the end, once it is there and until the app is told.
    fn is_there(&self) -> Option<Pose> {
        let (to, is_told) = self.goes;
        to.filter(|_| !is_told && *self.shared.rests() == to)
    }

    /// Tells the app what it is to know of its world and of what is kept, and was not told. Whether it was
    /// told all that comes before a press.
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
        if self.kept.sets_out() {
            self.slides = Went { from: 1.0, since: clock(ClockId::Monotonic) };
        }
        let last = mem::replace(&mut *lock(&self.shared), Handover { shown, ended });
        // Freed once the lock is not held.
        drop(last);
        self.wakes();
    }

    /// Draws the volumes again, of their latest poses, and hands them over with
    /// the levels handed over last; or, once whether the chrome says content was
    /// left out changed, with the view and its chrome drawn again.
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
pub(crate) mod tests {
    use super::*;
    use std::{cell::RefCell, ops::ControlFlow};

    use glasses::Quat;
    use models::{Detail, Material};
    use panels::DIP;
    use qdos::{sound, wifi};
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use s4_conduit::{
        Server,
        panel::stands,
        s4_protocol::{
            Document, MainAlign, NodeId, Route, VirtualizationSpec, WidgetInstance,
            spatial::{Transform, poses::Pose},
        },
        s4_rui::{
            self, App, Command, Cx, Effect, Field, Id, ListItem, MenuItem, NodeBuilder, Picture, ScrollAxis,
            Subscriptions, Tone, ViewContext, view,
        },
        world::{Body, arrives, goes, pulled, thing, without_floor, world},
    };
    use speech::{Heard, Line, ShellEnd, Stopped, ToVoice};

    use crate::{
        gpu::{board, cube},
        pad::{self, tests::at},
        scene::{
            Of, PAD, SIDE, Scene,
            tests::{aside, on, placed},
        },
        speaker::tests::Mouth,
        voice::tests::Ear,
    };

    /// `levels`, on a panel that asks for nothing.
    fn levels(panel: usize, app: &str, view: &View, status: Option<&str>) -> Vec<Level> {
        super::levels(panel.into(), VIEWPORT, view, &chrome(Some(app), status, None))
    }

    /// A count, a + button, and a text of `long` bytes, if any.
    #[derive(Default)]
    struct Counter {
        count: i64,
        long: usize,
    }

    impl App for Counter {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let root = view::column().text(format!("count {}", self.count)).button("+", ());
            s4_rui::View::new(if self.long > 0 { root.text("x".repeat(self.long)) } else { root })
        }

        fn update(&mut self, _add: (), _cx: &mut Cx<()>) {
            self.count += 1;
        }
    }

    /// The demo's view: a title, − and + about a count, a list of twelve, and the
    /// row selected; the count and the row also where the tests see them.
    #[derive(Clone, Default)]
    struct Demo(Arc<Mutex<(i64, u64)>>);

    #[derive(Clone)]
    enum Msg {
        Add(i64),
        Select(u64),
    }

    impl App for Demo {
        type Message = Msg;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Msg> {
            let (count, selected) = *self.0.lock().unwrap();
            let rows = (0..12).map(|row| ListItem::new(format!("row {row}"))).collect();
            s4_rui::View::new(
                view::column()
                    .text("demo")
                    .row(|row| row.button("−", Msg::Add(-1)).text(count.to_string()).button("+", Msg::Add(1)))
                    .child(view::list(rows, Msg::Select).selected(selected).build())
                    .text(format!("selected: row {selected}")),
            )
        }

        fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
            let mut state = self.0.lock().unwrap();
            match msg {
                Msg::Add(n) => state.0 += n,
                Msg::Select(row) => state.1 = row,
            }
        }
    }

    /// A button that says how often it was pressed, as the tests see it too: each
    /// press changes what the button means.
    #[derive(Clone, Default)]
    struct Presses(Arc<Mutex<u32>>);

    impl App for Presses {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new(view::column().button(format!("pressed {}", self.0.lock().unwrap()), ()))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            *self.0.lock().unwrap() += 1;
        }
    }

    /// A switch, whether it is on, and whether the app lets it be turned; and what it was
    /// turned to, each time.
    #[derive(Clone, Default)]
    struct Switch(Arc<Mutex<(bool, bool, Vec<bool>)>>);

    impl App for Switch {
        type Message = bool;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
            s4_rui::View::new(view::column().child(view::switch("on", self.0.lock().unwrap().0, |on| on)))
        }

        fn update(&mut self, on: bool, _cx: &mut Cx<bool>) {
            let (is, lets, turned) = &mut *self.0.lock().unwrap();
            turned.push(on);
            if *lets {
                *is = on;
            }
        }
    }

    /// Switches that are alike, by number, under a button that drops the first; and which were
    /// turned.
    #[derive(Clone)]
    struct Alike(Arc<Mutex<(Vec<u32>, Vec<u32>)>>);

    impl App for Alike {
        /// The switch turned, or none for the button.
        type Message = Option<u32>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<u32>> {
            let page = view::column().button("Drop", None);
            let switches = self.0.lock().unwrap().0.clone();
            let switch = |n| view::switch("on", false, move |_| Some(n));
            s4_rui::View::new(switches.into_iter().fold(page, |page, n| page.child(switch(n))))
        }

        fn update(&mut self, turned: Option<u32>, _cx: &mut Cx<Option<u32>>) {
            let (switches, all) = &mut *self.0.lock().unwrap();
            match turned {
                Some(n) => all.push(n),
                None => drop(switches.remove(0)),
            }
        }
    }

    /// The ticks of its timer, every millisecond, until `TICKS`.
    #[derive(Default)]
    struct Ticker(u32);

    const TICKS: u32 = 100;

    impl App for Ticker {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new(view::text(format!("ticks {}", self.0)))
        }

        fn update(&mut self, _tick: (), _cx: &mut Cx<()>) {
            self.0 += 1;
        }

        fn subscriptions(&self) -> Subscriptions<()> {
            let subscriptions = Subscriptions::new();
            if self.0 < TICKS { subscriptions.timer("tick", 1, |_| ()) } else { subscriptions }
        }
    }

    /// A page with the command `CLOSE` on its root, or in it, and whether that is enabled; and how
    /// often the app was asked to close, which changes nothing in it: its question is up already.
    #[derive(Clone, Default)]
    struct Draft {
        inside: bool,
        disabled: bool,
        asked: Arc<AtomicU64>,
    }

    impl App for Draft {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let close = Command::new(CLOSE, "Close", ()).unwrap().enabled(!self.disabled);
            let page = view::column().text("Save the list?");
            s4_rui::View::new(if self.inside {
                page.child(view::column().command(close).unwrap().build())
            } else {
                page.command(close).unwrap()
            })
        }

        fn update(&mut self, _close: (), _cx: &mut Cx<()>) {
            self.asked.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The two ends of a socket of `kind`.
    fn pair(kind: SocketType) -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap()
    }

    /// Gives `views` a conduit from the app `name`, whose view of `app` the server
    /// returned serves.
    fn connect(views: &mut Views, name: &str, app: impl App + Send) -> Server {
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect(name, shell, May::default());
        Server::new(view, app).unwrap()
    }

    type Frame = [Option<Shown>; PANELS];

    /// The levels panel `panel` shows of its view, if any.
    fn levels_on(shown: &Frame, panel: usize) -> Option<&[Level]> {
        shown[panel].as_ref().map(|shown| &shown.levels[..])
    }

    /// Turns `servers` and takes what `views` show until `done` says so, within a
    /// few seconds.
    fn until(views: &Views, servers: &mut [&mut Server], mut done: impl FnMut(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let shown = views.shown();
            if done(&shown) {
                return shown;
            }
            assert!(Instant::now() < deadline, "not done in time");
            for server in servers.iter_mut() {
                assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Whether panel `panel` shows the notice `text`, and nothing else.
    fn notes(shown: &Frame, panel: usize, text: &str) -> bool {
        levels_on(shown, panel) == Some(&notice(panel.into(), VIEWPORT, text).levels[..])
    }

    /// Whether panel `panel` shows `app`'s view, its chrome saying `status`.
    fn says(shown: &Frame, panel: usize, app: &str, status: Option<&str>) -> bool {
        shown[panel].as_ref().is_some_and(|shown| chrome_is(shown, panel, app, status))
    }

    fn chrome_is(shown: &Shown, panel: usize, app: &str, status: Option<&str>) -> bool {
        shown.levels[0].ink.ends_with(&placed(panel, &chrome(Some(app), status, None)))
    }

    /// A view with as many quads as there may be, under as long a chrome, has its panel's
    /// share of a frame's vertices, but for the 128 quads kept for the pills of scrolls.
    #[test]
    fn a_full_panel_is_within_its_share() {
        let dots = |_| view::column::<()>().text(".".repeat(300)).build().height_units(0.0);
        let root = (0..40).map(dots).fold(view::column(), |column, line| column.child(line));
        let view = drawn(s4_rui::View::new(root).into_protocol());
        let levels = levels(0, &"W".repeat(2 * CHROME_QUADS), &view, None);
        let vertices: usize = levels.iter().map(|level| level.solid.len() + level.ink.len()).sum();
        assert!(view.cut());
        let small = panels::max_quads(crate::gpu::MOST) + 1;
        let menu = panels::max_quads(MENU) + CHROME_QUADS;
        let marker = crate::voice::MARKER_QUADS;
        let views = scene::MAX_VERTICES - 6 * (panels::max_quads(PAD) + menu + small + 2 + marker);

        assert_eq!(vertices + 6 * 128, views / PANELS);
    }

    /// With no view at all, the first panel says that nothing is open. A view speaks for
    /// itself in its own place, whatever the others show: that its app is starting, until it
    /// is laid out, as when a new conduit replaces it, or that it stopped before.
    #[test]
    fn a_view_says_how_it_is_until_it_shows() {
        let mut views = Views::default();
        let shown = views.shown();
        assert!(notes(&shown, 0, "Nothing is open yet") && shown[1..].iter().all(Option::is_none));
        let late = connect(&mut views, "late", Counter::default());
        let mut demo = connect(&mut views, "demo", Counter::default());
        let shown = views.shown();
        assert!(notes(&shown, 0, "late is starting…") && notes(&shown, 1, "demo is starting…"));
        let shown = until(&views, &mut [&mut demo], |shown| says(shown, 1, "demo", None));
        assert!(notes(&shown, 0, "late is starting…") && shown[2..].iter().all(Option::is_none));
        drop(late);
        let shown = until(&views, &mut [], |shown| notes(shown, 0, "late stopped before it showed anything"));
        assert!(says(&shown, 1, "demo", None));
        let _new = connect(&mut views, "demo", Counter::default());
        assert!(notes(&views.shown(), 1, "demo is starting…"));
    }

    /// What an app says that has a world with a cube in it or not, as it was told last.
    struct Outside(mpsc::Receiver<bool>, bool);

    impl App for Outside {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let page = view::column().text(if self.1 { "outside" } else { "inside" });
            let (cube, group) = cube(Material::Satin, Detail::High);
            let thing = thing(&Body::new(&cube, &[&group]).unwrap(), models::Pose::IDENTITY).unwrap();
            s4_rui::View::new(if self.1 { page.child(world().unwrap().child(thing)) } else { page })
        }

        fn update(&mut self, _look: (), _cx: &mut Cx<()>) {
            self.1 = self.0.try_iter().last().unwrap_or(self.1);
        }

        fn subscriptions(&self) -> Subscriptions<()> {
            Subscriptions::new().timer("look", 5, |_| ())
        }
    }

    /// Counts the presses of two buttons on the screen of a thing in its world, where a field and a switch are too:
    /// "Back", which goes with the second press of the other, and one that is called something else after its third.
    /// And how often it hears of a pull: its world goes on by as much. So many characters go across the screen.
    struct Sign([usize; 3], u32);

    impl App for Sign {
        type Message = usize;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
            let (model, groups) = board();
            let body = Body::new(&model, &groups.each_ref()).unwrap();
            let [back, next, pulls] = self.0;
            // As wide.
            let row = view::row().button(if next < 3 { "Spot" } else { "Stop" }, 1);
            let sign = view::column()
                .child(view::field("beans", |_| 9))
                .child(view::switch("Hose", false, |_| 9))
                .text(format!("{} of 5, {back} back", next % 3))
                .child(if next < 2 { row.button("Back", 0) } else { row });
            let thing = thing(&body, models::Pose::IDENTITY).unwrap().screen("front", sign).columns(self.1);
            let world = goes(without_floor().unwrap(), &[(right(pulls as f32), Duration::ZERO)]);
            let world = pulled(world, |_| 2).unwrap().child(thing);
            s4_rui::View::new(view::column().button("Next", 0).child(world))
        }

        fn update(&mut self, pressed: usize, _cx: &mut Cx<usize>) {
            self.0[pressed] += 1;
        }
    }

    /// What an app says on a screen in its world is not on its panel. A press is for the button that the user looks at,
    /// or for the only one if they look beside all: it is down at once, and comes up. A switch or a field takes none,
    /// nor does a view that is gone but for the frames, unless the buttons are the same. It is laid out with the panel,
    /// and changes without another world.
    #[test]
    fn a_screen_in_the_world_is_pressed() {
        s4_conduit::world::ACROSS.step_by(18).for_each(is_pressed);
    }

    fn is_pressed(columns: u32) {
        let mut steps = Steps::connecting(0, Sign([0; 3], columns));
        while !steps.viewer.changed {
            assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
            steps.viewer.receive(&mut steps.client).unwrap();
        }
        steps.lay_out();
        assert!(steps.viewer.on_screen.is_none() && !steps.viewer.changed);
        // Now the files of the thing come, and nothing else.
        steps.settle();
        assert!(steps.viewer.lays_out_at().is_some());
        steps.lay_out();
        assert_eq!(steps.viewer.shown.as_ref().unwrap().view.targets().len(), 1);
        let world = |steps: &Steps| steps.viewer.shared.world().clone().unwrap();
        let small = |steps: &Steps| world(steps).small.unwrap();
        let (first, now) = (world(&steps), Instant::now());
        let old = small(&steps).nth;
        let woken = Arc::new(AtomicU64::new(0));
        let wakes = woken.clone();
        steps.viewer.wake = Some(Arc::new(move || _ = wakes.fetch_add(1, Ordering::Relaxed)));
        // Whether a press with the look there is of something; and what the app says then.
        let press = |steps: &mut Steps, looks: Option<([f32; 2], u64)>| {
            let looked = small(steps);
            let looks = looks.map(|(at, nth)| Looked { at, nth });
            woken.store(0, Ordering::Relaxed);
            steps.viewer.input(&mut steps.client, [Input::Behind(looks), Input::PressBehind], now).unwrap();
            let pressed = small(steps);
            steps.viewer.come_up(now + HELD / 2);
            assert!(Arc::ptr_eq(&small(steps), &pressed));
            steps.viewer.come_up(now + HELD);
            let up = small(steps);
            let woken = woken.load(Ordering::Relaxed);
            steps.settle();
            assert!(Arc::ptr_eq(&small(steps), &up), "it is laid out for each document");
            steps.lay_out();
            let is_down = !Arc::ptr_eq(&looked, &pressed);
            assert_eq!(steps.viewer.shared.went_down.swap(false, Ordering::Relaxed), is_down, "{looks:?}");
            assert_eq!((is_down, woken), (!Arc::ptr_eq(&pressed, &up), if is_down { 2 } else { 0 }), "{looks:?}");
            let root = format!("{:?}", steps.client.documents().document().unwrap().root);
            let says = (0..9).find(|n| root.contains(&format!("{} of 5, {} back", n % 3, n / 3)));
            (is_down, says.unwrap())
        };
        let targets = steps.viewer.on_screen.as_ref().unwrap().targets();
        let [field, switch, next, back] = targets[..] else { panic!("{targets:?}") };
        // On the text between them.
        let beside = [next[0], (switch[1] + next[1]) / 2.0 + 8.0];
        for (at, is) in [(beside, (false, 0)), (field, (false, 0)), (switch, (false, 0)), (back, (true, 3))] {
            assert_eq!(press(&mut steps, Some((at, old))), is, "{at:?}");
        }
        // It says something else now, over the same buttons.
        assert_eq!(press(&mut steps, Some((next, old))), (true, 4));
        assert_eq!(press(&mut steps, Some((next, old))), (true, 5));
        // Now one button is gone.
        let new = small(&steps).nth;
        assert!(new != old);
        assert_eq!(press(&mut steps, Some((next, old))), (false, 5));
        assert_eq!([press(&mut steps, None), press(&mut steps, Some((switch, new)))], [(false, 5); 2]);
        assert_eq!(press(&mut steps, Some((beside, new))), (true, 3));
        assert!(small(&steps).nth != new, "the button says something else");
        assert!(world(&steps).are(&first));
    }

    /// The whole of a screen in the world, to press. It tells of each press, and of how the user pulls at that world.
    struct Pane(mpsc::Sender<Option<Pull>>);

    impl App for Pane {
        type Message = Option<Pull>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<Pull>> {
            let (model, groups) = board();
            let body = Body::new(&model, &groups.each_ref()).unwrap();
            let pane = view::column().width_fraction(1.0).height_fraction(1.0).text("Beans").on_press("Open", None);
            let thing = thing(&body, models::Pose::IDENTITY).unwrap().screen("front", pane);
            s4_rui::View::new(view::column().child(pulled(world().unwrap(), Some).unwrap().child(thing)))
        }

        fn update(&mut self, told: Option<Pull>, _cx: &mut Cx<Option<Pull>>) {
            self.0.send(told).unwrap();
        }
    }

    /// What has no surface has none as it is pressed either: what is behind the screen shows all the time.
    #[test]
    fn a_press_covers_nothing_of_the_world() {
        let mut steps = Steps::connecting(0, Pane(mpsc::channel().0));
        steps.settle();
        steps.lay_out();
        steps.settle();
        let screen = steps.viewer.on_screen.as_mut().unwrap();
        let drawn = |screen: &OnScreen| format!("{:?}", screen.levels());
        let (rests, at, nth) = (drawn(screen), screen.targets()[0], screen.small.nth);
        screen.look(Some(Looked { at, nth }));
        let now = Instant::now();
        assert!(screen.press(now).is_some() && screen.comes_up.is_some() && screen.draws());
        assert_eq!(drawn(screen), rests);
    }

    /// A press on a screen in the world counts though the app is told first that the user has hold of that, and says
    /// anew where it is.
    #[test]
    fn a_screen_is_pressed_in_a_world_that_is_held() {
        let mut steps = Steps::connecting(0, Sign([0; 3], 36));
        steps.settle();
        steps.lay_out();
        steps.settle();
        let (now, nth) = (Instant::now(), steps.viewer.on_screen.as_ref().unwrap().small.nth);
        let [.., next, _] = steps.viewer.on_screen.as_ref().unwrap().targets()[..] else { panic!() };
        *steps.viewer.shared.pulls() = Some(Pulls { goes_on: true, ..Pulls::default() });
        steps.viewer.shared.pulls().as_mut().unwrap().goes(pulls(0.0));
        steps.viewer.shared.pulls().as_mut().unwrap().due = 1;
        steps.viewer.tells_pulls(&mut steps.client).unwrap();
        // The app has said so before the press comes, and the view not taken that in.
        (0..4).for_each(|_| assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(())));
        let looks = Input::Behind(Some(Looked { at: next, nth }));
        steps.viewer.input(&mut steps.client, [looks, Input::PressBehind], now).unwrap();
        steps.settle();
        let root = format!("{:?}", steps.client.documents().document().unwrap().root);
        assert!(root.contains("1 of 5, 0 back"), "{root}");
    }

    /// The look and a press on a screen in the world are for the app whose world shows.
    #[test]
    fn a_look_behind_is_for_the_app_that_has_the_world() {
        let (mut views, [one, two]) = (Views::default(), [0; 2].map(|_| inputs().unwrap()));
        views.views[1] = Some(unserved(1, one.0));
        views.views[2] = Some(unserved(2, two.0));
        *views.views[2].as_ref().unwrap().shared.world() = Some(Things::default());
        views.press_behind();
        let at = |at, nth| Some(Looked { at: [at; 2], nth });
        for looks in [at(5.0, 0), at(5.2, 0), at(9.0, 0), at(9.0, 1), None] {
            views.looks_behind(looks);
            views.press_behind();
        }
        assert_eq!(one.1.take().unwrap(), []);
        let [first, further, other] = [at(5.0, 0), at(9.0, 0), at(9.0, 1)].map(Input::Behind);
        let press = Input::PressBehind;
        let told = [first, press, press, further, press, other, press, Input::Behind(None)];
        assert_eq!(two.1.take().unwrap(), told);
    }

    /// With the glasses a press is for what one looks at in the world, and only beside that a pull with no way: not
    /// while nobody knows where they look.
    #[test]
    fn a_press_beside_all_in_the_world_is_a_pull() {
        let (mut views, (give, takes)) = (Views::default(), inputs().unwrap());
        let view = unserved(1, give);
        (*view.shared.world(), *view.shared.pulls()) = (Some(Things::default()), Some(Pulls::default()));
        views.views[1] = Some(view);
        let looks = Some(Looked { at: [5.0; 2], nth: 0 });
        let on = (looks, true, vec![Input::Behind(looks), Input::PressBehind], vec![]);
        let lost = (None, false, vec![Input::Behind(None)], vec![]);
        for (at, tracks, told, pulled) in [on, lost, (None, true, vec![], vec![ends(0.0)])] {
            views.looks_behind(at);
            views.press_beside(tracks);
            assert_eq!(takes.take().unwrap(), told);
            let pulls = views.views[1].as_ref().unwrap().shared.pulls();
            assert_eq!(pulls.as_ref().unwrap().waits, pulled);
        }
    }

    /// A world shows while an app that may have one says so, however often it changes that, and no
    /// longer than its view and the app last, whatever the others do or say. What stands in it comes too.
    #[test]
    fn a_world_is_there_while_its_app_says_so() {
        let mut views = Views::default();
        let outside = |views: &mut Views, name: &str, may| {
            let ((shell, view), (tell, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
            views.connect(name, shell, May { have_world: may, ..May::default() });
            (tell, Server::new(view, Outside(told, false)).unwrap())
        };
        let (tell_other, mut other) = outside(&mut views, "other", false);
        let page = |shown: &Frame| levels_on(shown, 0).map(|levels| levels[0].ink.len());
        let inside = page(&until(&views, &mut [&mut other], |shown| says(shown, 0, "other", None)));
        tell_other.send(true).unwrap();
        until(&views, &mut [&mut other], |shown| page(shown) != inside);
        assert!(views.world().is_none());
        for held in [true, false] {
            let (tell, mut demo) = outside(&mut views, "demo", true);
            views.app_ended("other");
            assert!(views.world().is_none());
            for is in [true, false].repeat(5).into_iter().chain([true]) {
                tell.send(is).unwrap();
                until(&views, &mut [&mut demo, &mut other], |_| views.world().is_some() == is);
            }
            until(&views, &mut [&mut demo], |_| views.world().is_some_and(|things| things.floor && things.len() == 1));
            if held {
                views.app_ended("demo");
                assert!(views.world().is_none());
            }
            drop(demo);
            until(&views, &mut [], |_| views.views[1].as_ref().is_some_and(AppView::ended));
            assert!(views.world().is_none());
        }
    }

    /// Whose world goes so far to the right as it was told last, or if `follows`, without a way; and how often it heard
    /// that this is there.
    struct Arrives(mpsc::Receiver<(f32, bool)>, (f32, bool), usize);

    impl App for Arrives {
        type Message = bool;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
            let (to, follows) = self.1;
            let way = [(right(to), Duration::from_secs(u64::from(!follows)))];
            let world = arrives(goes(without_floor().unwrap(), &way), |_| true).unwrap();
            s4_rui::View::new(view::column().text(".".repeat(self.2)).child(world))
        }

        fn update(&mut self, arrived: bool, _cx: &mut Cx<bool>) {
            self.1 = self.0.try_recv().unwrap_or(self.1);
            self.2 += usize::from(arrived);
        }

        fn subscriptions(&self) -> Subscriptions<bool> {
            Subscriptions::new().timer("look", 5, |_| false)
        }
    }

    fn right(at: f32) -> models::Pose {
        models::Pose { at: [at, -4.3, 0.1], turn: [0.1, 0.7, -0.2, 0.6], scale: [0.17; 3] }
    }

    /// The app whose world shows hears that it is there once for each last place that it names, also if the world is
    /// there still.
    #[test]
    fn an_app_hears_that_its_world_is_there() {
        let mut views = Views::default();
        let _other = connect(&mut views, "other", Counter::default());
        let ((shell, view), (tell, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
        views.connect("demo", shell, May { have_world: true, ..May::default() });
        let mut demo = Server::new(view, Arrives(told, (0.0, false), 0)).unwrap();
        let ink = |shown: &Frame| levels_on(shown, 1).map_or(0, |levels| levels[0].ink.len());
        let none =
            ink(&until(&views, &mut [&mut demo], |shown| views.world().is_some() && says(shown, 1, "demo", None)));
        // It has heard so `often` by then: each time shows as a dot, of one quad.
        let mut goes = |to: Option<(f32, bool)>, rests: Option<f32>, often: usize| {
            if let Some((to, follows)) = to {
                tell.send((to, follows)).unwrap();
                let goes = || views.world()?.seen?.way.last().copied();
                let is = |(at, time): (_, Duration)| at == right(to) && time.is_zero() == follows;
                until(&views, &mut [&mut demo], |_| goes().is_some_and(is));
            }
            views.rests(rests.map(right));
            let heard = |shown: &Frame| (ink(shown) - none) / 6;
            until(&views, &mut [&mut demo], |shown| heard(shown) == often);
            // Long enough for a second word to come.
            let until_then = Instant::now() + Duration::from_millis(300);
            assert_eq!(heard(&until(&views, &mut [&mut demo], |_| Instant::now() > until_then)), often);
        };
        // It only follows.
        goes(Some((2.0, true)), Some(2.0), 0);
        let mut hears = |to: Option<f32>, rests, often| goes(to.map(|to| (to, false)), rests, often);
        hears(Some(0.0), None, 0);
        hears(None, Some(0.0), 1);
        // It goes nowhere else since.
        hears(None, None, 1);
        hears(None, Some(0.0), 1);
        // It is not there yet, and goes back before it set out.
        hears(Some(1.0), Some(0.0), 1);
        hears(Some(0.0), Some(0.0), 2);
        hears(Some(1.0), None, 2);
        hears(None, Some(1.0), 3);
    }

    /// Whose world is pulled at, whom it tells how, whether it asks to be told, and how long it shows: it goes
    /// elsewhere all the while, and for part of it a card shows too.
    struct Pulled {
        tells: mpsc::Sender<Pull>,
        asks: Arc<AtomicBool>,
        ticks: u16,
    }

    impl App for Pulled {
        type Message = Option<Pull>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<Pull>> {
            let is_odd = (self.ticks / 8) % 2 == 1;
            let world = goes(without_floor().unwrap(), &[(right(self.ticks.into()), Duration::ZERO)]);
            let world = if self.asks.load(Ordering::Relaxed) { pulled(world, Some).unwrap() } else { world };
            let page = view::column().text("a garden");
            let page = if is_odd { page.text("a card") } else { page };
            s4_rui::View::new(page.child(world))
        }

        fn update(&mut self, pull: Option<Pull>, _cx: &mut Cx<Option<Pull>>) {
            match pull {
                Some(pull) => self.tells.send(pull).unwrap(),
                None => self.ticks = (self.ticks + 1) % 32,
            }
        }

        fn subscriptions(&self) -> Subscriptions<Option<Pull>> {
            Subscriptions::new().timer("goes", 10, |_| None)
        }
    }

    /// It, once it shows; what it tells; and whether it is to ask for that.
    fn pulled_at() -> (Views, Server, mpsc::Receiver<Pull>, Arc<AtomicBool>) {
        let mut views = Views::default();
        let ((shell, view), (tells, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
        let asks = Arc::new(AtomicBool::new(true));
        views.connect("demo", shell, May { have_world: true, ..May::default() });
        let mut demo = Server::new(view, Pulled { tells, asks: asks.clone(), ticks: 0 }).unwrap();
        until(&views, &mut [&mut demo], |_| views.is_pulled());
        (views, demo, told, asks)
    }

    fn pulls(right: f32) -> Pull {
        Pull { by: [right, 0.0, 0.0].into(), speed: None }
    }

    fn ends(right: f32) -> Pull {
        Pull { speed: Some(Move::default()), ..pulls(right) }
    }

    /// However often its view changes meanwhile, an app hears once how each pull ended, in order.
    #[test]
    fn an_app_hears_how_each_pull_ended() {
        let (views, mut demo, told, _) = pulled_at();
        let mut heard = Vec::new();
        for nth in 0..100 {
            views.begins_pull();
            [pulls(0.5), ends(nth as f32)].into_iter().for_each(|pull| views.pulled(pull));
            until(&views, &mut [&mut demo], |_| {
                heard.extend(told.try_iter().filter(|pull| pull.speed.is_some()));
                heard.len() > nth
            });
        }
        assert_eq!(heard, (0..100).map(|nth| ends(nth as f32)).collect::<Vec<_>>());
    }

    /// A press on a screen in the world is told before the end of the pull that it is too, however soon that comes.
    #[test]
    fn a_press_is_told_before_its_pull_ends() {
        let mut views = Views::default();
        let ((shell, view), (tells, told)) = (pair(SocketType::SEQPACKET), mpsc::channel());
        views.connect("demo", shell, May { have_world: true, ..May::default() });
        let mut demo = Server::new(view, Pane(tells)).unwrap();
        let small = |views: &Views| views.world().and_then(|things| things.small);
        until(&views, &mut [&mut demo], |_| views.is_pulled() && small(&views).is_some());
        let room = small(&views).unwrap().glass.room();
        let at = [room.pixel_width, room.pixel_height].map(|long| long as f32 / 2.0);
        for nth in 0..100 {
            views.looks_behind(Some(Looked { at, nth: small(&views).unwrap().nth }));
            views.begins_pull();
            views.pulled(pulls(0.0));
            views.press_behind();
            views.pulled(ends(0.0));
            let mut heard = Vec::new();
            until(&views, &mut [&mut demo], |_| {
                heard.extend(told.try_iter().filter(|told| *told != Some(pulls(0.0))));
                heard.len() == 2
            });
            assert_eq!(heard, [None, Some(ends(0.0))], "{nth}");
        }
    }

    /// Of what goes on an app hears the last, but how each pull ended, and of too many the first and the last; and
    /// of none that began before it asked.
    #[test]
    fn pulls_wait_for_an_app() {
        let mut waits = Pulls::default();
        let mut goes = |begins: bool, pull| {
            waits.goes_on |= begins;
            waits.goes(pull);
            waits.waits.iter().copied().collect::<Vec<_>>()
        };
        assert_eq!([goes(false, pulls(1.0)), goes(false, ends(2.0))], [[], []]);
        goes(true, pulls(1.0));
        assert_eq!(goes(false, pulls(2.0)), [pulls(2.0)]);
        assert_eq!(goes(false, ends(3.0)), [ends(3.0)]);
        assert_eq!(goes(false, ends(4.0)), [ends(3.0)], "it is over");
        assert_eq!(goes(true, pulls(1.0)), [ends(3.0), pulls(1.0)]);
        (5..40).for_each(|nth| _ = goes(true, ends(nth as f32)));
        let all = goes(true, ends(40.0));
        assert_eq!((all.len(), all[0], all[PULLS - 1]), (PULLS, ends(3.0), ends(40.0)));
    }

    /// The end of a pull is not told before what was pressed before it. One that goes on is told in its turn,
    /// or an app would hear of none while its view is slow.
    #[test]
    fn only_the_end_of_a_pull_waits_for_a_press() {
        let mut waits = Pulls { goes_on: true, waits: [pulls(1.0)].into(), due: 1 };
        waits.goes(pulls(2.0));
        assert_eq!((&waits.waits[0], waits.due), (&pulls(2.0), 1));
        waits.goes(ends(3.0));
        assert_eq!((&waits.waits[0], waits.due), (&ends(3.0), 0));
    }

    /// One that asks anew in the midst of a pull hears of the next only.
    #[test]
    fn an_app_that_asks_anew_hears_of_the_next_pull() {
        let (views, mut demo, told, asks) = pulled_at();
        views.begins_pull();
        asks.store(false, Ordering::Relaxed);
        until(&views, &mut [&mut demo], |_| !views.is_pulled());
        asks.store(true, Ordering::Relaxed);
        until(&views, &mut [&mut demo], |_| views.is_pulled());
        views.pulled(ends(1.0));
        views.begins_pull();
        views.pulled(ends(2.0));
        let mut heard = None;
        until(&views, &mut [&mut demo], |_| {
            heard = heard.or(told.try_iter().next());
            heard.is_some()
        });
        assert_eq!(heard, Some(ends(2.0)));
    }

    /// A notice is on its panel, above its middle and clear of the reticle there.
    #[test]
    fn a_notice_is_clear_of_the_reticle() {
        let Shown { levels, boxes, .. } = notice(0.into(), VIEWPORT, "player stopped before it showed anything");
        assert!(boxes.is_empty() && !levels[0].ink.is_empty());
        for vertex in &levels[0].ink {
            let [x, y, _] = vertex.at;
            assert!(x.abs() < 0.6 && (0.02..0.4).contains(&y), "{vertex:?}");
        }
    }

    /// An app's view shows on its panel once its first layout is made, under its app's
    /// name, and alone.
    #[test]
    fn an_app_s_view_shows_on_its_panel() {
        let mut views = Views::default();
        let mut server = connect(&mut views, "demo", Counter::default());
        let shown = until(&views, &mut [&mut server], |shown| says(shown, 0, "demo", None));
        assert!(shown[1..].iter().all(Option::is_none));
        // The panel's corners, the count's glyphs, and the button's, with its border, its
        // shade and its label.
        let [shown] = levels_on(&shown, 0).unwrap() else { panic!("{shown:?}") };
        let empty = Layout::empty(VIEWPORT).draw(&mut Kept::default());
        let [empty] = &levels(0, "demo", &empty, None)[..] else { panic!("more than a level") };
        assert_eq!(shown.ink.len(), 6 * (4 + 6 + 2 * 4 + 6 + 1 + chrome(Some("demo"), None, None).len()));
        assert!(shown.solid.len() > empty.solid.len() && shown.solid.starts_with(&empty.solid));
    }

    /// The first app's view goes ahead, the next ones' on the panels after it; a
    /// new conduit from an app replaces its view on its panel, and stops its last
    /// view's thread. An app with no panel free has its conduit closed, unless a
    /// view ended: it takes that one's panel.
    #[test]
    fn views_take_the_panels_from_ahead() {
        let mut views = Views::default();
        let mut servers: Vec<_> =
            (0..PANELS).map(|n| connect(&mut views, &format!("app-{n}"), Counter::default())).collect();
        let apps = |views: &Views| views.views.each_ref().map(|view| view.as_ref().map(|view| view.app.clone()));
        let expected = std::array::from_fn(|n| Some(format!("app-{n}")));
        assert_eq!(apps(&views), expected);
        let last = Arc::downgrade(&views.views[1].as_ref().unwrap().shared);
        servers[1] = connect(&mut views, "app-1", Counter::default());
        assert_eq!(apps(&views), expected);
        until(&views, &mut [], |_| last.upgrade().is_none());
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("late", shell, May::default());
        assert_eq!(apps(&views), expected);
        assert_eq!(rustix::io::read(&view, &mut [0; 16]).unwrap(), 0, "the conduit is closed");
        drop(servers.remove(3));
        until(&views, &mut [], |shown| notes(shown, 3, "app-3 stopped before it showed anything"));
        let _late = connect(&mut views, "late", Counter::default());
        assert_eq!(views.views[3].as_ref().map(|view| view.app.as_str()), Some("late"));
    }

    /// A view with text left out says so; one whose app closed its conduit stays
    /// as last drawn, and says it stopped.
    #[test]
    fn the_chrome_says_how_a_view_is() {
        let mut views = Views::default();
        let mut long = connect(&mut views, "long", Counter { count: 0, long: 20_000 });
        let mut closing = connect(&mut views, "closing", Counter::default());
        let shown = until(&views, &mut [&mut long, &mut closing], |shown| {
            says(shown, 0, "long", Some("content left out")) && says(shown, 1, "closing", None)
        });
        let [view] = levels_on(&shown, 1).unwrap() else { panic!("{shown:?}") };
        let ink = &view.ink[..view.ink.len() - 6 * chrome(Some("closing"), None, None).len()];
        drop(closing);
        let shown = until(&views, &mut [], |shown| says(shown, 1, "closing", Some("stopped")));
        let [ended] = levels_on(&shown, 1).unwrap() else { panic!("{shown:?}") };
        assert!(ended.solid == view.solid && ended.ink.starts_with(ink));
    }

    /// A page as large as its panel, which it writes down as its app is told that.
    #[derive(Clone, Default)]
    struct Told {
        size: Arc<Mutex<[u32; 2]>>,
        place: Option<panel::Place>,
    }

    impl Told {
        fn aside() -> Told {
            Told { place: Some(panel::Place::Side), ..Told::default() }
        }
    }

    /// `page`, its panel at `place`.
    fn standing<M>(page: NodeBuilder<M>, place: Option<panel::Place>) -> NodeBuilder<M> {
        match place {
            Some(place) => page.child(stands(place).unwrap()),
            None => page,
        }
    }

    impl App for Told {
        type Message = ();

        fn view(&self, context: &ViewContext) -> s4_rui::View<()> {
            *self.size.lock().unwrap() = [context.columns(), context.rows()];
            s4_rui::View::new(standing(view::column().text("Peas"), self.place))
        }

        fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
    }

    /// Two sizes of a panel at the side.
    const ONE: Viewport = scene::sized([500, 800]);
    const OTHER: Viewport = scene::sized([640, 480]);

    /// The sizes of the panels elsewhere, with this one at the side.
    fn sizes(side: Viewport) -> Sizes {
        Sizes { side, ..Sizes::default() }
    }

    /// The view of an app that wants to be at the side has the size of the panel there, whenever
    /// that changes, and its app is told it; any other view is as without one.
    #[test]
    fn a_view_at_the_side_has_the_size_of_the_panel_there() {
        let (mut views, [aside, other]) = (Views::default(), [Told::aside(), Told::default()]);
        let mut at_side = connect(&mut views, "aside", aside.clone());
        let mut beside = connect(&mut views, "other", other.clone());
        for side in [ONE, OTHER] {
            views.have_sizes(sizes(side));
            assert!(views.gaze(0, None));
            until(&views, &mut [&mut at_side, &mut beside], |shown| {
                [(&aside, side, true), (&other, VIEWPORT, false)].iter().zip(shown).all(
                    |(&(app, size, at_side), shown)| {
                        let drawn =
                            |shown: &&Shown| !shown.levels[0].solid.is_empty() && shown.place.is_some() == at_side;
                        let told = *app.size.lock().unwrap() == [size.columns, size.rows];
                        told && shown.as_ref().filter(drawn).and_then(Shown::size) == Some(size)
                    },
                )
            });
        }
    }

    /// A view at the side names its app once there is another view to tell it from, and once it
    /// stopped.
    #[test]
    fn a_view_at_the_side_names_its_app_beside_another() {
        let names = |shown: &[Option<Shown>; PANELS], status| {
            let chrome = super::placed(aside(0), ONE, &chrome(Some("peas"), status, Some((panel::Place::Side, ONE))));
            levels_on(shown, 0).is_some_and(|levels| levels[0].ink.ends_with(&chrome))
        };
        for has_other in [false, true] {
            let mut views = Views::default();
            views.have_sizes(sizes(ONE));
            let mut peas = connect(&mut views, "peas", Told::aside());
            assert!(views.gaze(0, None));
            until(&views, &mut [&mut peas], |shown| levels_on(shown, 0).is_some_and(|on| !on[0].solid.is_empty()));
            assert!(!names(&views.shown(), None));
            if has_other {
                let mut beans = connect(&mut views, "beans", Told::default());
                assert!(views.gaze(0, None));
                until(&views, &mut [&mut peas, &mut beans], |shown| names(shown, None));
            }
            drop(peas);
            until(&views, &mut [], |shown| names(shown, Some("stopped")));
            // What stands in its place as the window closes stays at the side.
            views.views[0].as_mut().unwrap().asked = Some(1);
            assert!(views.gaze(0, None));
            assert!(views.shown()[0].as_ref().unwrap().place.is_some());
        }
    }

    /// A view at the side is not laid out before its app has had time to answer with one of that
    /// size, but no longer than that, and it says there that it starts. An app that there is no room
    /// to tell is told once there is.
    #[test]
    fn a_view_waits_for_the_one_of_its_new_size() {
        let told = Told::aside();
        let mut steps = Steps::connecting(0, told.clone());
        // After the viewer's own, however long that took.
        let then = Instant::now() + RELAYOUT;
        steps.viewer.sizes = sizes(ONE);
        steps.settle();
        assert_eq!(*told.size.lock().unwrap(), [VIEWPORT.columns, VIEWPORT.rows]);
        steps.viewer.resize(&mut steps.client, then).unwrap();
        assert_eq!(steps.viewer.lays_out_at(), Some(then + ANSWERS));
        {
            let handed = lock(&steps.viewer.shared);
            let waits = waits(aside(0), ONE, "app", false);
            assert!(handed.shown.place.is_some() && handed.shown.levels[0].ink == waits.levels[0].ink);
        }
        steps.settle();
        assert_eq!(*told.size.lock().unwrap(), [ONE.columns, ONE.rows]);
        steps.viewer.resize(&mut steps.client, then).unwrap();
        assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= then));
        steps.lay_out();

        let drawn = steps.client.drawing().unwrap();
        let full = (0..10_000).any(|_| {
            let sent = steps.client.try_send(UiEvent::Focus { node: None }, drawn);
            sent.unwrap().is_none()
        });
        assert!(full, "always room");
        // One that comes as a layout is made is for the next.
        assert!(steps.viewer.lays_out_at().is_none() && steps.typing.0.give(Input::Sizes(sizes(OTHER), true)));
        steps.lay_out();
        assert!(steps.viewer.lays_out_at().is_some());
        for told in [ONE, OTHER] {
            steps.viewer.resize(&mut steps.client, then + ANSWERS).unwrap();
            assert_eq!(steps.viewer.told_size, told);
            (0..100).for_each(|_| steps.settle());
        }
        assert_eq!(*told.size.lock().unwrap(), [OTHER.columns, OTHER.rows]);
    }

    /// A page that wants to be at the side if it is wide.
    struct Turns;

    impl App for Turns {
        type Message = ();

        fn view(&self, context: &ViewContext) -> s4_rui::View<()> {
            let is_wide = context.columns() >= VIEWPORT.columns;
            s4_rui::View::new(standing(view::column().text("Peas"), is_wide.then_some(panel::Place::Side)))
        }

        fn update(&mut self, _none: (), _cx: &mut Cx<()>) {}
    }

    /// An app whose answer to each size is one that asks for the other still shows, and is told a size, for
    /// its panel to go there, no more often than any app has time to answer.
    #[test]
    fn a_view_that_goes_by_its_size_shows() {
        let mut steps = Steps::connecting(0, Turns);
        steps.viewer.sizes = sizes(ONE);
        steps.settle();
        let (start, mut told) = (Instant::now() + RELAYOUT, Vec::new());
        for n in 0..100 {
            steps.viewer.resize(&mut steps.client, start + n * ANSWERS / 20).unwrap();
            assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= start + (n / 20 + 1) * ANSWERS), "{n}");
            told.push(steps.viewer.told_size);
            steps.settle();
            steps.viewer.resize(&mut steps.client, start + n * ANSWERS / 20).unwrap();
            assert!(steps.viewer.lays_out_at().is_some_and(|at| at <= start), "{n}");
        }
        told.dedup();
        assert_eq!(told, [ONE, VIEWPORT, ONE, VIEWPORT, ONE]);
    }

    /// The view of `app`, laid out where that says it stands, in a window or on the glasses.
    fn standing_in(app: impl App + Send, in_window: bool) -> Steps {
        let mut steps = Steps::connecting(0, app);
        steps.viewer.pointer = in_window;
        steps.goes();
        steps
    }

    /// `Joins` at `place`.
    fn joins_at(place: Option<panel::Place>) -> Joins {
        Joins(Arc::new(Mutex::new(Joining { place, ..Joining::default() })))
    }

    /// On the glasses all of a view at the side stands there, its volumes and the keys too. A window has it
    /// stand as any other.
    #[test]
    fn all_of_a_view_at_the_side_stands_there() {
        for (in_window, place) in [(false, aside(0)), (true, Stand::default())] {
            let spinner = Spinner(Arc::new(Mutex::new(Spin { place: Some(panel::Place::Side), ..Spin::default() })));
            let steps = standing_in(spinner, in_window);
            let [(_, [from, to])] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else {
                panic!("no volume")
            };
            let shown = lock(&steps.viewer.shared).shown.clone();
            let [box_at] = &shown.boxes[..] else { panic!("not a box") };
            let spatial::Panel { top_left, across, pixel, .. } = scene::panel(place, SIDE);
            let at: f32 = [0, 2].iter().map(|&i| (box_at.model[3][i] - top_left[i]) * across[i]).sum();
            assert!((from[0]..to[0]).contains(&(at / pixel)), "{in_window}: {}", at / pixel);

            let mut steps = standing_in(joins_at(Some(panel::Place::Side)), in_window);
            steps.press(0);
            let levels = lock(&steps.viewer.shared).shown.levels.clone();
            assert!(levels.len() == 2 && levels.iter().all(|level| (level.panel, level.size) == (place, SIDE)));
        }
    }

    /// A panel goes where its view says, and back, once the app had time to make a view of the size there. On
    /// the glasses it glides from where it was, and in a window the look does.
    #[test]
    fn a_panel_goes_where_its_view_says() {
        let ways = [None, Some(panel::Place::Side), Some(panel::Place::Top), None];
        for in_window in [false, true] {
            let joins = Joins::default();
            let mut steps = standing_in(joins.clone(), in_window);
            for (was, place) in ways.into_iter().zip(ways.into_iter().skip(1)) {
                // The last way is over.
                steps.viewer.glides = Default::default();
                joins.0.lock().unwrap().place = place;
                steps.press(2);
                steps.goes();
                let shown = lock(&steps.viewer.shared).shown.clone();
                let size = if place == Some(panel::Place::Side) { SIDE } else { VIEWPORT };
                assert_eq!((shown.size(), shown.place), (Some(size), place));
                let [from, to] = [was, place].map(|place| Stand::new(0, place.filter(|_| !in_window)));
                let glides = shown.levels[0].glides.map(|went| went.from);
                assert_eq!(glides, from.off(to), "{in_window} {place:?}");
            }
        }
    }

    /// The keys on the screen go with the panel to one of another size, by the field there, and back.
    #[test]
    fn the_keys_go_with_their_panel() {
        let joins = Joins::default();
        let mut steps = standing_in(joins.clone(), false);
        steps.press(0);
        for (place, size, name) in [(Some(panel::Place::Side), SIDE, "pg"), (None, VIEWPORT, "pgpg")] {
            joins.0.lock().unwrap().place = place;
            steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), "p"), steps.past_deaf());
            steps.goes();
            let levels = lock(&steps.viewer.shared).shown.levels.clone();
            let there = (Stand::new(0, place), size);
            assert!(levels.len() == 2 && levels.iter().all(|level| (level.panel, level.size) == there));
            let field = steps.viewer.typed_on().unwrap();
            assert!(pad::tests::is_by(steps.viewer.pad.as_ref().unwrap(), field, size));
            steps.tap(&["g"]);
            assert_eq!(joins.0.lock().unwrap().name, name);
        }
    }

    /// A card at the top, or the bottom, with a menu, and one in the middle once that is asked for.
    struct Bar(panel::Place, bool);

    impl App for Bar {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let menu = view::menu("Tools", ["Plane", "Saw", "Vice"].map(MenuItem::item).into(), |_| ());
            let tools = view::row().gap(1.0).child(menu).button("Orders", ());
            let middle = |card: s4_rui::Card<()>| view::row().justify(MainAlign::Center).child(card.build());
            let page = view::column().child(stands(self.0).unwrap());
            let orders = || view::card().header(view::text("Orders")).body(view::text("Two chairs, by Friday"));
            let orders = self.1.then(|| middle(orders()).build());
            let bar = middle(view::card().body(tools)).build();
            let parts = if self.0 == panel::Place::Bottom {
                let rest = orders.into_iter().fold(view::column().justify(MainAlign::Center), NodeBuilder::child);
                [Some(rest.build().grow(1.0)), Some(bar), None]
            } else {
                [Some(bar), Some(view::column().height_units(9.0).build()), orders]
            };
            s4_rui::View::new(parts.into_iter().flatten().fold(page, NodeBuilder::child))
        }

        fn update(&mut self, _asked: (), _cx: &mut Cx<()>) {
            self.1 = !self.1;
        }
    }

    /// The view on the first panel of an app that has a bar at this `place`, with the button in it pressed, or
    /// with the menu open, all risen to where it rests.
    pub(crate) fn bar(place: panel::Place, pressed: usize) -> Shown {
        let mut steps = standing_in(Bar(place, false), false);
        steps.press(pressed);
        steps.goes();
        rested(&steps)
    }

    /// A panel at the top is only what stands on it: the look goes past it between that, but for while
    /// something is open there, as a menu, which a press anywhere beside it on the panel closes.
    #[test]
    fn the_look_goes_past_what_is_at_the_top() {
        let [menu, orders] = [0, 1].map(|pressed| bar(panel::Place::Top, pressed));
        assert_eq!((orders.levels.len(), menu.levels.len()), (1, 2));
        let [width, _] = pixels(VIEWPORT);
        let on = [[width / 2.0, 20.0], [width / 2.0, 500.0], [20.0, 20.0], [width / 2.0, 840.0]];
        assert_eq!(on.map(|at| orders.is_on(at)), [true, true, false, false]);
        assert_eq!(on.map(|at| menu.is_on(at)), [true; 4]);
        // Where something is drawn, the look comes on it: but for its shade, which is ink.
        let ground = Role::Panel.color();
        assert!(orders.levels[0].solid.iter().all(|vertex| vertex.color != ground));
    }

    /// So it is at the bottom, where the bar is at the lower edge and a menu opens upwards, all of it on the panel.
    #[test]
    fn a_bar_at_the_bottom_opens_upwards() {
        let [menu, orders] = [0, 1].map(|pressed| bar(panel::Place::Bottom, pressed));
        let [width, height] = pixels(VIEWPORT);
        let on = [height - 20.0, height / 2.0, 20.0].map(|down| [width / 2.0, down]);
        assert_eq!(on.map(|at| orders.is_on(at)), [true, true, false]);
        assert_eq!(on.map(|at| menu.is_on(at)), [true; 3]);
        let opened = menu.levels[1].surfaces.iter().map(|(rect, _)| rect);
        assert!(opened.clone().count() > 0);
        for [[_, top], [_, bottom]] in opened {
            assert!(0.0 < *top && *bottom < height - 60.0, "{top} {bottom}");
        }
    }

    /// While the line of a splitter is in hand it goes with the look wherever that is, so at the top the look
    /// does not go past beside it then; it does again once a press has set the line.
    #[test]
    fn the_look_that_holds_a_line_goes_past_nothing() {
        let mut steps = standing_in(Halves(0.5, true, Some(panel::Place::Top)), false);
        let (_, [x, y]) = steps.target(0);
        let beside = [x + 200, y + 100];
        let is_on = |steps: &Steps| lock(&steps.viewer.shared).shown.is_on(beside.map(f32::from));
        assert!(!is_on(&steps));
        steps.select([x, y]);
        assert!(is_on(&steps));
        steps.gaze(Some(beside), Instant::now());
        let held = steps.target(0).1;
        assert!(held[0] > x + 100 && is_on(&steps));
        steps.select(beside);
        assert!(steps.target(0).1 == held && !is_on(&steps));
    }

    /// A bar at the top, and two cards further down, of which the second peeks from beside the first.
    struct Benches;

    impl App for Benches {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let middle = |node: s4_rui::Node<()>| view::row().justify(MainAlign::Center).child(node);
            let card = |title, text, does| {
                let body = view::column().gap(1.0).child(view::text(text)).child(view::row().button(does, ()));
                view::card().header(view::text(title)).body(body).build().width_units(44.0)
            };
            let cards = view::row().gap(1.0).child(card("Orders", "Two chairs, by Friday", "Begin")).child(card(
                "Stock",
                "Oak for one table",
                "Count",
            ));
            let cards = view::scroll().axis(ScrollAxis::Horizontal).child(cards).build().width_units(52.0);
            let bar = view::card().body(view::row().gap(1.0).button("Plane", ()).button("Saw", ())).build();
            let page = view::column().child(stands(panel::Place::Top).unwrap()).child(middle(bar));
            s4_rui::View::new(page.child(view::column().height_units(9.0)).child(middle(cards)))
        }

        fn update(&mut self, _done: (), _cx: &mut Cx<()>) {}
    }

    /// Where the second card of `Benches` peeks.
    fn peeks(steps: &Steps) -> [u16; 2] {
        let [[_, top], [right, _]] = lock(&steps.viewer.shared).shown.levels[0].across[0].0;
        [right - 10.0, top + 10.0].map(|side| side as u16)
    }

    /// The view of `Benches` as it opens, or with this part of the way `left` to the second card, all risen to
    /// where it rests.
    pub(crate) fn benches(left: Option<f32>) -> Shown {
        let mut steps = standing_in(Benches, false);
        if let Some(left) = left {
            steps.select(peeks(&steps));
            steps.viewer.kept.glides(left);
            steps.viewer.draw();
            steps.viewer.hand_over(false);
        }
        rested(&steps)
    }

    /// The card that peeks takes a press though its pill has gone, as it is there to be seen; and the view then
    /// goes there in steps, each handed over, until it is there.
    #[test]
    fn a_page_glides_in_as_it_is_pressed() {
        let mut steps = standing_in(Benches, false);
        let start = Instant::now();
        let [x, y] = peeks(&steps);
        steps.gaze(Some([x - 200, y]), start);
        steps.viewer.watch(start);
        steps.gaze(None, start);
        steps.viewer.watch(start);
        steps.viewer.watch(start + Duration::from_secs(9));
        assert!(!lock(&steps.viewer.shared).shown.levels[0].pills[0].1);
        steps.select([x, y]);
        assert!(steps.viewer.kept.is_on_way() && steps.viewer.slides.from == 1.0);
        let mut last = lock(&steps.viewer.shared).shown.clone();
        for left in [0.6, 0.2, 0.0] {
            // As of a time to come, so much is left whenever this gets to it.
            steps.viewer.slides = Went { from: left, since: Duration::MAX };
            thread::sleep(steps.viewer.next_draw.saturating_duration_since(Instant::now()));
            steps.viewer.slide();
            let shown = lock(&steps.viewer.shared).shown.clone();
            assert!(!shown.is(&last) && shown.levels[0].ink != last.levels[0].ink, "{left}");
            assert_eq!(steps.viewer.kept.is_on_way(), left > 0.0);
            last = shown;
        }
    }

    /// As the app stops, what goes across is where it goes to: if it is on its way, and if it is only to set out.
    #[test]
    fn a_page_is_there_as_the_app_stops() {
        for is_out in [true, false] {
            let [ended, there] = [false, true].map(|was_there| {
                let mut steps = standing_in(Benches, false);
                let Viewer { shown, kept, .. } = &mut steps.viewer;
                let Laid { layout, view, .. } = shown.as_ref().unwrap();
                let (count, _) = view.targets()[3];
                layout.select(view, kept, Some(count));
                if is_out || was_there {
                    steps.viewer.draw();
                    assert!(steps.viewer.kept.is_on_way());
                }
                if was_there {
                    steps.viewer.kept.glides(0.0);
                    steps.viewer.draw();
                }
                let Steps { viewer, typing: (_giver, inputs), .. } = steps;
                let shared = viewer.shared.clone();
                let (shell, app) = pair(SocketType::SEQPACKET);
                drop(app);
                viewer.run(shell, &inputs);
                lock(&shared).shown.levels[0].ink.clone()
            });
            assert!(ended == there, "{is_out}");
        }
    }

    /// A pull goes on by a card, but not if it began on something to press; a swipe does wherever it is.
    #[test]
    fn a_pull_from_a_button_turns_no_page() {
        let mut steps = standing_in(Benches, false);
        let ([x, y], button) = (peeks(&steps), steps.target(2).1);
        for (at, pressed, goes) in [(button, true, false), ([x - 200, y], true, true), (button, false, true)] {
            steps.select(at);
            let swipe = |way| Input::Swipe { gaze: at.map(f32::from), way, pressed };
            steps.viewer.input(&mut steps.client, [swipe(Way::Down)], Instant::now()).unwrap();
            assert_eq!(steps.viewer.kept.is_on_way(), goes, "{at:?} {pressed}");
            steps.viewer.kept.glides(0.0);
            steps.viewer.input(&mut steps.client, [swipe(Way::Up)], Instant::now()).unwrap();
            steps.viewer.kept.glides(0.0);
        }
    }

    /// The view on the first panel of an app that asks for a name, at `place` on the glasses, and once the
    /// user picked the field or not, all risen to where it rests.
    pub(crate) fn asks(place: Option<panel::Place>, picked: bool) -> Shown {
        let mut steps = standing_in(joins_at(place), false);
        if picked {
            steps.press(0);
        }
        rested(&steps)
    }

    /// A key typed while a view is laid out for a panel of another size shows on the panel it was
    /// typed on.
    #[test]
    fn a_key_during_a_layout_shows_where_it_was_typed() {
        let mut steps = Steps::connecting(0, joins_at(Some(panel::Place::Side)));
        steps.viewer.sizes = sizes(ONE);
        steps.settle();
        steps.lay_out();
        let (shared, seen) = (steps.viewer.shared.clone(), Arc::new(Mutex::new(Vec::new())));
        let handed = seen.clone();
        steps.viewer.wake = Some(Arc::new(move || handed.lock().unwrap().extend(lock(&shared).shown.size())));
        steps.viewer.sizes = sizes(OTHER);
        steps.type_meanwhile(&[Key::Tab]);
        steps.lay_out();
        assert_eq!(*seen.lock().unwrap(), [ONE, OTHER]);
    }

    /// While an app sends a document a millisecond, its view is laid out at most
    /// once in `RELAYOUT`, and last of its latest document. Seen from the frames, a
    /// view handed over late is missed, never made up, so no load fails this.
    #[test]
    fn layouts_are_spaced_and_of_the_latest_document() {
        let root = Box::new(s4_rui::View::<()>::new(view::text(format!("ticks {TICKS}"))).into_protocol());
        let last = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let layout = Layout::new(&last, VIEWPORT);
        let last = levels(0, "ticker", &layout.draw(&mut Kept::default()), None);
        let (start, mut views) = (Instant::now(), Views::default());
        let mut server = connect(&mut views, "ticker", Ticker::default());
        let (mut seen, mut handovers) = (views.shown()[0].clone(), 0);
        until(&views, &mut [&mut server], |shown| {
            let now = shown[0].clone();
            handovers +=
                usize::from(!now.as_ref().zip(seen.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(&a.levels, &b.levels)));
            seen = now;
            seen.as_ref().is_some_and(|seen| *seen.levels == last[..])
        });
        let most = start.elapsed().as_millis() / RELAYOUT.as_millis() + 1;
        assert!((1..=most as usize).contains(&handovers), "{handovers} layouts in {:?}", start.elapsed());
    }

    /// Shows `demo`'s view on the first panel, until it is laid out.
    fn shown(views: &mut Views, demo: &Demo) -> Server {
        let mut server = connect(views, "demo", demo.clone());
        until(views, &mut [&mut server], |shown| says(shown, 0, "demo", None));
        server
    }

    /// Gives the view on the first panel `keys`, then turns `server` until its
    /// app's count and selected row are `state`.
    fn keyed(views: &mut Views, server: &mut Server, keys: &[Key], demo: &Demo, state: (i64, u64)) {
        for &key in keys {
            views.key(0, key, false);
        }
        until(views, &mut [server], |_| *demo.0.lock().unwrap() == state);
    }

    /// How far one went in, and back.
    struct Deep(u64);

    impl App for Deep {
        type Message = u64;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<u64> {
            let page = view::column().text(format!("{} deep", self.0));
            let out = self.0.checked_sub(1);
            let out = out.map(|to| panel::goes_back(view::button("Out", to), to).unwrap());
            s4_rui::View::new(out.into_iter().fold(page, |page, out| page.child(out)))
        }

        fn update(&mut self, to: u64, _cx: &mut Cx<u64>) {
            self.0 = to;
        }
    }

    /// An Escape goes back in an app that says what does, as far as that goes, and the view says whether it does.
    #[test]
    fn an_escape_goes_back_in_the_app() {
        let mut steps = Steps::new(Deep(2));
        for goes in [true, true, false, false] {
            let shown = lock(&steps.viewer.shared).shown.clone();
            assert_eq!(shown.goes_back, goes);
            steps.keys(&[Key::Escape]);
            steps.settle();
            steps.lay_out();
        }
    }

    /// Through the view's thread: Tab and Shift+Tab move the focus among the
    /// buttons, and Enter presses the one focused, the app's count going up, then
    /// down.
    #[test]
    fn keys_press_the_buttons_of_the_view_ahead() {
        let (mut views, demo) = (Views::default(), Demo::default());
        let mut server = shown(&mut views, &demo);
        keyed(&mut views, &mut server, &[Key::Tab, Key::Tab, Key::Enter], &demo, (1, 0));
        keyed(&mut views, &mut server, &[Key::BackTab, Key::Enter, Key::Enter], &demo, (-1, 0));
    }

    /// A press of `key` for a view that is the one ahead.
    fn faced(key: Key) -> Input {
        Input::Key { key, faced: true, repeat: false }
    }

    /// A view's thread's work, done in steps: its `Viewer` and `Client`, and the
    /// server of its app at the other end.
    struct Steps {
        viewer: Viewer,
        client: Client,
        server: Server,
        /// The keys typed while a layout is made: both their ends.
        typing: (Giver, Inputs),
    }

    impl Steps {
        /// The view of `app`, laid out once.
        fn new(app: impl App + Send) -> Steps {
            let mut steps = Steps::connected(app);
            steps.lay_out();
            steps
        }

        /// The view of `app`, its document taken but not laid out.
        fn connected(app: impl App + Send) -> Steps {
            Steps::connected_on(0, app)
        }

        /// The view of `app` on `panel`, its document taken but not laid out.
        fn connected_on(panel: usize, app: impl App + Send) -> Steps {
            let mut steps = Steps::connecting(panel, app);
            steps.settle();
            steps
        }

        /// The view of `app` on `panel`, and its shell's hello sent.
        fn connecting(panel: usize, app: impl App + Send) -> Steps {
            let (shell, view) = pair(SocketType::SEQPACKET);
            let client = Client::connect(shell, VIEWPORT, Offers { world: true, ..Offers::default() }).unwrap();
            let viewer = Viewer::new(panel, VIEWPORT, "app");
            Steps { viewer, client, server: Server::new(view, app).unwrap(), typing: inputs().unwrap() }
        }

        /// Types `keys` while the next layout is made.
        fn type_meanwhile(&self, keys: &[Key]) {
            assert!(keys.iter().all(|&key| self.typing.0.give(faced(key))));
        }

        /// Gives the view `keys`, which must not end it.
        fn keys(&mut self, keys: &[Key]) {
            self.viewer.input(&mut self.client, keys.iter().copied().map(faced), Instant::now()).unwrap();
            self.viewer.report(&mut self.client).unwrap();
        }

        /// Gives the view the gaze at `point`, by `now`.
        fn gaze(&mut self, point: Option<[u16; 2]>, now: Instant) {
            self.viewer.input(&mut self.client, [Input::Gaze(point.map(gaze_at))], now).unwrap();
        }

        /// Presses the glasses' select with the gaze at `point`.
        fn select(&mut self, point: [u16; 2]) {
            self.viewer
                .input(
                    &mut self.client,
                    [Input::Select { aim: gaze_at(point), keymap: None, at: Instant::now() }],
                    Instant::now(),
                )
                .unwrap();
            self.viewer.report(&mut self.client).unwrap();
        }

        /// Whether the pills of the only scroll show by `now`, and whether the view was handed over for that,
        /// which was not drawn again.
        fn pill(&mut self, now: Instant) -> (bool, bool) {
            let handed = |steps: &Steps| lock(&steps.viewer.shared).shown.levels.clone();
            let last = handed(self);
            assert!(!self.viewer.kept.changed());
            self.viewer.watch(now);
            let levels = handed(self);
            let mut pills = levels.iter().flat_map(|level| &level.pills);
            (pills.next().unwrap().1, !Arc::ptr_eq(&levels, &last))
        }

        /// Whether that is scrolled, but not to its end: it has two pills then.
        fn is_scrolled(&self) -> bool {
            lock(&self.viewer.shared).shown.levels[0].pills.len() == 2
        }

        /// Lets the gaze dwell until `now`.
        fn dwell(&mut self, now: Instant) {
            self.viewer.dwelt(now);
            self.viewer.report(&mut self.client).unwrap();
        }

        /// The `n`th target of the view as last drawn, in the order of the tree,
        /// and the middle of where it shows.
        fn target(&self, n: usize) -> (Target, [u16; 2]) {
            let (target, shown) = self.viewer.shown.as_ref().unwrap().view.targets()[n];
            let [[left, top], [right, bottom]] = shown.unwrap();
            (target, [(left + right) / 2.0, (top + bottom) / 2.0].map(|at| at as u16))
        }

        /// Turns the server, the view taking what it sends, a turn for each event
        /// that can be waiting.
        fn settle(&mut self) {
            for _ in 0..16 {
                assert_eq!(self.server.turn().unwrap(), ControlFlow::Continue(()));
                self.viewer.receive(&mut self.client).unwrap();
            }
        }

        /// Lays the view out, once the app has answered where that says it stands.
        fn goes(&mut self) {
            self.settle();
            self.viewer.resize(&mut self.client, Instant::now()).unwrap();
            self.settle();
            self.lay_out();
        }

        fn lay_out(&mut self) {
            self.viewer.lay_out(&mut self.client, &self.typing.1).unwrap();
            self.viewer.report(&mut self.client).unwrap();
        }

        /// The last event the app acknowledged.
        fn acknowledged(&self) -> u64 {
            self.client.acknowledged()
        }
    }

    /// Shows a picture, as someone's photo, until its button is pressed.
    struct Snapshot(Option<Picture>);

    impl App for Snapshot {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let page = view::column().button("Put away", ());
            s4_rui::View::new(match &self.0 {
                Some(photo) => page.child(view::avatar("Ada Moss", Tone::Neutral, Some(photo))),
                None => page.text("Nothing here"),
            })
        }

        fn update(&mut self, _put_away: (), _cx: &mut Cx<()>) {
            self.0 = None;
        }
    }

    /// A PNG of so many pixels, as far as anyone reads who does not show it.
    fn png(width: u32, height: u32) -> Picture {
        let sides = [width, height].map(u32::to_be_bytes).concat();
        Picture::png([b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..], &[0; 9]].concat()).unwrap()
    }

    fn file(of: &Picture) -> Bytes {
        Bytes(of.bytes().to_vec())
    }

    /// Names its picture as one of a single pixel, then as what it is.
    struct Misnamed(Picture);

    impl App for Misnamed {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let small = view::image_at::<()>(Id::root("small"), "Beans", &self.0);
            let mut small = s4_rui::View::new(small).into_protocol();
            small.props.insert("picture".into(), PictureRef { width: 1, height: 1, ..self.0.reference() }.into());
            let small = s4_rui::Node::from_protocol(small);
            s4_rui::View::new(view::column().child(small).child(view::image("Beans", &self.0)))
        }

        fn update(&mut self, _: (), _cx: &mut Cx<()>) {}
    }

    /// Names its pictures.
    struct Several(Vec<Picture>);

    impl App for Several {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let images = self.0.iter().map(|picture| view::image("Beans", picture));
            s4_rui::View::new(images.fold(view::column(), |page, image| page.child(image)))
        }

        fn update(&mut self, _: (), _cx: &mut Cx<()>) {}
    }

    /// A view keeps only so many pictures, however small, whatever the app sends; the log is for one that
    /// names more.
    #[test]
    fn a_view_has_room_for_so_many_pictures() {
        let most = u32::from(VIEW_FILES);
        let app: Vec<_> = (1..=most + 1).map(|width| png(width, 1)).collect();
        assert!(!Steps::connected(Several(app[1..].to_vec())).viewer.overfull);
        let mut steps = Steps::connected(Several(app.clone()));
        assert!(steps.viewer.overfull);
        steps.viewer.pictures.clear();
        let keep = |steps: &mut Steps, of: &Picture| steps.viewer.keep(&steps.client, of.reference(), file(of));
        let (last, first) = app.split_last().unwrap();
        assert!(first.iter().all(|picture| keep(&mut steps, picture)) && !keep(&mut steps, last));
        steps.viewer.pictures.remove(0);
        assert!(keep(&mut steps, last));
    }

    /// However small its pictures are, a view keeps only so many bytes of their files until they are read,
    /// and one let go of leaves its room to another.
    #[test]
    fn a_view_has_room_for_so_many_bytes_not_read() {
        let app = [1, 2, 3].map(|width| png(width, 1));
        let mut steps = Steps::connected(Several(app.to_vec()));
        steps.viewer.pictures.clear();
        let keep = |steps: &mut Steps, picture: &Picture, bytes: u64| {
            let mut file = file(picture);
            file.0.resize(bytes as usize, 0);
            steps.viewer.keep(&steps.client, picture.reference(), file)
        };
        assert!(keep(&mut steps, &app[0], UNREAD / 2) && keep(&mut steps, &app[1], UNREAD / 2));
        assert!(!steps.viewer.overfull);
        assert!(!keep(&mut steps, &app[2], 100) && steps.viewer.overfull);
        steps.viewer.pictures.remove(0);
        assert!(!keep(&mut steps, &app[2], UNREAD / 2 + 1) && keep(&mut steps, &app[2], UNREAD / 2));
    }

    /// The size a file says is the one that counts, whatever else its document names it with.
    #[test]
    fn a_picture_named_with_two_sizes_has_the_size_of_its_file() {
        for (size, kept) in [([2048, 1024], true), ([4096, 4096], false)] {
            let beans = png(size[0], size[1]);
            let mut steps = Steps::connected(Misnamed(beans.clone()));
            let named = named(&steps.client);
            assert_eq!(named.iter().map(|of| of.width).collect::<Vec<_>>(), [1, size[0]]);
            steps.viewer.pictures.clear();
            assert_eq!(steps.viewer.keep(&steps.client, named[0], file(&beans)), kept);
            let pictures: Vec<_> = steps.viewer.pictures.iter().map(|picture| picture.of).collect();
            assert_eq!(pictures, if kept { vec![beans.reference()] } else { Vec::new() });
            assert_eq!(steps.viewer.overfull, !kept);
        }
    }

    /// A picture is handed over once its file came, and let go of as the document names it no more.
    /// What came for one that is not named is not kept, nor what a view has no room for.
    #[test]
    fn a_view_keeps_the_pictures_its_document_names() {
        let beans = png(300, 200);
        let mut steps = Steps::connected(Snapshot(Some(beans.clone())));
        steps.lay_out();
        let handed = |steps: &Steps| {
            let shown = lock(&steps.viewer.shared).shown.clone();
            let [(place, picture)] = &shown.levels[0].pictures[..] else { panic!("{:?}", shown.levels[0].pictures) };
            assert_eq!(place.of, beans.reference());
            picture.clone()
        };
        steps.settle();
        let picture = Arc::downgrade(&handed(&steps).unwrap());
        assert_eq!(picture.upgrade().unwrap().of, beans.reference());
        let mut keep = |of: &Picture| steps.viewer.keep(&steps.client, of.reference(), file(of));
        assert!(!keep(&beans), "twice");
        assert!(!keep(&png(301, 200)), "not named");
        assert!(
            !steps.viewer.keep(&steps.client, beans.reference(), file(&png(301, 200))),
            "of another size than is named"
        );
        let large = png(4096, 1024);
        steps.viewer.pictures[0] = Arc::new(super::Picture::new(large.reference(), file(&large)).unwrap());
        assert!(!steps.viewer.keep(&steps.client, beans.reference(), file(&beans)), "no room");
        steps.viewer.pictures.clear();
        assert!(steps.viewer.keep(&steps.client, beans.reference(), file(&beans)));
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.lay_out();
        assert!(steps.viewer.pictures.is_empty() && picture.upgrade().is_none());
    }

    /// Its pictures, each on the screen of a thing of its own; the first is another once its button is pressed.
    struct Frames([Picture; 3]);

    impl App for Frames {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let (model, groups) = board();
            let body = Body::new(&model, &groups.each_ref()).unwrap();
            let frame = |picture: &Picture| {
                thing(&body, models::Pose::IDENTITY).unwrap().screen("front", view::image("Beans", picture))
            };
            let world = self.0[..2].iter().fold(world().unwrap(), |world, picture| world.child(frame(picture)));
            s4_rui::View::new(view::column().button("Next", ()).child(world))
        }

        fn update(&mut self, _next: (), _cx: &mut Cx<()>) {
            self.0.swap(0, 2);
        }
    }

    /// The frames have the picture of each thing's screen as its file came, and another in its place in the same world.
    #[test]
    fn things_have_pictures_as_these_come() {
        let [beans, peas, chard] = [1, 2, 3].map(|width| png(width, 1));
        let mut steps = Steps::connected(Frames([beans.clone(), peas.clone(), chard.clone()]));
        steps.lay_out();
        steps.settle();
        let world = |steps: &Steps| steps.viewer.shared.world().clone().unwrap();
        let of =
            |things: &Things| things.pictures.iter().filter_map(|on| Some(on.picture.as_ref()?.of)).collect::<Vec<_>>();
        let first = world(&steps);
        assert_eq!((of(&first), first.small.is_none()), (vec![beans.reference(), peas.reference()], true));
        assert!(first.iter().map(|thing| thing.node).eq(first.pictures.iter().map(|on| on.node)));
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        // The next one is still to come: its thing has none until then.
        let nodes = |things: &Things| things.pictures.iter().map(|on| on.node).collect::<Vec<_>>();
        assert_eq!(nodes(&world(&steps)), nodes(&first));
        let mut there = Things::new(false, []);
        assert!(!there.may_sway());
        there.pictures = first.pictures.clone();
        assert!(there.may_sway());
        steps.lay_out();
        steps.settle();
        let next = world(&steps);
        assert_eq!(of(&next), [chard.reference(), peas.reference()]);
        let second = |things: &Things| things.pictures[1].picture.clone().unwrap();
        assert!(next.are(&first) && Arc::ptr_eq(&second(&next), &second(&first)));
    }

    /// A press at a node that a patch has since changed is dropped, and the view
    /// goes on. A button whose label its presses change keeps the focus.
    #[test]
    fn a_stale_press_is_dropped() {
        let presses = Presses::default();
        let mut steps = Steps::new(presses.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 1);
        // Its button says so: what it means changed, and the view was not laid out again.
        let (focus, drawn) = (steps.viewer.kept.focus(), steps.viewer.shown.as_ref().unwrap().drawing);
        let press = UiEvent::Activate { node: focus.unwrap().node };
        assert!(matches!(steps.client.try_send(press, drawn), Err(Error::Stale)));
        let acknowledged = steps.acknowledged();
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(steps.acknowledged(), acknowledged, "nothing went");
        steps.lay_out();
        assert_eq!(steps.viewer.kept.focus(), focus);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 2);
    }

    /// What a press makes of the button of `Runs`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then {
        /// It has another label; and it declares the command itself.
        ChangedItsOwn,
        Changed,
        Disabled,
        Gone,
    }

    /// A button that runs a command, declared by the column it is in or by itself, and how often
    /// it was pressed.
    #[derive(Clone)]
    struct Runs(Then, Presses);

    impl App for Runs {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let (Runs(then, presses), go) = (self, Command::new("go", "Go", ()).unwrap());
            let (pressed, page) = (*presses.0.lock().unwrap(), view::column());
            let button = view::button(format!("pressed {pressed}"), ());
            let same = view::button("Go", ());
            let button = match then {
                Then::ChangedItsOwn => {
                    let button = button.command(go).unwrap().invoke("go").unwrap();
                    return s4_rui::View::new(page.child(button));
                }
                Then::Gone if pressed > 0 => return s4_rui::View::new(page.command(go).unwrap().text("Gone")),
                Then::Changed => button,
                Then::Disabled => same.disabled(pressed > 0),
                Then::Gone => same,
            };
            s4_rui::View::new(page.command(go).unwrap().child(button.invoke("go").unwrap()))
        }

        fn update(&mut self, press: (), cx: &mut Cx<()>) {
            self.1.update(press, cx);
        }
    }

    /// Nor does a press run the command that another node declares, once what was pressed has
    /// changed: it may mean something else by now, or nothing.
    #[test]
    fn a_stale_press_runs_no_command() {
        for (then, again) in [(Then::ChangedItsOwn, 2), (Then::Changed, 2), (Then::Disabled, 1), (Then::Gone, 1)] {
            let presses = Presses::default();
            let mut steps = Steps::new(Runs(then, presses.clone()));
            for _ in 0..2 {
                steps.keys(&[Key::Tab, Key::Enter]);
                steps.settle();
                assert_eq!(*presses.0.lock().unwrap(), 1, "{then:?}");
            }
            steps.lay_out();
            steps.keys(&[Key::Tab, Key::Enter]);
            steps.settle();
            assert_eq!(*presses.0.lock().unwrap(), again, "{then:?}");
        }
    }

    /// Names in rows, each with a button that takes it away, all of these alike. Each says
    /// which to take by its place; or, if they `run`, names the command of its place, which the
    /// page declares.
    #[derive(Clone)]
    struct Taken {
        run: bool,
        names: Arc<Mutex<Vec<&'static str>>>,
    }

    impl App for Taken {
        type Message = usize;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
            let id = |place| format!("take-{place}");
            let row = |(place, &name)| {
                let take = view::button("Take", place);
                let take = if self.run { take.invoke(&id(place)).unwrap() } else { take };
                view::row().text(name).child(take)
            };
            let rows = self.names.lock().unwrap().iter().enumerate().map(row).fold(view::column(), NodeBuilder::child);
            let take =
                |page: NodeBuilder<_>, place| page.command(Command::new(&id(place), "Take", place).unwrap()).unwrap();
            s4_rui::View::new((0..10).fold(view::column(), take).child(rows))
        }

        fn update(&mut self, place: usize, _cx: &mut Cx<usize>) {
            self.names.lock().unwrap().remove(place);
        }
    }

    /// Nor is a press on what is as it was, but may be in the place of another by now: the one
    /// taken is the one that the user saw beside the button.
    #[test]
    fn a_press_on_a_row_that_moved_takes_no_other() {
        for run in [false, true] {
            let names = Arc::new(Mutex::new(vec!["Beans", "Peas", "Kale"]));
            let mut steps = Steps::new(Taken { run, names: names.clone() });
            for keys in [&[Key::Tab, Key::Enter, Key::Enter][..], &[Key::Enter]] {
                steps.keys(keys);
                steps.settle();
                assert_eq!(*names.lock().unwrap(), ["Peas", "Kale"], "{run}");
            }
            assert!(steps.viewer.changed);
            steps.lay_out();
            steps.keys(&[Key::Enter]);
            steps.settle();
            assert_eq!(*names.lock().unwrap(), ["Kale"], "{run}");
        }
    }

    /// Two buttons, each named by how often it was pressed, and where the app was told the
    /// focus is, as the tests see it.
    #[derive(Clone, Default)]
    struct Focuses(Arc<Mutex<Vec<Option<NodeId>>>>, [u32; 2]);

    impl App for Focuses {
        type Message = Result<usize, Option<NodeId>>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Self::Message> {
            let button = |column: s4_rui::NodeBuilder<_>, n: usize| column.button(format!("{}", self.1[n]), Ok(n));
            s4_rui::View::new([0, 1].into_iter().fold(view::column(), button)).on_focus(Err)
        }

        fn update(&mut self, message: Self::Message, _cx: &mut Cx<Self::Message>) {
            match message {
                Ok(n) => self.1[n] += 1,
                Err(focus) => self.0.lock().unwrap().push(focus),
            }
        }
    }

    /// The app is told where the focus is once there is room for it, and again once it is
    /// laid out if its node changed on the way.
    #[test]
    fn the_focus_is_told_at_last() {
        let focuses = Focuses::default();
        let mut steps = Steps::new(focuses.clone());
        let told = || focuses.0.lock().unwrap().last().copied().flatten();
        let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
        while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
        steps.keys(&[Key::Tab]);
        let [first, second] = [0, 1].map(|n| Some(steps.target(n).0.node));
        while steps.viewer.kept.report().is_some() {
            assert_eq!(told(), None);
            steps.settle();
            steps.viewer.report(&mut steps.client).unwrap();
        }
        while told() != first {
            steps.settle();
        }
        // The second's press, then the focus on it told, before the shell has what it did.
        steps.keys(&[Key::Tab, Key::Enter, Key::BackTab]);
        assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
        steps.keys(&[Key::Tab]);
        steps.settle();
        assert_eq!(told(), first, "dropped as stale");
        steps.lay_out();
        steps.settle();
        assert_eq!(told(), second);
    }

    /// A switch shows what it is turned to as it is pressed, and until its app answers.
    /// Once the app lets it, it goes on so, with no moment between that shows it as it was;
    /// if the app does not, it shows what it was, though the app sends no document.
    #[test]
    fn a_switch_turns_at_once() {
        let switch = Switch::default();
        let mut steps = Steps::new(switch.clone());
        let shown = |steps: &Steps| {
            let levels = lock(&steps.viewer.shared).shown.levels.clone();
            levels.iter().flat_map(|level| &level.solid).any(|vertex| vertex.color == Role::Accent.color())
        };
        steps.keys(&[Key::Tab, Key::Enter]);
        assert!(shown(&steps));
        steps.settle();
        assert!(!shown(&steps), "refused");
        switch.0.lock().unwrap().1 = true;
        steps.keys(&[Key::Enter]);
        assert!(shown(&steps));
        steps.settle();
        assert!(steps.viewer.changed && shown(&steps), "answered, and not laid out");
        steps.lay_out();
        assert!(shown(&steps));
        // Pressed twice before the app answers, it is turned and turned back.
        steps.keys(&[Key::Enter, Key::Space]);
        assert!(shown(&steps));
        steps.settle();
        assert_eq!(switch.0.lock().unwrap().2, [true, true, false, true]);
        assert!(shown(&steps));
    }

    /// Two halves of a page, the share of the first, which it takes from the user or not, and where it stands.
    #[derive(Clone)]
    struct Halves(f64, bool, Option<panel::Place>);

    impl App for Halves {
        type Message = f64;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<f64> {
            let [beds, notes] = ["Beds", "Notes"].map(view::text);
            let halves = view::splitter(beds, notes, self.0, 0.1, |ratio| ratio).build();
            s4_rui::View::new(match self.2 {
                Some(_) => standing(view::column().child(halves), self.2).build(),
                None => halves,
            })
        }

        fn update(&mut self, ratio: f64, _cx: &mut Cx<f64>) {
            if self.1 {
                self.0 = ratio;
            }
        }
    }

    /// The line of a splitter moves as the user sets it, before the app answers. It stays there if the app
    /// takes that, and goes back if not, though the app sends no document. Each time one layout is made, also
    /// if the user does something meanwhile; and none while the line is in hand.
    #[test]
    fn a_line_moves_at_once() {
        for takes in [true, false] {
            let mut steps = Steps::new(Halves(0.5, takes, None));
            let left = |steps: &Steps| steps.target(0).1[0];
            let is_due = |steps: &Steps| steps.viewer.lays_out_at().is_some();
            let was = left(&steps);
            steps.keys(&[Key::Tab, Key::Enter, Key::Right]);
            let moved = left(&steps);
            assert!(moved > was && !is_due(&steps), "{moved} {was}");
            steps.keys(&[Key::Enter]);
            assert!(is_due(&steps) && left(&steps) == moved);
            steps.type_meanwhile(&[Key::Enter, Key::Escape]);
            steps.lay_out();
            assert!(left(&steps).abs_diff(moved) <= 1 && !is_due(&steps));
            steps.settle();
            assert!(is_due(&steps));
            steps.lay_out();
            let ends = if takes { moved } else { was };
            assert!(left(&steps).abs_diff(ends) <= 1 && !is_due(&steps));
        }
    }

    /// A select on the grip takes the line, which then goes with the look, but not with the head's tremble,
    /// and stays where the look leaves the panel. The next select sets it, wherever it is, and the app is told
    /// once. A press beside the panel and a picture that is gone put it back, and the app is told nothing.
    /// Meanwhile no layout is due.
    #[test]
    fn a_line_in_hand_goes_with_the_look() {
        let ends = [None, Some(Input::PutBack), Some(Input::Seen(false)), Some(faced(Key::Escape))];
        for end in ends {
            let mut steps = Steps::new(Halves(0.5, true, None));
            let (grip, [x, y]) = steps.target(0);
            let told = steps.acknowledged();
            steps.select([x, y]);
            let now = Instant::now();
            steps.gaze(Some([x + 170, y]), now);
            steps.gaze(Some([x + 260, y]), now);
            let held = steps.target(0).1;
            assert!(held[0] > x + 200 && held[1] == y, "{held:?}");
            let trembles = Aim { gaze: [f32::from(x) + 200.0, f32::from(y)], ..gaze_at([x + 260, y]) };
            steps.viewer.input(&mut steps.client, [Input::Gaze(Some(trembles))], now).unwrap();
            steps.gaze(None, now);
            assert_eq!((steps.target(0).1, steps.viewer.kept.focus()), (held, Some(grip)));
            steps.settle();
            assert_eq!(steps.acknowledged(), told + 1, "the focus alone");
            assert!(steps.viewer.lays_out_at().is_none());
            match end {
                None => steps.select([x + 260, y - 100]),
                Some(end) => steps.viewer.input(&mut steps.client, [end], now).unwrap(),
            }
            assert!(!steps.viewer.kept.holds_line());
            assert_eq!(steps.target(0).1, if end.is_none() { held } else { [x, y] }, "{end:?}");
            assert_eq!(steps.viewer.lays_out_at().is_some(), end.is_none());
            steps.viewer.report(&mut steps.client).unwrap();
            steps.settle();
            assert_eq!(steps.acknowledged(), told + 1 + u64::from(end.is_none()));
        }
    }

    /// The line in hand of a view whose app stopped is back where it was in what the view shows then.
    #[test]
    fn a_line_in_hand_is_back_as_the_app_stops() {
        let mut steps = Steps::new(Halves(0.5, true, None));
        let shown = |shared: &Shared| lock(shared).shown.levels[0].solid.clone();
        steps.keys(&[Key::Tab]);
        let was = shown(&steps.viewer.shared);
        steps.keys(&[Key::Enter, Key::Right, Key::Right]);
        let Steps { viewer, typing: (_giver, inputs), .. } = steps;
        let shared = viewer.shared.clone();
        assert!(shown(&shared) != was);
        let (shell, app) = pair(SocketType::SEQPACKET);
        drop(app);
        viewer.run(shell, &inputs);
        assert!(lock(&shared).ended && shown(&shared) == was);
    }

    /// A list is one stop, entered at its selected row; the arrows walk its rows,
    /// stopping at the ends, and Enter selects the one focused.
    #[test]
    fn keys_select_the_rows_of_a_list() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        for (keys, state) in [
            (&[Key::Tab, Key::Tab, Key::Tab, Key::Down, Key::Down, Key::Enter][..], (0, 2)),
            (&[Key::Up; 6][..], (0, 2)),
            (&[Key::Enter], (0, 0)),
            (&[Key::Tab, Key::Enter], (-1, 0)),
            (&[Key::BackTab, Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Enter], (-1, 5)),
        ] {
            steps.keys(keys);
            steps.settle();
            assert_eq!(*demo.0.lock().unwrap(), state, "{keys:?}");
        }
        // Laid out again with row 5 selected, the list is entered there.
        steps.lay_out();
        steps.keys(&[Key::Tab, Key::BackTab, Key::Down, Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (-1, 6));
    }

    /// The focus stays on a button, or a row, through the patches its presses
    /// bring, laid out again.
    #[test]
    fn the_focus_stays_through_the_app_s_changes() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        for (keys, state) in
            [(&[Key::Tab, Key::Tab, Key::Enter][..], (1, 0)), (&[Key::Tab, Key::Down, Key::Enter], (1, 1))]
        {
            steps.keys(keys);
            steps.settle();
            assert_eq!(*demo.0.lock().unwrap(), state);
            let focus = steps.viewer.kept.focus();
            steps.lay_out();
            assert_eq!(steps.viewer.kept.focus(), focus);
        }
        steps.keys(&[Key::Down, Key::Enter, Key::BackTab, Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (2, 2));
    }

    /// A first button that the app focuses at its start, and one that hides
    /// itself when pressed.
    #[derive(Default)]
    struct Hides(bool);

    impl App for Hides {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let column = view::column().child(view::button_at(Id::root("first"), "first", ()));
            s4_rui::View::new(if self.0 { column } else { column.button("hide", ()) })
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            self.0 = true;
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("first"));
        }
    }

    /// The focus starts where the document says; once the user's target is gone,
    /// it is on none, not where the document said.
    #[test]
    fn a_target_gone_leaves_no_focus() {
        let mut steps = Steps::new(Hides::default());
        let first = steps.viewer.kept.focus();
        assert!(matches!(first, Some(Target { part: Part::Whole, .. })));
        steps.keys(&[Key::Tab]);
        assert!(steps.viewer.kept.focus().is_some() && steps.viewer.kept.focus() != first);
        steps.keys(&[Key::Enter]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.kept.focus(), None);
    }

    /// A first button that the app focuses at its start, and a second, keyed,
    /// whose presses remove the first; how often it was pressed, as the tests
    /// see it.
    #[derive(Clone, Default)]
    struct Removes(Arc<Mutex<u32>>);

    impl App for Removes {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let first = (*self.0.lock().unwrap() == 0).then(|| view::button_at(Id::root("first"), "first", ()));
            let column = first.into_iter().fold(view::column(), |column, first| column.child(first));
            s4_rui::View::new(column.child(view::button_at(Id::root("second"), "second", ())))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            *self.0.lock().unwrap() += 1;
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("first"));
        }
    }

    /// When the node the document focused goes, and the document's focus with
    /// it, the user's focus stays where it is.
    #[test]
    fn the_document_s_focus_gone_leaves_the_user_s() {
        let removes = Removes::default();
        let mut steps = Steps::new(removes.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(steps.client.documents().document().unwrap().focus, None);
        let second = steps.viewer.kept.focus();
        steps.lay_out();
        assert_eq!(steps.viewer.kept.focus(), second);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*removes.0.lock().unwrap(), 2);
    }

    /// A key typed while a layout is made is taken as the user saw the view
    /// before: a press at a node the new document changed is dropped.
    #[test]
    fn keys_typed_during_a_layout_are_of_the_view_before() {
        let presses = Presses::default();
        let mut steps = Steps::new(presses.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.type_meanwhile(&[Key::Enter]);
        steps.lay_out();
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 1);
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*presses.0.lock().unwrap(), 2);
    }

    /// Forty buttons in a column, more than the panel shows, and those pressed,
    /// as the tests see them.
    #[derive(Clone, Default)]
    struct Buttons(Arc<Mutex<Vec<usize>>>);

    impl App for Buttons {
        type Message = usize;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<usize> {
            s4_rui::View::new((0..40).fold(view::column(), |column, n| column.button(format!("button {n}"), n)))
        }

        fn update(&mut self, n: usize, _cx: &mut Cx<usize>) {
            self.0.lock().unwrap().push(n);
        }
    }

    /// A focused target that does not show is not pressed.
    #[test]
    fn a_target_that_does_not_show_is_not_pressed() {
        let buttons = Buttons::default();
        let mut steps = Steps::new(buttons.clone());
        steps.keys(&[Key::BackTab, Key::Enter]);
        steps.settle();
        let shown = steps.viewer.shown.as_ref().unwrap();
        let (last, at) = *shown.view.targets().last().unwrap();
        assert_eq!((Some(last), at), (steps.viewer.kept.focus(), None));
        assert_eq!(*buttons.0.lock().unwrap(), []);
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        assert_eq!(*buttons.0.lock().unwrap(), [0]);
    }

    /// A view on `panel` given its `inputs`, with no thread.
    fn unserved(panel: usize, inputs: Giver) -> AppView {
        let shared = Viewer::new(panel, VIEWPORT, "app").shared;
        AppView {
            app: "app".into(),
            shared,
            inputs,
            told: None,
            told_behind: None,
            told_system: None,
            told_sizes: (Sizes::default(), false),
            left: false,
            ahead: false,
            says_lost: false,
            hides_focus: false,
            asked: None,
            told_asked: 0,
            warned: false,
            runs: true,
            spent: Duration::ZERO,
        }
    }

    /// The view ahead is told the gaze as it comes, leaves, or moves `GAZE_MOVES`
    /// pixels from where it was told; a view the user turned from is told it did, and that so they let go of a
    /// line in hand; and a
    /// view that had too many inputs waiting is told once it has room.
    #[test]
    fn the_gaze_is_told_as_it_moves() {
        let mut views = Views::default();
        let [two, three] = [2, 3].map(|panel| {
            let (inputs, taken) = inputs().unwrap();
            views.views[panel] = Some(unserved(panel, inputs));
            taken
        });
        views.gaze(2, None);
        // That each is one of two.
        for view in [&two, &three] {
            assert_eq!(view.take().unwrap(), [Input::Sizes(Sizes::default(), true)]);
        }
        let at = |at| Some(Aim::from(at));
        for point in [[100.0, 200.0], [103.9, 197.5], [97.0, 203.0], [104.0, 200.0]] {
            views.gaze(2, at(point));
        }
        assert_eq!(two.take().unwrap(), [[100.0, 200.0], [104.0, 200.0]].map(|point| Input::Gaze(at(point))));
        // It moves as far without the head's tremble alone.
        let [near, far] = [3.0, 5.0].map(|x| Aim { gaze: [104.0, 200.0], steady: [104.0 + x, 200.0] });
        for aim in [near, far] {
            views.gaze(2, Some(aim));
        }
        assert_eq!(two.take().unwrap(), [Input::Gaze(Some(far))]);
        let ten = at([10.0; 2]);
        views.gaze(3, ten);
        assert_eq!(two.take().unwrap(), [Input::PutBack, Input::Gaze(None)]);
        assert_eq!(three.take().unwrap(), [Input::Gaze(ten)]);
        views.gaze(3, None);
        views.gaze(3, None);
        assert_eq!(three.take().unwrap(), [Input::Gaze(None)]);
        // Full, then emptied.
        let tab = faced(Key::Tab);
        while views.views[3].as_ref().unwrap().inputs.give(tab) {}
        assert!(!views.gaze(3, ten));
        let mut waiting = Vec::new();
        while let inputs @ [_, ..] = &three.take().unwrap()[..] {
            waiting.extend_from_slice(inputs);
        }
        assert!(waiting.iter().all(|&input| input == tab), "the gaze did not fit");
        views.gaze(3, ten);
        assert_eq!(three.take().unwrap(), [Input::Gaze(ten)]);
    }

    /// The gaze moves the focus to a target it rests on for `DWELL`, which is
    /// reported once; held there, or moved within it, it does nothing more, and
    /// it never presses. A key's move then holds until the gaze rests on another
    /// target; one it leaves before then is not focused.
    #[test]
    fn the_gaze_focuses_what_it_rests_on() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ([(minus, at_minus), (plus, at_plus)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        let (reported, after) = (steps.acknowledged(), |dwells: u32| start + dwells * DWELL);
        assert_eq!(steps.viewer.kept.focus(), None);
        steps.gaze(Some(at_plus), start);
        // A key that moves nothing leaves the gaze dwelling.
        steps.keys(&[Key::Down]);
        steps.dwell(after(1) - Duration::from_millis(1));
        assert_eq!(steps.viewer.kept.focus(), None);
        steps.dwell(after(1));
        assert_eq!(steps.viewer.kept.focus(), Some(plus));
        let [x, y] = at_plus;
        steps.gaze(Some([x + 3, y + 2]), after(2));
        // Off it and back on: dwelt on again, focused already, with nothing to wait for.
        steps.gaze(None, after(3));
        steps.gaze(Some(at_plus), after(3));
        steps.dwell(after(4));
        assert_eq!(steps.viewer.dwell, None);
        steps.dwell(after(10));
        steps.settle();
        assert_eq!((steps.viewer.kept.focus(), steps.acknowledged()), (Some(plus), reported + 1));
        // Tab moves the focus on, to the list, and the gaze on + leaves it there.
        steps.keys(&[Key::Tab]);
        let list = steps.viewer.kept.focus();
        assert!(matches!(list, Some(Target { part: Part::Item(_), .. })));
        steps.gaze(Some(at_plus), after(11));
        steps.dwell(after(20));
        assert_eq!(steps.viewer.kept.focus(), list);
        // On − too briefly, then long enough.
        steps.gaze(Some(at_minus), after(21));
        steps.gaze(None, after(21) + DWELL / 2);
        steps.dwell(after(30));
        assert_eq!(steps.viewer.kept.focus(), list);
        steps.gaze(Some(at_minus), after(31));
        steps.dwell(after(32));
        assert_eq!(steps.viewer.kept.focus(), Some(minus));
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (0, 0), "nothing was pressed");
    }

    /// The gaze on a list's row focuses the list there, and Enter selects it.
    #[test]
    fn the_gaze_focuses_a_list_s_row() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ((row, at), start) = (steps.target(5), Instant::now());
        assert_eq!(row.part, Part::Item(3));
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(row));
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(*demo.0.lock().unwrap(), (0, 3));
    }

    /// The glasses' select presses the target at the point it says at once, with no dwell,
    /// though the gaze was told elsewhere and a key moved the focus; at a text or a blank
    /// place, it presses nothing, and the focus stays.
    #[test]
    fn a_select_presses_what_is_looked_at() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ((minus, at_minus), (plus, at_plus), now) = (steps.target(0), steps.target(1), Instant::now());
        let select = |steps: &mut Steps, point: [u16; 2]| {
            steps
                .viewer
                .input(&mut steps.client, [Input::Select { aim: gaze_at(point), keymap: None, at: now }], now)
                .unwrap();
            steps.settle();
            (steps.viewer.kept.focus(), demo.0.lock().unwrap().0)
        };
        steps.keys(&[Key::Tab]);
        steps.gaze(Some(at_plus), now);
        assert_eq!(steps.viewer.kept.focus(), Some(minus));
        assert_eq!(select(&mut steps, at_plus), (Some(plus), 1));
        assert_eq!(select(&mut steps, at_minus), (Some(minus), 0));
        for nothing in [[5, 5], [1200, at_plus[1]]] {
            assert_eq!(select(&mut steps, nothing), (Some(minus), 0));
        }
        steps.gaze(None, now);
        assert_eq!(select(&mut steps, at_plus), (Some(plus), 1));
    }

    /// A select on a row near the end of what shows leaves the list as it is, and one on the
    /// pill there scrolls it, again and again until its end, and then does nothing while the
    /// gaze stays.
    #[test]
    fn a_select_scrolls_by_a_pill() {
        let mut steps = Steps::new(Rows);
        let now = Instant::now();
        let shown = |steps: &Steps| {
            let targets = steps.viewer.shown.as_ref().unwrap().view.targets().iter();
            targets.filter(|(_, shown)| shown.is_some()).copied().collect::<Vec<_>>()
        };
        let mut select = |point: [u16; 2]| {
            steps
                .viewer
                .input(&mut steps.client, [Input::Select { aim: gaze_at(point), keymap: None, at: now }], now)
                .unwrap();
            steps.settle();
            shown(&steps)
        };
        let middle = |rect: Rect| [0, 1].map(|axis| ((rect[0][axis] + rect[1][axis]) / 2.0) as u16);
        let first = select([5, 5]);
        let [.., (row, Some([[left, top], _])), (pill, Some(at_pill))] = first[..] else { panic!("{first:?}") };
        assert_eq!((row.part, pill.part), (Part::Item(first.len() as u64 - 2), Part::Scroll(Way::Down)));
        assert_eq!(select([left as u16 + 9, top as u16 + 9]), first);
        let mut last = first;
        for _ in 0..6 {
            let next = select(middle(at_pill));
            assert!(next.iter().any(|(target, _)| *target == pill), "{next:?}");
            last = next;
        }
        assert!(last.iter().any(|(target, _)| target.part == Part::Item(39)));
        assert_eq!(select(middle(at_pill)), last);
        let beside = [at_pill[0][0] as u16 + 40, middle(at_pill)[1]];
        assert!(select(beside).iter().all(|(target, _)| *target != pill), "it goes with the gaze");
        let pressed = steps.viewer.kept.focus().map(|target| target.part);
        assert_eq!(pressed, Some(Part::Item(39)), "the row beside it");
    }

    /// Who presses on at one place on the strip of a pill, in its middle or at its side, with the gaze there all the
    /// time or a finger lifted each time, presses nothing by once too often; but does once they mean what is there, and
    /// at once in the row above the strip.
    #[test]
    fn a_press_too_many_presses_no_row() {
        let ways = [0.5, 0.1].into_iter().flat_map(|across| [(across, true), (across, false)]);
        for ((across, is_lifted), above) in ways.flat_map(|way| [(way, true), (way, false)]) {
            let mut steps = Steps::new(Rows);
            let (_, Some([[left, top], [right, bottom]])) =
                *steps.viewer.shown.as_ref().unwrap().view.targets().last().unwrap()
            else {
                panic!()
            };
            let at = [left + across * (right - left), (top + bottom) / 2.0].map(|along| along as u16);
            let mut press = |at| {
                steps.select(at);
                if is_lifted {
                    steps.gaze(None, Instant::now());
                }
                (steps.viewer.kept.focus().unwrap().part, steps.viewer.ends.is_some())
            };
            let pages = (1..).find(|_| press(at) == (Part::Scroll(Way::Down), true)).unwrap();
            assert!(pages > 1, "{pages}");
            if above {
                assert_eq!(press([at[0], top as u16 - 5]).0, Part::Item(38), "{across} {is_lifted}");
                continue;
            }
            assert_eq!(press(at).0, Part::Scroll(Way::Down), "{across} {is_lifted}");
            assert_eq!(press([at[0] + 100, at[1]]).0, Part::Item(39), "{across} {is_lifted}");
        }
    }

    /// A field for a name, a button and another field, and what the app got, as the tests see
    /// it: each text typed, and each submitted. Its fields are as `kind` makes them. It takes a
    /// text as `takes` makes it, and may change what its field is for at the first. If it `ticks`, a count
    /// over them goes up by itself every few ms.
    #[derive(Clone)]
    struct Names {
        kind: fn(Field<Got>) -> Field<Got>,
        got: Arc<Mutex<(Vec<String>, Vec<String>)>>,
        name: String,
        takes: fn(String) -> String,
        changes: bool,
        ticks: Option<u32>,
        /// Whether it asks for the focus on the name at its start.
        asks: bool,
    }

    #[derive(Clone)]
    enum Got {
        Typed(String),
        Submitted,
        Ticks,
    }

    impl Names {
        fn new(takes: fn(String) -> String) -> Names {
            let (got, name) = (Arc::default(), String::new());
            Names { kind: |field| field, got, name, takes, changes: false, ticks: None, asks: false }
        }

        /// The texts typed, and those submitted.
        fn got(&self) -> (Vec<String>, Vec<String>) {
            self.got.lock().unwrap().clone()
        }
    }

    impl App for Names {
        type Message = Got;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Got> {
            let field = |id, value: &str| {
                let field = view::field(value, Got::Typed).on_submit(Got::Submitted).with_id(Id::root(id));
                (self.kind)(field)
            };
            let changed = self.changes && !self.got().0.is_empty();
            let name = field("name", &self.name).placeholder(if changed { "Town" } else { "Name" });
            let column = self.ticks.iter().fold(view::column(), |column, ticks| column.text(ticks.to_string()));
            s4_rui::View::new(column.child(name).button("Next", Got::Submitted).child(field("last", "")))
        }

        fn update(&mut self, got: Got, _cx: &mut Cx<Got>) {
            let (typed, submitted) = &mut *self.got.lock().unwrap();
            match got {
                Got::Typed(text) => {
                    typed.push(text.clone());
                    self.name = (self.takes)(text);
                }
                Got::Submitted => submitted.push(self.name.clone()),
                Got::Ticks => self.ticks = self.ticks.map(|ticks| ticks + 1),
            }
        }

        fn subscriptions(&self) -> Subscriptions<Got> {
            let subscriptions = Subscriptions::new();
            if self.ticks.is_some() { subscriptions.timer("tick", 4, |_| Got::Ticks) } else { subscriptions }
        }

        fn start(&mut self, cx: &mut Cx<Got>) {
            if self.asks {
                cx.focus(Id::root("name"));
            }
        }
    }

    /// The keys that type `text`.
    pub(crate) fn typing(text: &str) -> Vec<Key> {
        text.chars().map(Key::Char).collect()
    }

    /// Whether the view as last drawn shows `text`, on a line.
    fn shows(steps: &Steps, text: &str) -> bool {
        let glyphs: Vec<_> = panels::quads(text, 1.0, [0.0; 2], Role::Text.color()).map(|quad| quad.uv).collect();
        let ink = &steps.viewer.shown.as_ref().unwrap().view.levels()[0].ink;
        ink.windows(glyphs.len()).any(|quads| quads.iter().map(|quad| quad.uv).eq(glyphs.iter().copied()))
    }

    /// What is typed shows though the app is slow, and stays through the documents it sends of
    /// what it had until then; it gets every text, and what is submitted whole.
    #[test]
    fn what_is_typed_stays_until_a_slow_app_has_it() {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        assert!(shows(&steps, "Name"));
        steps.keys(&[Key::Tab]);
        for text in ["A", "Ad", "Ada"] {
            steps.keys(&typing(&text[text.len() - 1..]));
            assert!(shows(&steps, text));
        }
        // The focus told, and the first text.
        for _ in 0..2 {
            assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
        }
        steps.viewer.receive(&mut steps.client).unwrap();
        steps.lay_out();
        assert_eq!(names.got().0, ["A"]);
        assert!(shows(&steps, "Ada"));
        steps.keys(&[Key::Left, Key::Backspace, Key::Enter]);
        assert!(shows(&steps, "Aa"));
        steps.settle();
        assert!(shows(&steps, "Aa"), "answered, and not laid out");
        steps.lay_out();
        assert!(shows(&steps, "Aa"));
        assert_eq!(names.got(), (["A", "Ad", "Ada", "Aa"].map(String::from).to_vec(), vec!["Aa".into()]));
        // The caret is where it was.
        steps.keys(&typing("v"));
        assert!(shows(&steps, "Ava"));
    }

    /// Once the app has had what was typed its own word shows, and the user goes on from it:
    /// of an app that refuses it, though it sends no document, and of one that changes it.
    #[test]
    fn an_app_has_the_last_word_on_what_is_typed() {
        let mut steps = Steps::new(Names::new(|_| String::new()));
        steps.keys(&[&[Key::Tab], &typing("Ada")[..]].concat());
        assert!(shows(&steps, "Ada"));
        steps.settle();
        assert!(shows(&steps, "Name") && !shows(&steps, "A"));
        let names = Names::new(|text| text.trim().to_uppercase() + "!");
        let mut steps = Steps::new(names.clone());
        steps.keys(&[&[Key::Tab], &typing("ada ")[..]].concat());
        steps.settle();
        steps.lay_out();
        assert!(shows(&steps, "ADA!"));
        steps.keys(&typing("b"));
        steps.settle();
        assert_eq!(names.got().0.last().unwrap(), "ADA!b");
    }

    /// An app need not take a field's Enter: the view goes on.
    #[test]
    fn a_field_need_not_be_submitted() {
        struct Plain(Arc<Mutex<Vec<String>>>);
        impl App for Plain {
            type Message = String;

            fn view(&self, _context: &ViewContext) -> s4_rui::View<String> {
                let text = self.0.lock().unwrap().last().cloned().unwrap_or_default();
                s4_rui::View::new(view::column().child(view::field(text, |text| text)))
            }

            fn update(&mut self, text: String, _cx: &mut Cx<String>) {
                self.0.lock().unwrap().push(text);
            }
        }
        let got = Arc::default();
        let mut steps = Steps::new(Plain(Arc::clone(&got)));
        for keys in [&[Key::Tab, Key::Char('A')][..], &[Key::Enter], &[Key::Char('d')]] {
            steps.keys(keys);
            steps.settle();
            steps.lay_out();
        }
        steps.keys(&[Key::Enter, Key::Char('a')]);
        steps.settle();
        assert_eq!(*got.lock().unwrap(), ["A", "Ad", "Ada"]);
        assert!(shows(&steps, "Ada"));
    }

    /// What there was no room to send is sent once there is, as it is then, and is not
    /// submitted before.
    #[test]
    fn what_is_typed_is_sent_at_last() {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        steps.keys(&[Key::Tab]);
        let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
        while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
        steps.keys(&[&typing("Ada")[..], &[Key::Enter]].concat());
        assert!(shows(&steps, "Ada"));
        while steps.viewer.kept.report().is_some() {
            assert_eq!(names.got(), Default::default());
            steps.settle();
            steps.viewer.report(&mut steps.client).unwrap();
        }
        while names.got().0.is_empty() {
            steps.settle();
        }
        assert_eq!(names.got(), (vec!["Ada".into()], vec![]));
        steps.keys(&[Key::Enter]);
        steps.settle();
        assert_eq!(names.got().1, ["Ada"]);
    }

    /// A value given while there was no room is sent once the app made some, though it says
    /// that it had what came before.
    #[test]
    fn a_value_is_sent_at_last() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        steps.keys(&[Key::Tab, Key::Tab, Key::Tab, Key::Down]);
        steps.settle();
        let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
        let mut waiting = 0;
        while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {
            waiting += 1;
        }
        steps.keys(&[Key::Enter]);
        assert!(steps.viewer.kept.is_due());
        // The app takes one at a turn.
        for _ in 0..=waiting {
            steps.settle();
            steps.viewer.report(&mut steps.client).unwrap();
        }
        assert_eq!(demo.0.lock().unwrap().1, 1);
    }

    /// A switch turned while there was no room, whose place another just like it takes before
    /// there is, turns neither: not as the app's change comes, nor once that is laid out.
    #[test]
    fn a_value_is_never_sent_to_another_in_its_place() {
        let alike = Alike(Arc::new(Mutex::new((vec![0, 1, 2], Vec::new()))));
        let mut steps = Steps::new(alike.clone());
        steps.keys(&[Key::Tab, Key::Enter]);
        let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
        // The focus and the press on Drop wait first, and the app takes one at a turn.
        let first = 2;
        let mut waiting = first;
        while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {
            waiting += 1;
        }
        steps.keys(&[Key::Tab, Key::Tab, Key::Enter]);
        assert!(steps.viewer.kept.is_due());
        for turn in 0..=waiting {
            if turn == first {
                assert!(steps.viewer.changed && alike.0.lock().unwrap().0 == [1, 2]);
                steps.lay_out();
            }
            assert_eq!(steps.server.turn().unwrap(), ControlFlow::Continue(()));
            steps.viewer.receive(&mut steps.client).unwrap();
            steps.viewer.report(&mut steps.client).unwrap();
        }
        assert!(!steps.viewer.kept.is_due());
        steps.settle();
        assert!(alike.0.lock().unwrap().1.is_empty());
    }

    /// What is typed for a field is never sent to what takes its place: a field that asks for
    /// something else shows its own text.
    #[test]
    fn a_field_that_changes_drops_what_was_typed() {
        let names = Names { changes: true, ..Names::new(|_| String::new()) };
        let mut steps = Steps::new(names.clone());
        steps.keys(&[Key::Tab, Key::Char('A'), Key::Char('d')]);
        steps.settle();
        steps.keys(&typing("a"));
        steps.lay_out();
        steps.settle();
        assert_eq!(names.got().0, ["A"]);
        assert!(shows(&steps, "Town"));
        steps.keys(&typing("Ur"));
        steps.settle();
        assert_eq!(names.got().0, ["A", "U", "Ur"]);
    }

    /// While the user types, the gaze moves no focus, but a select does; and it does again once
    /// they stopped.
    #[test]
    fn the_gaze_moves_no_focus_while_typing() {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        let ([(field, at_field), (next, at_next)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        let look = |steps: &mut Steps, at, dwells: u32| {
            steps.gaze(Some(at), start + dwells * DWELL);
            steps.dwell(start + (dwells + 1) * DWELL);
            steps.viewer.kept.focus()
        };
        let select = |steps: &mut Steps, at| {
            steps
                .viewer
                .input(&mut steps.client, [Input::Select { aim: gaze_at(at), keymap: None, at: start }], start)
                .unwrap();
            steps.settle();
            steps.viewer.kept.focus()
        };
        assert_eq!(look(&mut steps, at_field, 0), Some(field));
        assert_eq!(look(&mut steps, at_next, 2), Some(next), "not typing yet");
        look(&mut steps, at_field, 4);
        assert_eq!((select(&mut steps, at_field), look(&mut steps, at_next, 6)), (Some(field), Some(field)));
        steps.keys(&typing("Ada"));
        assert_eq!(
            (select(&mut steps, at_next), names.got()),
            (Some(next), (["A", "Ad", "Ada"].map(String::from).to_vec(), vec!["Ada".into()]))
        );
        assert_eq!(look(&mut steps, at_field, 8), Some(field));
        steps.keys(&[Key::Char('m'), Key::Escape]);
        assert_eq!(look(&mut steps, at_next, 10), Some(next));
    }

    /// A pointer that rests moves the focus among buttons, but neither into a field nor out of
    /// one, typing or not: what is typed next is never in another field than the user chose.
    #[test]
    fn a_pointer_focuses_no_field_by_resting() {
        let mut steps = Steps::new(Form);
        steps.viewer.pointer = true;
        let ([name, secret, send, clear], start) = ([0, 1, 2, 3].map(|n| steps.target(n)), Instant::now());
        let rests = |steps: &mut Steps, (_, at): (Target, _), dwells: u32| {
            steps.gaze(Some(at), start + dwells * DWELL);
            steps.dwell(start + (dwells + 1) * DWELL);
            steps.viewer.kept.focus()
        };
        let on = [(send, 0), (clear, 2), (name, 4)].map(|(on, at)| rests(&mut steps, on, at));
        assert_eq!(on, [send, clear, clear].map(|(button, _)| Some(button)));
        steps.select(secret.1);
        steps.keys(&[Key::Char('x'), Key::Escape]);
        assert_eq!([(name, 6), (send, 8)].map(|(on, at)| rests(&mut steps, on, at)), [Some(secret.0); 2]);
    }

    /// Two fields and two buttons.
    struct Form;

    impl App for Form {
        type Message = ();

        fn view(&self, _: &ViewContext) -> s4_rui::View<()> {
            let field = || view::field("", |_| ());
            s4_rui::View::new(view::column().child(field()).child(field()).button("Send", ()).button("Clear", ()))
        }

        fn update(&mut self, _: (), _: &mut Cx<()>) {}
    }

    /// A name and a password. It asks something, in a dialog, once that is two characters long,
    /// until it is answered.
    #[derive(Clone, Default)]
    pub(crate) struct Joins(Arc<Mutex<Joining>>);

    #[derive(Clone, Debug, Default, PartialEq)]
    pub(crate) struct Joining {
        name: String,
        password: String,
        answered: bool,
        /// Whether it takes no more names: there is a button in the name's place, of the same id.
        full: bool,
        /// Whether the name is typed as a password.
        secret: bool,
        /// Where its panel stands, if not as any other.
        place: Option<panel::Place>,
    }

    #[derive(Clone)]
    pub(crate) enum Join {
        Name(String),
        Password(String),
        Answer,
    }

    impl App for Joins {
        type Message = Join;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Join> {
            let Joining { name, password, answered, full, secret: hidden, place } = self.0.lock().unwrap().clone();
            if full {
                return s4_rui::View::new(
                    view::column().child(view::button("Too late", Join::Answer).with_id(Id::root("name"))),
                );
            }
            let long = password.len() == 2;
            let secret = view::field(password, Join::Password).password();
            let name = view::field(name, Join::Name).with_id(Id::root("name"));
            let name = if hidden { name.password() } else { name };
            let labelled = |label, field: s4_rui::Node<Join>| view::form_field(field).label(view::text(label));
            let form = standing(view::column(), place)
                .padding(1.0)
                .gap(1.0)
                .child(view::text("Join the seed library"))
                .child(labelled("Your name", name.into()))
                .child(labelled("Password", secret.into()))
                .child(view::button("Join", Join::Answer));
            let ask = || view::dialog().header(view::text("Is it yours?")).footer(view::button("Yes", Join::Answer));
            s4_rui::View::new(if long && !answered { form.child(ask().build()) } else { form })
        }

        fn update(&mut self, join: Join, _cx: &mut Cx<Join>) {
            let mut joining = self.0.lock().unwrap();
            match join {
                Join::Name(name) => joining.name = name,
                Join::Password(password) => joining.password = password,
                Join::Answer => joining.answered = true,
            }
        }
    }

    impl Steps {
        /// Now, or once a press is no more taken for a second one of the last.
        fn past_deaf(&self) -> Instant {
            self.viewer.deaf.unwrap_or_else(Instant::now)
        }

        /// Presses the glasses' button on the `n`th target, with no keyboard there.
        fn press(&mut self, n: usize) {
            self.press_at(gaze_at(self.target(n).1), self.past_deaf());
        }

        /// The same, looking there, at this time.
        fn press_at(&mut self, aim: Aim, now: Instant) {
            let select = Input::Select { aim, keymap: Some(Keymap::default()), at: now };
            self.viewer.shared.waiting.store(1, Ordering::Relaxed);
            self.viewer.input(&mut self.client, [select], now).unwrap();
            // Those that wait for what is said yet are not taken.
            assert_eq!(self.viewer.shared.waiting.load(Ordering::Relaxed), self.viewer.held.len() as u64);
            self.viewer.report(&mut self.client).unwrap();
        }

        /// Presses the keys on the screen of these `labels`, and lets the app answer each.
        fn tap(&mut self, labels: &[&str]) {
            for label in labels {
                self.press_at(at(self.viewer.pad.as_ref().unwrap(), label), self.past_deaf());
                self.settle();
                self.lay_out();
            }
        }

        /// The keys on the screen, as handed over, but at rest: the last level, if it is theirs.
        fn pad(&self) -> Option<Level> {
            let last = lock(&self.viewer.shared).shown.levels.last().cloned()?;
            let last = Level { rising: Vec::new(), ..last };
            (last == self.viewer.pad.as_ref()?.at_rest(0.into())).then_some(last)
        }
    }

    /// With the glasses alone, a press of a field opens keys, whose presses type in it, a
    /// capital and a digit too, until Done; in a password too, which shows as dots.
    #[test]
    fn a_name_and_a_password_are_typed_with_the_glasses() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        assert!(steps.pad().is_none());
        steps.press(0);
        let name = steps.viewer.kept.focus();
        assert!(steps.pad().is_some());
        steps.tap(&["Shift", "R", "o", "x", "Delete", "s", " ", "123", "2", "abc", "a"]);
        assert_eq!(joins.0.lock().unwrap().name, "Ros 2a");
        assert!(shows(&steps, "Ros 2a") && steps.pad().is_some());
        assert_eq!((steps.viewer.kept.focus(), steps.viewer.kept.typing()), (name, true));
        steps.tap(&["Done"]);
        assert!(steps.viewer.pad.is_none() && !steps.viewer.kept.typing());
        assert_eq!(steps.viewer.kept.focus(), name);

        steps.press(1);
        steps.tap(&["b", "e", "e"]);
        assert_eq!(steps.viewer.kept.before_caret(&steps.viewer.shown.as_ref().unwrap().layout), None);
        assert_eq!(joins.0.lock().unwrap().password, "bee");
        assert!(shows(&steps, "•••") && !shows(&steps, "bee"));
        steps.tap(&["Enter"]);
        assert!(steps.viewer.pad.is_none());
    }

    /// With the glasses alone a field listens as it is pressed, and a key shows how loud the user is. It
    /// mutes that, for the next field too, and Done ends it; either way the words stay. Another takes them
    /// back. A password can't be spoken, nor anything if nothing hears.
    #[test]
    fn a_name_is_spoken_with_the_glasses() {
        let joins = Joins::default();
        let name = || joins.0.lock().unwrap().name.clone();
        let has = |steps: &Steps, label| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), label);
        let mut steps = Steps::new(joins.clone());
        steps.press(0);
        assert!(!has(&steps, "EN"));
        steps.tap(&["Done"]);
        let (wakes, woken) = mpsc::channel();
        let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
        steps.press(1);
        assert!(!has(&steps, "EN") && steps.viewer.speaks.is_none());
        steps.tap(&["Done"]);
        let hears = |steps: &mut Steps, ear: &Ear, heard| {
            ear.hears(heard);
            woken.recv_timeout(Duration::from_secs(10)).unwrap();
            steps.viewer.heard(Instant::now());
            steps.viewer.report(&mut steps.client).unwrap();
            steps.settle();
            steps.lay_out();
        };
        let sentence = |text| Heard::Sentence(Some(Line::new(text).unwrap()));

        steps.press(0);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        hears(&mut steps, &ear, Heard::Level(90));
        hears(&mut steps, &ear, Heard::Words(Line::new("Rosalind").unwrap()));
        assert!(shows(&steps, "Rosalind") && name().is_empty() && !has(&steps, "Undo"));
        steps.tap(&["Done"]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        hears(&mut steps, &ear, sentence("Rosalind"));
        hears(&mut steps, &ear, Heard::Ended(Ok(())));
        steps.keys(&[]);
        assert_eq!((name().as_str(), steps.viewer.pad.is_some()), ("Rosalind", false));

        steps.press(0);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        steps.tap(&["Undo", "g", "r", "e"]);
        assert_eq!(name(), "gre");
        assert!(matches!(ear.asked(), Ok(ToVoice::Next { .. })), "what is said from then on goes after that");
        hears(&mut steps, &ear, Heard::Next);
        assert!(has(&steps, "great") && !has(&steps, "Undo") && !has(&steps, "Speak"));
        // Whether the keys are handed over again.
        let mut moves = |level| {
            let before = lock(&steps.viewer.shared).shown.levels.clone();
            ear.hears(Heard::Level(level));
            woken.recv_timeout(Duration::from_secs(10)).unwrap();
            steps.viewer.heard(Instant::now());
            !Arc::ptr_eq(&before, &lock(&steps.viewer.shared).shown.levels)
        };
        assert!(moves(200) && moves(120));
        // Once all of the last are as loud.
        assert_eq!([120; 20].map(&mut moves)[10..], [false; 10]);
        for (said, all) in [("Rosa", "gre Rosa"), ("Linden", "gre Rosa Linden")] {
            hears(&mut steps, &ear, sentence(said));
            assert_eq!(name(), all);
            assert!(has(&steps, "Undo") && !has(&steps, "Speak"), "it goes on");
        }
        steps.tap(&["Speak"]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        hears(&mut steps, &ear, sentence("Moss"));
        hears(&mut steps, &ear, Heard::Ended(Ok(())));
        assert_eq!(name(), "gre Rosa Linden Moss");
        assert!(has(&steps, "Speak") && steps.pad().is_some());
        steps.tap(&["Done"]);
        steps.press(0);
        assert!(has(&steps, "Speak") && steps.viewer.speaks.is_none(), "it is muted");
        steps.tap(&["Speak"]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
    }

    /// While the keys are open none takes the place of another, whether the user can speak by then or not:
    /// what was one to speak never types, and says why it can't, and what was Space never listens.
    #[test]
    fn the_keys_to_speak_keep_their_place() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        let mut ear = Ear::new(&steps.viewer.voice, || ());
        let pressed = |steps: &mut Steps, aim| {
            steps.press_at(aim, steps.past_deaf());
            steps.settle();
            steps.lay_out();
            let listens = steps.viewer.speaks.is_some();
            (joins.0.lock().unwrap().name.clone(), listens, steps.viewer.voice.marker(Instant::now()))
        };
        let typed = |name: &str, says: Option<Why>| (name.to_owned(), false, says.map(Marker::Says));
        steps.press(0);
        let [speak, language, space] = ["Speak", "EN", "Space"].map(|key| at(steps.viewer.pad.as_ref().unwrap(), key));
        drop(ear);
        while steps.viewer.voice.can_hear() {
            thread::yield_now();
        }
        steps.viewer.heard(Instant::now());
        assert_eq!(pressed(&mut steps, speak), typed("", Some(Why::Muted)));
        assert_eq!(pressed(&mut steps, language), typed("", Some(Why::Muted)));
        assert_eq!(pressed(&mut steps, space).0, " ");
        ear = Ear::new(&steps.viewer.voice, || ());
        joins.0.lock().unwrap().secret = true;
        steps.tap(&["a"]);
        assert_eq!(pressed(&mut steps, speak), typed(" a", Some(Why::Password)));
        joins.0.lock().unwrap().secret = false;
        steps.tap(&["b"]);
        assert_eq!(pressed(&mut steps, speak), (" ab".into(), true, Some(Marker::Opens)));
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        steps.tap(&["Done"]);
        drop(ear);
        while steps.viewer.voice.can_hear() {
            thread::yield_now();
        }
        // Opened without them.
        steps.press(0);
        ear = Ear::new(&steps.viewer.voice, || ());
        assert_eq!(pressed(&mut steps, speak), typed(" ab ", None));
        steps.tap(&["Done"]);
        steps.press(0);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        pressed(&mut steps, speak);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
    }

    /// The user is heard in the language they chose last, by its key or a keyboard's, in whatever field, and
    /// as they speak too: what they said before stays.
    #[test]
    fn the_language_is_the_one_chosen_last() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        let (wakes, woken) = mpsc::channel();
        let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
        let has = |steps: &Steps, label| pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), label);
        let hears = |steps: &mut Steps, ear: &Ear, heard| {
            ear.hears(heard);
            woken.recv_timeout(Duration::from_secs(10)).unwrap();
            steps.viewer.heard(Instant::now());
            steps.viewer.report(&mut steps.client).unwrap();
        };
        let line = |text| Line::new(text).unwrap();
        steps.press(0);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        hears(&mut steps, &ear, Heard::Words(line("Rosa")));
        steps.tap(&["EN"]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Next { language: Language::SPANISH, .. })));
        assert!(has(&steps, "ES"));
        hears(&mut steps, &ear, Heard::Sentence(Some(line("Rosa"))));
        hears(&mut steps, &ear, Heard::Next);
        hears(&mut steps, &ear, Heard::Words(line("Lind")));
        assert!(shows(&steps, "Rosa Lind"));
        let speak = |language| Input::Speak { language, faced: true };
        steps.viewer.input(&mut steps.client, [speak(Language::SPANISH)], Instant::now()).unwrap();
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        hears(&mut steps, &ear, Heard::Sentence(Some(line("Linden"))));
        hears(&mut steps, &ear, Heard::Ended(Ok(())));
        steps.settle();
        steps.lay_out();
        assert_eq!(joins.0.lock().unwrap().name, "Rosa Linden");
        steps.press(0);
        assert!(has(&steps, "Hablar") && has(&steps, "ES"));
        steps.tap(&["ES"]);
        assert!(has(&steps, "Speak") && has(&steps, "EN") && steps.viewer.speaks.is_none(), "it is muted");
        steps.tap(&["Done"]);
        steps.viewer.input(&mut steps.client, [speak(Language::SPANISH)], Instant::now()).unwrap();
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::SPANISH, .. })));
        steps.press(0);
        assert!(has(&steps, "ES"));
    }

    /// A key goes down as it is pressed, and comes up by itself. The next press waits for neither,
    /// nor does what the app shows of them.
    #[test]
    fn a_key_goes_down_and_comes_up() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        steps.press(0);
        let start = steps.past_deaf() + 10 * HELD;
        let rising = |steps: &Steps| {
            let shown = &lock(&steps.viewer.shared).shown;
            let keys = shown.levels.last().unwrap().rising.iter();
            keys.map(|(key, went)| (key.is_down(), went.from > 0.0)).collect::<Vec<_>>()
        };
        let h = at(steps.viewer.pad.as_ref().unwrap(), "h");
        steps.viewer.input(&mut steps.client, [Input::Gaze(Some(h))], start).unwrap();
        // It comes nearer for the ring, and goes down from there.
        assert_eq!(rising(&steps), [(false, false)]);
        steps.press_at(h, start);
        assert_eq!(rising(&steps), [(true, true)]);
        // At once after the first: that comes up as this goes down.
        steps.press_at(at(steps.viewer.pad.as_ref().unwrap(), "a"), start + HELD / 4);
        // How far the first had gone by then, and so which way it goes now, is the clock's to say.
        let down = |steps: &Steps| rising(steps).into_iter().filter(|&(is_down, _)| is_down).collect::<Vec<_>>();
        assert_eq!(down(&steps), [(true, true)]);
        assert!(steps.viewer.lays_out_from <= start);
        steps.settle();
        steps.lay_out();
        assert!(shows(&steps, "ha") && down(&steps) == [(true, true)]);
        steps.viewer.come_up(start + HELD);
        assert_eq!(down(&steps), [(true, true)]);
        steps.viewer.come_up(start + HELD / 4 + HELD);
        assert!(!rising(&steps).is_empty() && down(&steps).is_empty());
        assert_eq!(joins.0.lock().unwrap().name, "ha");
    }

    /// A word that is pressed completes the one typed, with a space, which goes again at the end;
    /// the app hears of it once.
    #[test]
    fn a_word_completes_what_is_typed() {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        steps.press(0);
        steps.tap(&["t", "the"]);
        assert_eq!(names.got().0, ["t", "the "]);
        steps.tap(&["Shift", "G", "r", "Group", "Enter"]);
        assert_eq!(names.got().0.last().unwrap(), "the Group");
        assert_eq!(names.got().1, ["the Group"]);
        // Nothing completes what is in the middle of a word, or selected.
        for (key, before) in [(Key::Char('s'), Some("the Groups")), (Key::Left, None), (Key::All, None)] {
            steps.keys(&[key]);
            let Viewer { kept, shown, .. } = &steps.viewer;
            assert_eq!(kept.before_caret(&shown.as_ref().unwrap().layout), before, "{key:?}");
        }
    }

    /// The shell's own menu is offered no words: with the space after one a hidden network's name is another. And no
    /// keyboard of the system's, which is another program, hears of what is typed there.
    #[test]
    fn what_is_typed_in_the_menu_is_for_it_alone() {
        for in_menu in [false, true] {
            let mut steps = Steps::new(Joins::default());
            steps.viewer.menu = in_menu.then(|| (Menu::begin(Voice::default()).unwrap().0, Spot::of_menu(0, None)));
            steps.press(0);
            steps.tap(&["t"]);
            assert_eq!(pad::tests::shows(steps.viewer.pad.as_ref().unwrap(), "the"), !in_menu);
            assert_eq!(steps.viewer.shared.field().is_some(), !in_menu);
        }
    }

    /// The space after a word that was completed goes at the end, though the field was pressed again
    /// meanwhile; and where the app takes no spaces no letter goes for it.
    #[test]
    fn a_completed_word_keeps_its_letters() {
        let apps: [fn(String) -> String; 2] = [|text| text, |text| text.replace(' ', "")];
        for (takes, again) in apps.into_iter().flat_map(|takes| [(takes, false), (takes, true)]) {
            let names = Names::new(takes);
            let mut steps = Steps::new(names.clone());
            steps.press(0);
            steps.tap(&["t", "the"]);
            if again {
                steps.press(0);
            }
            steps.tap(&["Enter"]);
            assert_eq!(names.got().1, ["the"], "{again}");
        }
    }

    /// A second press of the glasses' button right after the one that ended the typing presses
    /// nothing of what was under the keys; one after that does.
    #[test]
    fn a_second_press_of_done_does_nothing() {
        let mut steps = Steps::new(Joins::default());
        let (field, at_field) = steps.target(0);
        steps.press(0);
        steps.tap(&["Done"]);
        let ended = steps.viewer.deaf.unwrap() - DEAF;
        for (after, typing) in [(DEAF / 2, false), (DEAF, true)] {
            // However late its thread takes it.
            let aim = gaze_at(at_field);
            let select = Input::Select { aim, keymap: Some(Keymap::default()), at: ended + after };
            steps.viewer.input(&mut steps.client, [select], ended + 2 * DEAF).unwrap();
            assert_eq!((steps.viewer.kept.typing(), steps.viewer.kept.focus()), (typing, Some(field)));
        }
    }

    /// Under the keys nothing stands out of the page; it does again once they are gone, whether the
    /// user is done or the field went.
    #[test]
    fn the_page_is_flat_under_the_keys() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        let flat = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.levels()[0].raised.is_empty();
        assert!(!flat(&steps));
        for label in ["Done", "a"] {
            steps.press(0);
            assert!(flat(&steps));
            joins.0.lock().unwrap().full = label == "a";
            steps.tap(&[label]);
            assert!(steps.viewer.pad.is_none() && !flat(&steps), "{label}");
        }
    }

    /// While a dialog that came is over the field, the keys are in front of it, and type; once
    /// they are done it can be pressed.
    #[test]
    fn the_keys_stay_in_front_of_a_dialog() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        steps.press(1);
        let password = steps.viewer.kept.focus();
        steps.tap(&["b", "e"]);
        let dialog = steps.viewer.shown.as_ref().unwrap().view.levels()[1].height;
        assert!(dialog > 0.0 && steps.pad().unwrap().surfaces[0].1 > dialog);
        steps.tap(&["Shift", "E"]);
        assert_eq!(joins.0.lock().unwrap().password, "beE");
        assert_eq!(steps.viewer.kept.focus(), password);
        steps.tap(&["Delete", "Done"]);
        assert!(steps.viewer.pad.is_none());
        assert!(!steps.viewer.kept.typing());
        steps.press(4);
        steps.settle();
        assert!(joins.0.lock().unwrap().answered);
    }

    /// They open for no keyboard's user, nor for what is no field, and go once a key is typed
    /// on one, a target elsewhere is pressed, the user leaves, or the view ends.
    #[test]
    fn the_keys_go_with_what_they_are_for() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        steps.select(steps.target(0).1);
        assert!(steps.viewer.kept.typing() && steps.viewer.pad.is_none());
        steps.keys(&[Key::Escape]);
        steps.press(2);
        assert!(steps.viewer.pad.is_none());
        let goes: [fn(&mut Steps); 4] = [
            |steps| steps.keys(&[Key::Char('a')]),
            |steps| {
                steps.tap(&["Shift"]);
                steps.press(0);
            },
            |steps| steps.viewer.input(&mut steps.client, [Input::StopTyping], Instant::now()).unwrap(),
            |steps| steps.viewer.hand_over(true),
        ];
        for (n, goes) in goes.iter().enumerate() {
            steps.press(1);
            assert!(steps.pad().is_some(), "{n}");
            let typed_in = steps.viewer.kept.focus();
            goes(&mut steps);
            // A press of another field opens them anew for that.
            assert_eq!(steps.pad().is_some(), n == 1, "{n}");
            assert_eq!(steps.viewer.kept.focus() != typed_in, n == 1);
            if n == 1 {
                steps.tap(&["b"]);
                assert_eq!(joins.0.lock().unwrap().name, "b");
            }
            steps.keys(&[Key::Escape]);
        }
    }

    /// Under the keys, and a key's width around them, the page's targets are not looked at and
    /// not pressed; a press on nothing leaves the keys as they are, and one beyond is the page's.
    #[test]
    fn the_page_is_not_pressed_under_the_keys_nor_near_them() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        let join = steps.target(2);
        steps.press(0);
        steps.tap(&["Shift"]);
        // On the button that goes under them, as wide as the panel: their left edge is at 420.
        let on_join = |x| gaze_at([x, join.1[1]]);
        for x in [640, 430, 400, 350] {
            let look = on_join(x);
            assert_eq!(steps.viewer.shown.as_ref().unwrap().view.target(look.gaze), Some(join.0));
            steps.viewer.input(&mut steps.client, [Input::Gaze(Some(look))], Instant::now()).unwrap();
            assert!(steps.viewer.gazed().is_none() && steps.viewer.dwell.is_none(), "{x}");
        }
        let was = steps.pad();
        for x in [390, 350] {
            steps.press_at(on_join(x), steps.past_deaf());
            assert!(was.is_some() && steps.pad() == was);
        }
        // Between the name and the top of the panel nothing is.
        steps.press_at(gaze_at([600, 2]), steps.past_deaf());
        assert!(steps.pad() == was);
        steps.press_at(on_join(330), steps.past_deaf());
        steps.settle();
        assert!(steps.viewer.pad.is_none() && joins.0.lock().unwrap().answered);
    }

    /// Once the app takes the field away the keys go, and a press on its way to one does nothing.
    #[test]
    fn the_keys_go_with_their_field() {
        let joins = Joins::default();
        let mut steps = Steps::new(joins.clone());
        steps.press(0);
        joins.0.lock().unwrap().full = true;
        steps.tap(&["a"]);
        assert!(steps.viewer.pad.is_none() && !shows(&steps, "Your name"));
        let ([(_, at_late)], now) = ([steps.target(0)], Instant::now());
        for (at, answered) in [(now, false), (now + DEAF, true)] {
            steps.press_at(gaze_at(at_late), at);
            steps.settle();
            assert_eq!(joins.0.lock().unwrap().answered, answered);
        }
    }

    /// A note of many lines, under a title and a button.
    struct Note(String);

    impl App for Note {
        type Message = Option<String>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<String>> {
            let field = view::field(self.0.clone(), Some).multiline().height_units(24.0);
            s4_rui::View::new(view::column().gap(1.0).child(view::text("Beds")).button("Sow", None).child(field))
        }

        fn update(&mut self, text: Option<String>, _cx: &mut Cx<Option<String>>) {
            self.0 = text.unwrap_or_default();
        }
    }

    /// Of a field with no room for the keys above it nor under it, the line typed on is in sight,
    /// wherever the caret goes.
    #[test]
    fn the_keys_leave_the_line_typed_on_in_sight() {
        let mut steps = Steps::new(Note(String::new()));
        steps.press(1);
        let mut lines = Vec::new();
        for _ in 0..24 {
            let line = steps.viewer.shown.as_ref().unwrap().view.caret().unwrap();
            let pad = steps.viewer.pad.as_ref().unwrap();
            assert!(!pad.covers(line), "{line:?}");
            lines.push(line[0][1]);
            steps.tap(&["Enter"]);
        }
        assert!(lines[23] - lines[0] > 300.0, "{lines:?}");
    }

    /// A box of a volume does not show through the keys that cover it.
    #[test]
    fn the_keys_cover_a_volume() {
        let mut steps = Steps::new(Spinner::default());
        let [(_, volume)] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else { panic!("no volume") };
        for (field, boxes) in [([[0.0; 2], volume[0]], 0), (volume, 1)] {
            let pad = Pad::new(Keymap::default(), field, VIEWPORT, None);
            assert_eq!(pad.covers(volume), boxes == 0);
            steps.viewer.pad = Some(pad);
            assert_eq!(steps.viewer.volumes_drawn().boxes.len(), boxes);
        }
    }

    /// The views of two apps, each with a field, shown.
    struct Two {
        views: Views,
        servers: [Option<Server>; 2],
        apps: [Names; 2],
        /// Where the first field of each is.
        field: Aim,
    }

    impl Two {
        fn new() -> Two {
            Two::of(Views::default(), [|field| field; 2])
        }

        /// In `views`, their fields as `kinds` make them.
        fn of(mut views: Views, kinds: [fn(Field<Got>) -> Field<Got>; 2]) -> Two {
            let apps = kinds.map(|kind| Names { kind, ..Names::new(|text| text) });
            let servers = [0, 1].map(|n| Some(connect(&mut views, ["a", "b"][n], apps[n].clone())));
            let field = gaze_at(Steps::new(Names::new(|text| text)).target(0).1);
            let mut two = Two { views, servers, apps, field };
            two.until(|_, shown| says(shown, 0, "a", None) && says(shown, 1, "b", None));
            two
        }

        fn until(&mut self, mut done: impl FnMut(&Two, &Frame) -> bool) {
            let mut servers = mem::take(&mut self.servers);
            until(&self.views, &mut servers.iter_mut().flatten().collect::<Vec<_>>(), |shown| done(self, shown));
            self.servers = servers;
        }

        /// Gives `keys` with the head turned to the panel `ahead`, waiting for no view.
        fn keys(&mut self, ahead: usize, keys: &[Key]) {
            keys.iter().for_each(|&key| self.views.key(ahead, key, false));
        }

        /// Puts the focus of both views on their field.
        fn on_fields(&mut self) {
            for n in [0, 1] {
                self.keys(n, &[Key::Tab]);
                self.taken();
            }
        }

        /// Waits until the views' threads took all they were given.
        fn taken(&mut self) {
            self.until(|two, _| {
                two.views.views.iter().flatten().all(|view| view.shared.waiting.load(Ordering::Acquire) == 0)
            });
        }

        /// Waits until the last text the app `n` got is `text`, and it had as many `submitted`.
        /// A key that went elsewhere is missing from it for ever.
        fn gets(&mut self, n: usize, text: &str, submitted: usize) {
            self.until(|two, _| {
                let (typed, all) = two.apps[n].got();
                typed.last().map_or("", String::as_str) == text && all.len() == submitted
            });
        }
    }

    /// Two apps' views and the menu, whose sign shows, and where that is.
    fn with_menu() -> (Two, Aim) {
        let mut views = Views::default();
        views.have_menu();
        let mut two = Two::of(views, [|field| field; 2]);
        two.on_fields();
        let mut sign = None;
        two.until(|two, _| {
            sign = two.views.menu().and_then(|shown| shown.levels[0].surfaces.first().map(|&(sign, _)| sign));
            sign.is_some()
        });
        let [from, to] = sign.unwrap();
        (two, [0, 1].map(|i| (from[i] + to[i]) / 2.0).into())
    }

    /// What the menu shows, open or not, with a microphone if that listens or not, once `keys` are pressed.
    pub(crate) fn menu(open: bool, listens: Option<bool>, keys: &[Key]) -> Shown {
        menu_of(&mut with_menu().0, open, listens, keys, wifi::Failure::NoRadio)
    }

    /// The same, with a radio that is connected or not, and joins no network, for this reason; and whether it shows
    /// alone.
    pub(crate) fn wifi_menu(open: bool, connected: bool, keys: &[Key], why: wifi::Failure) -> (Shown, bool) {
        let (mut two, _) = with_menu();
        has_radio(&two.views, connected);
        let shown = menu_of(&mut two, open, Some(true), keys, why);
        (shown, two.views.is_menu_alone())
    }

    fn menu_of(two: &mut Two, open: bool, listens: Option<bool>, keys: &[Key], why: wifi::Failure) -> Shown {
        let _ear = listens.map(|listens| {
            two.views.voice.mute(!listens);
            Ear::new(&two.views.voice, || ())
        });
        two.views.gaze_menu(0, None);
        if open {
            two.views.typed(0, Typed::Menu);
            shows_menu(two, true);
        }
        settle(two, why);
        for keys in keys.chunk_by(|a, b| matches!((a, b), (Key::Char(_), Key::Char(_)))) {
            two.keys(0, keys);
            settle(two, why);
        }
        risen(two.views.menu().unwrap())
    }

    /// Waits until nothing new comes of what was pressed, and of what the system replies to that, for its part
    /// ([`replies`]), and what is on the page then can be pressed. What the menu asked for.
    fn settle(two: &mut Two, why: wifi::Failure) -> Vec<wifi::Request> {
        let asked = [(); 2].map(|()| {
            let since = Instant::now();
            two.until(|_, _| since.elapsed() > HELD + TWICE);
            replies(&mut two.views, why)
        });
        asked.concat()
    }

    /// Tells `views` of a radio, connected or not.
    fn has_radio(views: &Views, connected: bool) {
        use qdos::network::{Event, InterfaceInfo, InterfaceKind, LinkState};
        let hears = |event: Event| views.hears(Some(event.into()));
        let (name, mac) = ("wlan0".to_string(), "02:00:00:00:00:01".into());
        let (interface, kind, link_state) = (name.clone(), InterfaceKind::Wifi, LinkState::Up);
        hears(Event::InterfaceUp(InterfaceInfo { name, mac, kind, link_state, index: 2, mtu: 1500 }));
        if connected {
            let name = b"Chestnut Lane 12".to_vec().try_into().unwrap();
            views.hears(Some(wifi::Event::Joined { interface: interface.clone(), name }.into()));
            hears(Event::Connected { interface });
        }
    }

    /// The same, with a radio, the glasses' sound card and one that can't be set, or all muted and a third there.
    pub(crate) fn sound_menu(open: bool, muted: bool, keys: &[Key]) -> Shown {
        use sound::Event::{Muted, Output};
        let (mut two, _) = with_menu();
        has_radio(&two.views, true);
        let glasses = Some("1-1".into());
        let cards =
            [(2, "USB Audio", None, Some(30)), (0, "HDMI", None, None), (4, "Glasses Audio", glasses, Some(45))];
        let cards = cards.map(|(card, name, glasses, percent)| {
            let loudness = percent.map(|percent: u8| percent.try_into().unwrap());
            let can_be_silent = glasses.is_some();
            Output(sound::Output { card, name: name.into(), glasses, loudness, can_be_silent })
        });
        for event in cards.into_iter().skip(usize::from(!muted)).chain([Muted(muted)]) {
            two.views.hears(Some(Event::Sound(event)));
        }
        menu_of(&mut two, open, Some(true), keys, wifi::Failure::NoRadio)
    }

    /// The same, closed, as the battery is low, or nearly empty.
    pub(crate) fn low_menu(is_empty: bool) -> Shown {
        use qdos::battery::Event::{Empty, Left};
        let (mut two, _) = with_menu();
        has_radio(&two.views, true);
        let battery = if is_empty { Empty } else { Left { percent: 10, low: true } };
        two.views.hears(Some(battery.into()));
        menu_of(&mut two, false, Some(true), &[], wifi::Failure::NoRadio)
    }

    /// Does the system's part for the menu's Wi-Fi: some networks are heard, and none can be joined
    /// anew, for the reason `why`. What was asked for.
    fn replies(views: &mut Views, why: wifi::Failure) -> Vec<wifi::Request> {
        use wifi::Security::{Open, Wpa2, Wpa3};
        let mut asked = Vec::new();
        let ids = |request| {
            let Request::Wifi(request) = request else { panic!("{request:?}") };
            asked.push(request);
            Ok::<_, ()>(asked.len() as u32)
        };
        views.asks(ids).unwrap();
        let networks = [
            ("Chestnut Lane 12", Wpa3, 4, true),
            ("Upstairs", Wpa2, 3, false),
            ("Corner Cafe Guests", Open, 3, false),
            ("Workshop", Wpa3, 1, true),
            ("Garden House", Wpa2, 1, false),
        ];
        let heard = networks.map(|(name, security, strength, known)| wifi::Network {
            name: name.as_bytes().to_vec().try_into().unwrap(),
            security,
            strength: Some(strength),
            known,
            joined: false,
        });
        for (id, request) in (1..).zip(&asked) {
            views.replied(
                id,
                match request {
                    wifi::Request::List => Reply::Networks(heard.to_vec()),
                    wifi::Request::Join { .. } => Reply::Wifi(why),
                    _ => Reply::Ok,
                },
            );
        }
        asked
    }

    /// A network is picked and joined by the keys alone, its password typed where the focus is, and each reply goes to
    /// what it is for. Nothing but the menu shows while the password is typed. Escape goes back a page at a time, and
    /// closes the menu from its first. Each page has the focus as it comes.
    #[test]
    fn a_network_is_joined_by_the_keys() {
        let (mut two, _) = with_menu();
        has_radio(&two.views, false);
        two.views.typed(0, Typed::Menu);
        shows_menu(&mut two, true);
        settle(&mut two, wifi::Failure::WrongPassword);
        let mut press = |keys: &[Key]| {
            two.keys(0, keys);
            let asked = settle(&mut two, wifi::Failure::WrongPassword);
            (asked, [two.views.open_menu().is_some(), two.views.is_menu_alone()])
        };
        let [closed, open, alone] = [[false, false], [true, false], [true, true]];
        assert_eq!(press(&[Key::Tab, Key::Enter]), (vec![wifi::Request::List], open));
        // One that is known, and from there back with what has the focus.
        assert_eq!(press(&[Key::Tab, Key::Enter]), (vec![], open));
        assert_eq!(press(&[Key::Enter]), (vec![], open));
        assert_eq!(press(&[Key::Tab, Key::Tab, Key::Enter]), (vec![], alone));
        let name = wifi::Name::try_from(b"Upstairs".to_vec()).unwrap();
        for (typed, all) in [("seven brown", "seven brown"), (" hens", "seven brown hens")] {
            let password = wifi::Password::try_from(all.to_string()).ok();
            let keys: Vec<_> = typing(typed).into_iter().chain([Key::Enter]).collect();
            let joins = wifi::Request::Join { name: name.clone(), password, hidden: false };
            assert_eq!(press(&keys), (vec![joins], alone));
        }
        for shows in [open, open, closed] {
            assert_eq!(press(&[Key::Escape]), (vec![], shows));
        }
    }

    /// Each press on a card's + goes a step from what the system told last.
    #[test]
    fn a_card_gets_louder_with_each_press() {
        let (mut two, _) = with_menu();
        let output = |percent: u8| {
            let (name, loudness) = ("USB Audio".into(), percent.try_into().ok());
            Some(Event::Sound(sound::Event::Output(sound::Output {
                card: 2,
                name,
                glasses: None,
                loudness,
                can_be_silent: true,
            })))
        };
        let waits = |two: &mut Two| {
            let since = Instant::now();
            two.until(|_, _| since.elapsed() > 2 * HELD);
        };
        two.views.hears(Some(Event::Sound(sound::Event::Muted(false))));
        two.views.hears(output(45));
        two.views.typed(0, Typed::Menu);
        shows_menu(&mut two, true);
        two.keys(0, &[Key::Tab, Key::Tab, Key::Right]);
        for percent in [50, 55, 60] {
            two.keys(0, &[Key::Enter]);
            let (mut asked, deadline) = (Vec::new(), Instant::now() + Duration::from_secs(10));
            while asked.is_empty() && Instant::now() < deadline {
                waits(&mut two);
                let asks = two.views.asks(|request| {
                    asked.push(request);
                    Ok::<_, ()>(1)
                });
                asks.unwrap();
            }
            let [Request::Sound(sound::Request::Loudness { card: 2, to })] = asked[..] else { panic!("{asked:?}") };
            assert_eq!(u8::from(to), percent);
            two.views.hears(output(percent));
            waits(&mut two);
        }
    }

    /// A password that the user has shown is not to be heard either: the microphone stays closed as they pick its
    /// field, and as the menu closes over it, either way.
    #[test]
    fn a_password_that_shows_is_not_spoken() {
        for by_key in [true, false] {
            let (mut two, _) = with_menu();
            let _ear = Ear::new(&two.views.voice, || ());
            has_radio(&two.views, false);
            two.views.typed(0, Typed::Menu);
            shows_menu(&mut two, true);
            for keys in [&[Key::Tab, Key::Enter][..], &[Key::Tab, Key::Tab, Key::Enter], &[Key::Tab, Key::Enter]] {
                two.keys(0, keys);
                settle(&mut two, wifi::Failure::NotHeard);
            }
            two.keys(0, &[Key::BackTab, Key::Select]);
            settle(&mut two, wifi::Failure::NotHeard);
            assert!(two.views.is_menu_alone() && two.views.marker(Instant::now()).is_none());
            if by_key {
                two.views.typed(0, Typed::Menu);
            } else {
                assert!(two.views.select_menu(None, None));
            }
            let since = Instant::now();
            two.until(|two, _| {
                assert!(two.views.marker(Instant::now()).is_none());
                since.elapsed() > 2 * HELD
            });
        }
    }

    /// Waits until the menu shows open, or closed, which is only the sign.
    fn shows_menu(two: &mut Two, open: bool) {
        let is_under = |&([[_, top], _], _): &(Rect, f32)| top > CLEAR;
        two.until(|two, _| two.views.menu().unwrap().levels[0].surfaces.iter().any(is_under) == open);
        assert_eq!(two.views.open_menu().is_some(), open);
    }

    /// While the menu is open the keys are for it alone. Meta+S and Escape close it, and then they are for the panel
    /// ahead, whichever the user typed in before, and go on in its field. It opens each time with the focus on its sign,
    /// and that is the only one that shows.
    #[test]
    fn the_keys_are_for_the_menu_while_it_is_open() {
        let (mut two, _) = with_menu();
        two.keys(0, &[Key::Char('a')]);
        two.gets(0, "a", 0);
        let focuses =
            |two: &Two| [two.views.menu(), two.views.shown()[0].clone()].map(|shown| has_focus(&shown.unwrap()));
        let keys = [Key::Escape, Key::Enter].map(|key| Typed::Key { key, repeat: false });
        for close in keys.into_iter().chain([Typed::Menu]) {
            two.views.typed(0, Typed::Menu);
            shows_menu(&mut two, true);
            assert!(two.views.gaze(0, None));
            two.until(|two, _| focuses(two) == [true, false]);
            two.keys(0, &[Key::Char('b')]);
            two.views.typed(0, close);
            shows_menu(&mut two, false);
            assert!(two.views.gaze(0, None));
            two.until(|two, _| focuses(two) == [false, true]);
        }
        two.keys(1, &[Key::Char('c')]);
        two.gets(1, "c", 0);
        two.views.typed(1, Typed::Menu);
        shows_menu(&mut two, true);
        two.views.typed(1, Typed::Menu);
        two.keys(0, &[Key::Char('d')]);
        two.gets(0, "ad", 0);
    }

    /// Whether the focus shows on what is `shown`.
    fn has_focus(shown: &Shown) -> bool {
        shown.levels[0].rising.iter().any(|(raised, _)| raised.most > raised.rest)
    }

    /// The menu's sign, while it is closed, has the focus only while the user looks at it.
    #[test]
    fn the_sign_has_the_focus_only_as_it_is_looked_at() {
        let (mut two, sign) = with_menu();
        for aim in [Some(sign), None] {
            two.views.gaze_menu(0, aim);
            two.until(|two, _| has_focus(&two.views.menu().unwrap()) == aim.is_some());
        }
    }

    /// A select on the sign opens the menu, and closes it; one beside it closes it too, and does nothing else. With it
    /// closed one beside it is for what is there.
    #[test]
    fn a_select_beside_the_menu_closes_it() {
        let (mut two, sign) = with_menu();
        assert!(!two.views.select_menu(None, None));
        for close in [Some(sign), None] {
            assert!(two.views.select_menu(Some(sign), None));
            shows_menu(&mut two, true);
            assert!(two.views.select_menu(close, None));
            shows_menu(&mut two, false);
        }
        assert!(!two.views.select_menu(None, None));
    }

    /// An app whose main menu, if open, has a place for the shell's own, unless its other button was pressed there; if
    /// it `forgets` that, only from the second press on.
    #[derive(Default)]
    struct Garden {
        presses: u32,
        forgets: bool,
    }

    impl App for Garden {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let page = view::column().child(panel::main_menu(view::button("Menu", ()), ()).unwrap());
            let has_place = if self.forgets { self.presses > 1 } else { self.presses % 3 == 1 };
            let page = if has_place { page.child(panel::system().unwrap()) } else { page };
            s4_rui::View::new(page.child(view::button("Find", ())))
        }

        fn update(&mut self, _menu: (), _cx: &mut Cx<()>) {
            self.presses += 1;
        }
    }

    /// While an app that may have a world shows the button of its main menu on the panel ahead, the menu's sign is not
    /// there; and a press of the place in that opens the menu there, where it stays until it is closed. The sign is
    /// back once the app hangs or ends; and another app's button changes nothing.
    #[test]
    fn the_menu_opens_from_its_place_in_an_app() {
        let has_sign = |views: &Views| views.menu().is_some();
        for have_world in [true, false] {
            let mut views = Views::default();
            views.have_menu();
            until(&views, &mut [], |_| has_sign(&views));
            let (shell, view) = pair(SocketType::SEQPACKET);
            views.connect("garden", shell, May { have_world, ..May::default() });
            let mut server = Server::new(view, Garden::default()).unwrap();
            until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
            assert_eq!(has_sign(&views), !have_world);
            if !have_world {
                continue;
            }
            for ahead in [1, 0] {
                views.gaze_menu(ahead, None);
                assert_eq!(has_sign(&views), ahead == 1, "it is there beside a panel without the button");
            }
            [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
            let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
            let closed = raised(&views.shown());
            until(&views, &mut [&mut server], |shown| raised(shown) > closed);
            [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
            let waits = Instant::now();
            while !has_sign(&views) {
                assert!(waits.elapsed() < Duration::from_secs(5), "it doesn't open");
                views.gaze_menu(0, None);
                thread::sleep(Duration::from_millis(1));
            }
            assert!(views.open_menu().is_some());
            let stand = views.menu.as_ref().unwrap().spot.stand;
            assert!(stand != Stand::of_menu(0, None), "it opens over its place");
            views.typed(0, Typed::Menu);
            let closes = Instant::now();
            loop {
                views.gaze_menu(0, None);
                let Some(shown) = views.menu() else { break };
                assert!(shown.levels[0].panel == stand, "it goes elsewhere as it closes");
                assert!(closes.elapsed() < Duration::from_secs(5), "it doesn't close");
                assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
            }
            until(&views, &mut [&mut server], |_| closes.elapsed() > Duration::from_millis(100));
            // The app takes no more: once the user does something there, they have the sign again.
            let hangs = Instant::now();
            views.key(0, Key::BackTab, false);
            until(&views, &mut [], |_| has_sign(&views));
            assert!(hangs.elapsed() >= HANGS);
            until(&views, &mut [&mut server], |_| !has_sign(&views));
            views.app_ended("garden");
            assert!(has_sign(&views));
        }
    }

    /// An app whose main menu has tabs, the shell's own place among them: which one is open, if it is.
    #[derive(Default)]
    struct Shed(Option<bool>);

    impl App for Shed {
        type Message = Option<bool>;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<bool>> {
            let button = panel::main_menu(view::button("Shed", None), Some(false)).unwrap();
            let over = view::popover(button).on_dismiss(None);
            let over = self.0.into_iter().fold(over, |over, open| {
                let tab = |at: bool, name| panel::tab(view::text(name), name, open == at, Some(at));
                let tabs = [tab(false, "Beds"), tab(true, "Tools"), panel::system().unwrap().into()];
                // No wider than what is in it.
                over.content(panel::tabbed(view::text(if open { "A saw" } else { "Beans" }), tabs).unwrap())
            });
            let page = view::column().justify(MainAlign::End).child(stands(panel::Place::Bottom).unwrap());
            s4_rui::View::new(page.child(over).build())
        }

        fn update(&mut self, open: Option<bool>, _cx: &mut Cx<Option<bool>>) {
            self.0 = open;
        }
    }

    /// Where an app's main menu has tabs, the shell's own opens inside of it, in place of the page and at the same
    /// depth, whatever another app has open. A select on its tab does nothing then. An Escape there leads back to the
    /// page, and a select beside it is for the app too. It has a card of its own once the app has no more room for it.
    #[test]
    fn the_menu_opens_inside_of_an_apps() {
        let mut views = Views::default();
        views.have_menu();
        let [mut other, mut server] = ["barn", "shed"].map(|name| {
            let (shell, view) = pair(SocketType::SEQPACKET);
            views.connect(name, shell, May { have_world: true, ..May::default() });
            Server::new(view, Shed::default()).unwrap()
        });
        let has_menu = |shown: &Option<Shown>| shown.as_ref().is_some_and(|shown| shown.has_main_menu);
        until(&views, &mut [&mut other, &mut server], |shown| shown[..2].iter().all(has_menu));
        let servers = RefCell::new([other, server]);
        let wait = |views: &mut Views, done: &dyn Fn(&Views, &Shown) -> bool| {
            let since = Instant::now();
            loop {
                // As at each frame.
                views.gaze_menu(1, None);
                views.gaze(1, None);
                for server in servers.borrow_mut().iter_mut() {
                    assert_eq!(server.turn().unwrap(), ControlFlow::Continue(()));
                }
                let [Some(other), Some(shown), ..] = views.shown() else { panic!("both show") };
                assert!(other.room.is_none(), "it is not for the menu of the other app");
                if done(views, &shown) {
                    return shown;
                }
                assert!(since.elapsed() < Duration::from_secs(5), "it took too long");
                thread::sleep(Duration::from_millis(1));
            }
        };
        let is_over = |shown: &Shown| shown.levels.len() > 1;
        // That of the other app is open all the time.
        let gives = |views: &Views, panel: usize, key| {
            assert!(views.views[panel].as_ref().unwrap().inputs.give(Input::Key { key, faced: true, repeat: false }));
        };
        for (panel, key) in [(0, Key::Tab), (0, Key::Enter), (1, Key::Tab), (1, Key::Enter)] {
            gives(&views, panel, key);
        }
        let is_inside = |views: &Views| views.menu().is_some_and(|menu| menu.room.is_some());
        let opens = |views: &mut Views| {
            // Its place is the last tab, in the corner.
            let [right, bottom] = wait(views, &|_, shown| is_over(shown)).levels.last().unwrap().surfaces[0].0[1];
            views.select(1, [right - 40.0, bottom - 40.0].into(), None);
            let shown = wait(views, &|views, _| is_inside(views));
            let menu = views.menu().unwrap();
            assert!(menu.room == shown.room && menu.size() == shown.size());
            assert_eq!(menu.levels[0].panel, shown.levels[0].panel);
            let [(room, height), (over, its_height)] =
                [&menu, &shown].map(|shown| shown.levels.last().unwrap().surfaces[0]);
            assert!(height == its_height && (0..2).all(|n| over[0][n] < room[0][n] && room[1][n] < over[1][n]));
            // A select on its tab is for it, and does nothing; one on the tab above is for the app.
            let [right, bottom] = over[1];
            let [tab, above] = [40.0, 130.0].map(|up| [right - 40.0, bottom - up]);
            assert!(menu.is_on(tab) && !menu.is_on(above));
            assert!(views.select_menu(Some(tab.into()), None));
            wait(views, &|views, _| views.menu.as_ref().unwrap().view.shared.waiting.load(Ordering::Relaxed) == 0);
            assert!(views.open_menu().is_some() && is_inside(views));
            // The app's focus is on it, but doesn't show, as the keys are for the menu.
            wait(views, &|_, shown| shown.levels.last().unwrap().rising.is_empty());
        };
        let closes: [&dyn Fn(&mut Views); 2] =
            [&|views| views.key(1, Key::Escape, false), &|views| assert!(!views.select_menu(None, None))];
        for close in closes {
            opens(&mut views);
            close(&mut views);
            assert!(views.open_menu().is_none());
            let shown = wait(&mut views, &|views, shown| views.menu().is_none() && shown.room.is_none());
            assert!(is_over(&shown), "the page is back");
        }
        opens(&mut views);
        // Beside both, as the shell gives a press there.
        assert!(!views.select_menu(None, None) && views.closes(1));
        wait(&mut views, &|views, shown| views.menu().is_none() && !is_over(shown));
        [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(1, key, false));
        opens(&mut views);
        // The app closes its own.
        gives(&views, 1, Key::Escape);
        let shown = wait(&mut views, &|views, _| views.menu().is_some_and(|menu| menu.room.is_none()));
        assert!(!is_over(&shown) && views.open_menu().is_some());
    }

    /// As the battery is nearly empty the menu's sign shows over an app that has a place for it too, until it is on the
    /// charger; the menu stays closed, and the keys are for the app.
    #[test]
    fn the_menus_sign_shows_over_an_app_as_the_battery_is_empty() {
        use qdos::battery::Event;
        let mut views = Views::default();
        views.have_menu();
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("garden", shell, May { have_world: true, ..May::default() });
        let mut server = Server::new(view, Garden::default()).unwrap();
        until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
        views.gaze_menu(0, None);
        let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
        let closed = raised(&views.shown());
        views.hears(Some(Event::Left { percent: 10, low: true }.into()));
        until(&views, &mut [&mut server], |_| views.menu.as_ref().unwrap().menu.system().needs_notice);
        assert!(views.menu().is_none(), "it is only low");
        views.hears(Some(Event::Empty.into()));
        until(&views, &mut [&mut server], |_| views.menu().is_some());
        assert!(views.open_menu().is_none());
        [Key::Tab, Key::Enter].into_iter().for_each(|key| views.key(0, key, false));
        until(&views, &mut [&mut server], |shown| raised(shown) > closed);
        assert!(views.menu().is_some_and(|shown| !shown.goes_back && !has_focus(&shown)));
        views.hears(Some(Event::OnCharger.into()));
        until(&views, &mut [&mut server], |_| views.menu().is_none());
    }

    /// The menu's sign is back once the button of an app's main menu was pressed and there is no place for the menu 2 s
    /// later, until there is one.
    #[test]
    fn the_menus_sign_is_back_if_an_app_has_no_place_for_it() {
        let mut views = Views::default();
        views.have_menu();
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("garden", shell, May { have_world: true, ..May::default() });
        let mut server = Server::new(view, Garden { forgets: true, ..Garden::default() }).unwrap();
        until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
        views.gaze_menu(0, None);
        views.key(0, Key::Tab, false);
        let has_sign = |views: &Views| views.menu().is_some();
        let presses = Instant::now();
        views.key(0, Key::Enter, false);
        until(&views, &mut [&mut server], |_| has_sign(&views));
        assert!(presses.elapsed() >= HANGS);
        views.key(0, Key::Enter, false);
        until(&views, &mut [&mut server], |_| !has_sign(&views));
    }

    /// What an app shows in its main menu may take the place away again: the press that closes that main menu then
    /// doesn't bring the sign back.
    #[test]
    fn the_menus_sign_stays_away_as_an_app_closes_its_own() {
        let mut views = Views::default();
        views.have_menu();
        let (shell, view) = pair(SocketType::SEQPACKET);
        views.connect("garden", shell, May { have_world: true, ..May::default() });
        let mut server = Server::new(view, Garden::default()).unwrap();
        until(&views, &mut [&mut server], |shown| says(shown, 0, "garden", None));
        views.gaze_menu(0, None);
        let raised = |shown: &Frame| shown[0].as_ref().unwrap().levels[0].surfaces.len();
        let closed = raised(&views.shown());
        let mut press = |to: &[Key], has_place: bool| {
            to.iter().chain([&Key::Enter]).for_each(|&key| views.key(0, key, false));
            until(&views, &mut [&mut server], |shown| (raised(shown) > closed) == has_place);
        };
        press(&[Key::Tab], true);
        press(&[Key::Tab, Key::Tab], false);
        // The keys start afresh, as the button pressed went with the place.
        press(&[Key::Tab], false);
        let closes = Instant::now();
        until(&views, &mut [&mut server], |_| {
            assert!(views.menu().is_none(), "the sign is back");
            closes.elapsed() > HANGS + Duration::from_millis(500)
        });
        // It was closed: the next press opens it.
        views.key(0, Key::Enter, false);
        until(&views, &mut [&mut server], |shown| raised(shown) > closed);
    }

    /// Only an app that may have a place for the menu has the dot on the button of its main menu.
    #[test]
    fn only_an_app_that_may_have_a_place_has_the_dot() {
        let [with, without] = [true, false].map(|has_system| {
            let mut steps = Steps::connected(Garden::default());
            steps.viewer.has_system = has_system;
            let system = Input::System(System { needs_notice: true, ..System::default() });
            steps.viewer.input(&mut steps.client, [system], Instant::now()).unwrap();
            steps.lay_out();
            let shown = steps.viewer.shown.unwrap();
            let [panel, ..] = shown.view.levels() else { panic!("it shows nothing") };
            panel.solid.len() + panel.ink.len()
        });
        assert!(with > without);
    }

    /// The menu goes with the panel ahead, open or not.
    #[test]
    fn the_menu_goes_with_the_panel_ahead() {
        let (mut two, _) = with_menu();
        let beside = |two: &Two| two.views.menu().unwrap().levels[0].panel;
        assert_eq!(beside(&two), Stand::of_menu(0, None));
        two.views.typed(0, Typed::Menu);
        two.views.gaze_menu(1, None);
        two.until(|two, _| beside(two) == Stand::of_menu(1, None));
        shows_menu(&mut two, true);
    }

    /// The menu has no part for a microphone that isn't there; and its sign says that it is muted. While it is open
    /// Ctrl+Space mutes it, and no more.
    #[test]
    fn the_menu_says_that_the_microphone_is_muted() {
        let (mut two, _) = with_menu();
        let signs = |two: &Two| two.views.menu().unwrap().levels[0].ink.len();
        let one = signs(&two);
        let _ear = Ear::new(&two.views.voice, || ());
        for (muted, more) in [(true, true), (false, false)] {
            two.views.voice.mute(muted);
            two.views.gaze_menu(0, None);
            two.until(|two, _| (signs(two) > one) == more);
        }
        two.views.typed(0, Typed::Menu);
        for muted in [true, false] {
            two.views.typed(0, Typed::speak(false));
            assert_eq!(two.views.voice.is_muted(), muted);
        }
    }

    /// Has `views` tell their threads all there is to, and waits until `done` says so.
    fn told(views: &mut Views, servers: &mut [&mut Server], done: impl FnMut(&Frame) -> bool) {
        while !views.gaze(0, None) {}
        until(views, servers, done);
    }

    /// An app has something to settle if its root says so, and a window is closed over any other.
    #[test]
    fn only_an_app_whose_root_says_so_is_asked_to_close() {
        let draft = Draft::default();
        for (app, waits) in [
            (Draft { inside: true, ..draft.clone() }, vec![]),
            (Draft { disabled: true, ..draft.clone() }, vec![]),
            (draft, vec![0]),
        ] {
            let mut views = Views::default();
            let mut server = connect(&mut views, "notes", app);
            let now = Instant::now();
            assert_eq!(views.close(0, now, |_| true), [], "a view that shows nothing yet asks for nothing");
            until(&views, &mut [&mut server], |shown| says(shown, 0, "notes", None));
            assert_eq!(views.close(0, now, |_| true), waits);
        }
    }

    /// The first close asks, the next warns, and then one with each warning ahead ends all; but one
    /// too soon after another does nothing, and once the user goes on in an app it all begins anew.
    #[test]
    fn a_close_ends_no_app_before_it_was_warned_of() {
        let apps = [(); 2].map(|()| Draft::default());
        let mut views = Views::default();
        let mut servers = [0, 1].map(|n| connect(&mut views, ["notes", "peas"][n], apps[n].clone()));
        let mut both = |views: &mut Views, status| {
            told(views, &mut servers.each_mut(), |shown| {
                says(shown, 0, "notes", status) && says(shown, 1, "peas", status)
            });
        };
        both(&mut views, None);
        let mut now = Instant::now();
        for goes_on in [true, false] {
            for status in CLOSING {
                for _double_click in 0..2 {
                    assert_eq!(views.close(0, now, |_| true), [0, 1]);
                }
                both(&mut views, Some(status));
                now += STANDS;
            }
            if goes_on {
                views.key(0, Key::Tab, false);
                both(&mut views, None);
            }
        }
        assert_eq!(views.close(0, now, |_| true), [1], "the second app's warning was not ahead yet");
        assert_eq!(views.close(1, now, |_| true), [0, 1], "a double click ends nothing");
        both(&mut views, CLOSING.last().copied());
        assert_eq!(views.close(1, now + STANDS, |_| true), []);
        assert_eq!(views.settled(now + STANDS, |_| true), None, "none is asked again as they end");
        // Twice in each of the two rounds.
        let asked = || apps.each_ref().map(|app| app.asked.load(Ordering::Relaxed)) == [4; 2];
        told(&mut views, &mut servers.each_mut(), |_| asked());
    }

    /// One that has something to settle only since the first close is warned of no sooner.
    #[test]
    fn a_later_app_is_warned_of_no_sooner() {
        let mut views = Views::default();
        let mut notes = connect(&mut views, "notes", Draft::default());
        told(&mut views, &mut [&mut notes], |shown| says(shown, 0, "notes", None));
        let mut now = Instant::now();
        assert_eq!(views.close(0, now, |_| true), [0]);
        let mut peas = connect(&mut views, "peas", Draft::default());
        told(&mut views, &mut [&mut notes, &mut peas], |shown| says(shown, 1, "peas", None));
        for status in CLOSING {
            now += STANDS;
            assert_eq!(views.close(0, now, |_| true), [0, 1]);
            told(&mut views, &mut [&mut notes, &mut peas], |shown| {
                says(shown, 0, "notes", Some(status)) && says(shown, 1, "peas", Some(status))
            });
        }
    }

    /// The window closes by itself once the apps that were asked have ended, though the user went on
    /// in one; not while one still runs whose view is closed, nor before another is asked that has
    /// something to settle since, nor long after.
    #[test]
    fn a_window_closes_once_the_apps_it_waited_for_have_ended() {
        let mut views = Views::default();
        let mut first = connect(&mut views, "notes", Draft::default());
        let mut peas = connect(&mut views, "peas", Draft { disabled: true, ..Draft::default() });
        told(&mut views, &mut [&mut first, &mut peas], |shown| {
            (0..2).all(|n| says(shown, n, ["notes", "peas"][n], None))
        });
        let now = Instant::now();
        assert_eq!(views.settled(now, |_| true), None, "the user hasn't closed the window");
        assert_eq!(views.close(0, now, |_| true), [0]);
        views.key(0, Key::Enter, false);
        drop(first);
        told(&mut views, &mut [&mut peas], |shown| says(shown, 0, "notes", Some("stopped")));
        assert_eq!(views.settled(now, |_| true), None, "an app whose view is closed may still save");
        let now = now + STANDS;
        assert_eq!(views.close(0, now, |_| true), [0], "its process still runs");
        told(&mut views, &mut [&mut peas], |shown| notes(shown, 0, "notes · closing"));

        let mut peas = connect(&mut views, "peas", Draft::default());
        told(&mut views, &mut [&mut peas], |shown| says(shown, 1, "peas", None));
        assert_eq!(views.settled(now, |app| app != "notes"), Some(vec![1]), "peas has something to settle since");
        told(&mut views, &mut [&mut peas], |shown| {
            notes(shown, 0, "notes · stopped") && says(shown, 1, "peas", Some("closing"))
        });
        assert_eq!(views.settled(now + WISH, |_| false), None, "the user no longer waits for it");
        assert_eq!(views.settled(now, |_| false), Some(vec![]), "all ended in time");
    }

    /// So it is in a window's views: with the pointer resting on a field, what is typed is in none.
    #[test]
    fn a_window_s_pointer_focuses_no_field() {
        let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field; 2]);
        two.views.gaze(0, Some(two.field));
        let rested = Instant::now() + 3 * DWELL;
        two.until(|_, _| Instant::now() > rested);
        two.keys(0, &typing("a"));
        two.keys(0, &[Key::Tab]);
        two.keys(0, &typing("b"));
        two.gets(0, "b", 0);
    }

    /// A clipboard with a text in it.
    #[derive(Default)]
    struct Board(Mutex<String>);

    impl Clipboard for Board {
        fn copy(&self, text: String) {
            *self.0.lock().unwrap() = text;
        }

        fn paste(&self) -> Option<String> {
            Some(self.0.lock().unwrap().clone())
        }
    }

    /// In a window what is typed is cut and copied, and pasted in another view, in order with the
    /// keys around it; but not a password, which stays as it is.
    #[test]
    fn a_window_s_fields_share_a_clipboard() {
        let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field, Field::password]);
        two.on_fields();
        two.keys(0, &typing("seed"));
        two.keys(0, &[Key::All, Key::Cut, Key::Char('x'), Key::Paste, Key::Char('y'), Key::Paste]);
        two.gets(0, "xseedyseed", 0);
        two.keys(0, &[Key::Escape]);
        two.keys(1, &[Key::Paste, Key::Char('s'), Key::All, Key::Copy, Key::Cut, Key::Right, Key::Paste]);
        two.gets(1, "seedsseed", 0);
    }

    /// A window, which looks again only as a view wakes it, sees that the keys are for none, and
    /// that they are for a view again.
    #[test]
    fn a_window_that_waits_sees_that_the_keys_are_for_none() {
        let (wake, woken) = mpsc::channel();
        let wake = move || {
            let _ = wake.send(());
        };
        let mut two = Two::of(Views::for_window(wake, Board::default()), [|field| field; 2]);
        two.on_fields();
        two.keys(0, &typing("al"));
        two.taken();
        for (key, status) in [(Key::Tab, Some(LOST)), (Key::Escape, None)] {
            while woken.try_recv().is_ok() {}
            two.keys(1, &[key]);
            two.views.gaze(1, None);
            while !says(&two.views.shown(), 1, "b", status) {
                woken.recv_timeout(Duration::from_secs(10)).expect("it wakes");
                two.views.gaze(1, None);
            }
        }
    }

    /// The keys go to the view the user types in, wherever the head turns at once, from one of
    /// its fields to another, until they submit it.
    #[test]
    fn what_is_typed_goes_to_one_view() {
        let mut two = Two::new();
        two.on_fields();
        two.keys(0, &typing("se"));
        two.keys(1, &typing("cret"));
        two.keys(1, &[Key::Enter]);
        two.gets(0, "secret", 1);
        two.keys(1, &[Key::Escape]);
        two.keys(1, &typing("b"));
        two.gets(1, "b", 0);
        // Where no view is.
        two.views.select(2, two.field, None);
        two.keys(0, &typing("s"));
        two.gets(0, "secrets", 1);
        two.keys(1, &[Key::BackTab]);
        two.keys(1, &typing("pass"));
        two.keys(1, &[Key::Enter]);
        two.gets(0, "pass", 2);
        two.gets(1, "b", 0);
    }

    /// The keys on the screen stay with the view they type in while the head is turned to
    /// another, until a select there.
    #[test]
    fn the_keys_go_as_the_user_goes_to_another_view() {
        let mut two = Two::new();
        let count = |shown: &Frame| [0, 1].map(|panel| levels_on(shown, panel).unwrap().len());
        two.views.select(0, two.field, Some(Keymap::default()));
        two.until(|_, shown| count(shown) == [2, 1]);
        two.views.gaze(1, Some(two.field));
        two.taken();
        assert_eq!(count(&two.views.shown()), [2, 1]);
        two.views.select(1, two.field, Some(Keymap::default()));
        two.until(|_, shown| count(shown) == [1, 2]);
    }

    /// After Escape the keys go to the view ahead, however soon, and after Enter once its view
    /// took that.
    #[test]
    fn a_key_that_ends_typing_gives_the_keys_back() {
        for (end, submitted) in [(Key::Escape, 0), (Key::Enter, 1)] {
            let mut two = Two::new();
            two.on_fields();
            two.keys(0, &[Key::Char('x'), end]);
            if end == Key::Enter {
                two.taken();
            }
            two.keys(1, &typing("pw"));
            two.gets(1, "pw", 0);
            two.gets(0, "x", submitted);
        }
    }

    /// In a textarea Enter begins a line, and the keys stay there, however soon and wherever
    /// the head is, until Escape.
    #[test]
    fn a_new_line_ends_no_typing() {
        let mut two = Two::of(Views::default(), [Field::multiline; 2]);
        two.on_fields();
        two.keys(0, &[Key::Char('a')]);
        two.keys(1, &[Key::Enter, Key::Char('b'), Key::Enter, Key::Char('c'), Key::Escape]);
        two.keys(1, &typing("pw"));
        two.gets(1, "pw", 0);
        two.gets(0, "a\nb\nc", 0);
    }

    /// Two views on their fields, of these `kinds`, and what hears the user once they ask for it in the first.
    fn spoken_in(kinds: [fn(Field<Got>) -> Field<Got>; 2]) -> (Two, Ear) {
        let mut two = Two::of(Views::for_window(|| (), Board::default()), kinds);
        two.on_fields();
        let ear = Ear::new(&two.views.voice, || ());
        two.views.speak(0, Language::ENGLISH);
        (two, ear)
    }

    /// The same, once the user was heard to say `words`, which show in the first.
    fn heard_so_far(words: &str) -> (Two, Ear) {
        let (mut two, mut ear) = spoken_in([|field| field; 2]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        ear.hears(Heard::Level(90));
        ear.hears(Heard::Words(Line::new(words).unwrap()));
        // Their first letter, which is nowhere else.
        let [first, _] = panels::quads(words, 1.0, [0.0; 2], [0; 4]).next().unwrap().uv;
        two.until(|_, shown| levels_on(shown, 0).unwrap()[0].ink.iter().any(|vertex| vertex.uv == first));
        (two, ear)
    }

    /// The view of an app where the user speaks in the first field, and what hears them there.
    struct Spoken {
        steps: Steps,
        ear: Ear,
        woken: mpsc::Receiver<()>,
    }

    impl Spoken {
        /// Once the microphone is open, and they said nothing.
        fn silent(app: impl App + Send) -> Spoken {
            let (steps, (wakes, woken)) = (Steps::new(app), mpsc::channel());
            let ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
            let mut spoken = Spoken { steps, ear, woken };
            spoken.steps.keys(&[Key::Tab]);
            assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Listen { .. })));
            spoken.hears(Heard::Level(90));
            spoken
        }

        /// Once they were heard to say "Water the".
        fn so_far(app: impl App + Send) -> Spoken {
            let mut spoken = Spoken::silent(app);
            spoken.hears(Heard::Words(Line::new("Water the").unwrap()));
            spoken
        }

        /// Has the view take what was `heard`, and what the app says to that.
        fn hears(&mut self, heard: Heard) {
            self.ear.hears(heard);
            self.woken.recv_timeout(Duration::from_secs(10)).unwrap();
            self.steps.viewer.heard(Instant::now());
            self.steps.keys(&[]);
            self.steps.settle();
            self.steps.lay_out();
        }
    }

    /// What the user says goes where they began, though they look at another view by then, and mute it there.
    /// The app gets each sentence at once, and nothing before; and it can be taken back.
    #[test]
    fn what_is_said_is_typed_where_it_began() {
        let (mut two, mut ear) = heard_so_far("Water the");
        while !two.views.gaze(1, None) {}
        two.views.speak(1, Language::ENGLISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        ear.hears(Heard::Ended(Ok(())));
        two.gets(0, "Water the peas.", 0);
        assert_eq!(two.apps[0].got().0.len(), 1);
        two.keys(1, &[Key::Undo]);
        two.gets(0, "", 0);
        two.gets(1, "", 0);
    }

    /// What the user says gets to an app whose view changes all the time.
    #[test]
    fn what_is_said_gets_to_an_app_that_changes_by_itself() {
        let app = Names { ticks: Some(0), ..Names::new(|text| text) };
        let mut views = Views::default();
        let mut server = connect(&mut views, "a", app.clone());
        let mut ear = Ear::new(&views.voice, || ());
        until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
        views.key(0, Key::Tab, false);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        until(&views, &mut [&mut server], |_| app.got().0 == ["Water the peas."]);
    }

    /// Whatever else the user does in the field as they speak, what they saw of their words stays, unless that
    /// was Escape, and the field listens on.
    #[test]
    fn what_shows_of_the_words_stays_as_the_user_goes_on() {
        let on = |does: fn(&mut Two), text, stays: bool| {
            let (mut two, mut ear) = heard_so_far("Water the");
            does(&mut two);
            assert_eq!(matches!(ear.asked(), Ok(ToVoice::Next { .. })), stays, "{text}");
            two.gets(0, text, 0);
            (two, ear)
        };
        let (mut two, ear) = on(|two| two.keys(0, &typing("m")), "Water them", true);
        ear.hears(Heard::Next);
        ear.hears(Heard::Sentence(Some(Line::new("now").unwrap())));
        two.gets(0, "Water them now", 0);
        on(|two| two.keys(0, &[Key::All, Key::Copy]), "Water the", true);
        on(|two| two.keys(0, &[Key::Copy]), "Water the", true);
        on(|two| two.keys(0, &[Key::Escape]), "", false);
    }

    /// A field listens as the user picks it, with a key or a press, and the one they leave no more; but
    /// one that the app puts them in does not, nor any while it is muted.
    #[test]
    fn a_field_listens_as_the_user_picks_it() {
        let mut two = Two::of(Views::for_window(|| (), Board::default()), [|field| field; 2]);
        let mut ear = Ear::new(&two.views.voice, || ());
        two.keys(0, &[Key::Tab]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        two.views.select(1, two.field, None);
        // The one that was left may say so first, or only see that the other took its place.
        while !matches!(ear.asked(), Ok(ToVoice::Listen { .. })) {}
        two.taken();
        two.keys(1, &[Key::Tab]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
        two.views.voice.mute(true);
        two.keys(1, &[Key::Tab]);
        two.taken();
        let mut steps = Steps::new(Names { asks: true, ..Names::new(|text| text) });
        let quiet = Ear::new(&steps.viewer.voice, || ());
        steps.settle();
        steps.lay_out();
        steps.viewer.input(&mut steps.client, [Input::Gaze(None)], Instant::now()).unwrap();
        assert_eq!(steps.viewer.kept.focus(), Some(steps.target(0).0));
        assert!(quiet.is_asked_nothing() && ear.is_asked_nothing());
    }

    /// A press that takes the user out of the field, or sends it, does so once all that they said by then is
    /// in it, and what they type next goes where it leads.
    #[test]
    fn a_press_waits_for_the_last_words() {
        type Does = fn(&mut Steps);
        let presses: [(Does, &[&str], &[&str]); 4] = [
            (|steps| steps.keys(&[Key::Enter]), &[], &["Water the peas. Now."]),
            (|steps| steps.select(steps.target(1).1), &[], &["Water the peas. Now."]),
            (|steps| steps.keys(&[Key::Tab, Key::Tab, Key::Char('m')]), &["m"], &[]),
            (|steps| steps.viewer.input(&mut steps.client, [Input::StopTyping], Instant::now()).unwrap(), &[], &[]),
        ];
        for (does, then, submitted) in presses {
            let names = Names::new(|text| text);
            let mut spoken = Spoken::so_far(names.clone());
            does(&mut spoken.steps);
            assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
            spoken.steps.settle();
            assert_eq!(names.got(), (vec![], vec![]));
            // Two are still to come if the last was being written as the user spoke on.
            for text in ["Water the peas.", "Now."] {
                assert_eq!(names.got().1, [""; 0]);
                spoken.hears(Heard::Sentence(Some(Line::new(text).unwrap())));
            }
            spoken.hears(Heard::Ended(Ok(())));
            let (typed, sent) = names.got();
            assert_eq!(typed, [&["Water the peas.", "Water the peas. Now."], then].concat());
            assert_eq!(sent, submitted);
        }
    }

    /// Once the user sent the field, with nothing said either, or left it, with Escape or for one on another
    /// panel, no microphone opens there.
    #[test]
    fn a_field_that_was_sent_listens_no_more() {
        let names = Names::new(|text| text);
        let mut spoken = Spoken::silent(names.clone());
        spoken.steps.keys(&[Key::Enter]);
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        spoken.hears(Heard::Ended(Ok(())));
        assert_eq!(names.got().1, [""]);
        assert!(spoken.ear.is_asked_nothing());

        type Leaves = fn(&mut Steps);
        let leaves: [(Leaves, bool); 3] =
            [(|_| (), true), (|steps| steps.keys(&[Key::Escape]), false), (|steps| steps.viewer.voice.pick(1), false)];
        for (leaves, listens) in leaves {
            let mut steps = Steps::new(names.clone());
            let ear = Ear::new(&steps.viewer.voice, || ());
            steps.viewer.voice.seen(false);
            steps.keys(&[Key::Tab]);
            leaves(&mut steps);
            steps.viewer.voice.seen(true);
            steps.viewer.input(&mut steps.client, [Input::Seen(true)], Instant::now()).unwrap();
            assert_eq!(!ear.is_asked_nothing(), listens);
        }
    }

    /// A key that the field took as the user looked elsewhere does what it is for, though they said nothing.
    #[test]
    fn a_press_that_waits_is_for_the_field_wherever_they_look() {
        let mut spoken = Spoken::silent(Names::new(|text| text));
        let Spoken { steps, ear, .. } = &mut spoken;
        let tab = Input::Key { key: Key::Tab, faced: false, repeat: false };
        steps.viewer.input(&mut steps.client, [tab], Instant::now()).unwrap();
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        spoken.hears(Heard::Ended(Ok(())));
        assert_eq!(spoken.steps.viewer.kept.focus(), Some(spoken.steps.target(1).0));
    }

    /// As those that waited do what they are for, no microphone opens in a field on their way: one that is sent
    /// by them, or that more came after than can wait. Only where they end does the field listen, and what is
    /// typed goes there meanwhile, wherever the user looks.
    #[test]
    fn presses_that_waited_open_no_microphone_on_their_way() {
        let too_many = [&[Key::BackTab][..], &[Key::Char('m'); 2 * HOLDS_MOST]].concat();
        for (keys, listens, typed) in [
            (&[Key::BackTab, Key::Enter][..], false, None),
            (&too_many, false, Some("m".repeat(HOLDS_MOST - 1))),
            (&[Key::BackTab, Key::Char('m')], true, Some("m".into())),
        ] {
            let names = Names::new(|text| text);
            let mut spoken = Spoken::silent(names.clone());
            let Steps { viewer, client, .. } = &mut spoken.steps;
            let keys = keys.iter().map(|&key| Input::Key { key, faced: false, repeat: false });
            viewer.input(client, keys, Instant::now()).unwrap();
            assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
            spoken.hears(Heard::Ended(Ok(())));
            assert_eq!(!spoken.ear.is_asked_nothing(), listens);
            for _ in 0..HOLDS_MOST {
                spoken.steps.settle();
                spoken.steps.lay_out();
            }
            assert_eq!(names.got().0.last(), typed.as_ref());
        }
    }

    /// While a select waits the user looks on, and what they look at then stays so.
    #[test]
    fn a_select_that_waited_takes_no_gaze_back() {
        let mut spoken = Spoken::so_far(Names::new(|text| text));
        let [last, button] = [2, 1].map(|n| spoken.steps.target(n));
        spoken.steps.select(button.1);
        spoken.steps.gaze(Some(last.1), Instant::now());
        spoken.hears(Heard::Ended(Ok(())));
        let viewer = &spoken.steps.viewer;
        assert_eq!((viewer.kept.focus(), viewer.gazed(), viewer.dwell), (Some(button.0), Some(last.0), None));
    }

    /// It waits only so long for them, and then takes those that show; and Escape drops both.
    #[test]
    fn a_press_waits_for_the_last_words_only_so_long() {
        let names = Names::new(|text| text);
        let mut spoken = Spoken::so_far(names.clone());
        let now = Instant::now();
        let enter = |spoken: &mut Spoken, late| {
            let Steps { viewer, client, .. } = &mut spoken.steps;
            viewer
                .input(client, [faced(Key::Enter)].into_iter().filter(|_| late == Duration::ZERO), now + late)
                .unwrap();
            viewer.report(client).unwrap();
            spoken.steps.settle();
        };
        enter(&mut spoken, Duration::ZERO);
        enter(&mut spoken, HOLDS / 2);
        assert_eq!(names.got().1, [""; 0]);
        enter(&mut spoken, HOLDS);
        assert_eq!(names.got().1, ["Water the"]);

        let names = Names::new(|text| text);
        let mut spoken = Spoken::so_far(names.clone());
        spoken.steps.keys(&[Key::Enter, Key::Escape]);
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Cancel { .. })));
        spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        assert_eq!(names.got(), (vec![], vec![]));
    }

    /// A press beside everything leaves the field as it is, which listens on.
    #[test]
    fn a_press_beside_everything_waits_for_nothing() {
        let mut spoken = Spoken::so_far(Names::new(|text| text));
        let below = [1, spoken.steps.viewer.size.pixel_height as u16 - 1];
        assert_eq!(spoken.steps.viewer.aimed(gaze_at(below)), Aimed::View(None));
        spoken.steps.select(below);
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Next { .. })));
    }

    /// Only so many keys wait behind it: the others do nothing. Nor do those after them until Escape, unless
    /// all that was lost was of a key held, or the user went elsewhere since and is back.
    #[test]
    fn so_many_keys_wait_for_the_last_words() {
        // The app takes nothing in the last field: the next text is in an empty one.
        let gets = |spoken: &mut Spoken, names: &Names, keys: &[Key], text: &str| {
            spoken.steps.keys(keys);
            // The app gets them a few at a time.
            for _ in 0..HOLDS_MOST {
                spoken.steps.settle();
                spoken.steps.lay_out();
            }
            assert_eq!(names.got().0.last().unwrap(), text);
        };
        let all = "m".repeat(HOLDS_MOST - 2);
        for (repeat, leaves, next) in [(false, false, all.as_str()), (true, false, "s"), (false, true, "s")] {
            let names = Names::new(|text| text);
            let mut spoken = Spoken::so_far(names.clone());
            spoken.steps.keys(&[Key::Tab, Key::Tab]);
            let keys = [Input::Key { key: Key::Char('m'), faced: true, repeat }; 2 * HOLDS_MOST];
            let keys = keys.into_iter().chain(leaves.then_some(Input::StopTyping));
            spoken.steps.viewer.input(&mut spoken.steps.client, keys, Instant::now()).unwrap();
            spoken.hears(Heard::Ended(Ok(())));
            gets(&mut spoken, &names, &[], &all);
            gets(&mut spoken, &names, &typing("s"), next);
            gets(&mut spoken, &names, &[Key::Escape, Key::Char('t')], "t");
        }
    }

    /// If something else is there by the time that the last words are, the press that waited for them does
    /// nothing; nor does it if the field asks for something else by then. What the user types or says next is
    /// for none then, as it could go in the wrong field, until Escape.
    #[test]
    fn a_press_that_waited_is_for_nothing_else() {
        /// A form where a button comes in the place of the other once there is a text.
        #[derive(Clone, Default)]
        struct Notes(Arc<Mutex<(String, Vec<&'static str>)>>);

        #[derive(Clone)]
        enum Note {
            Typed(String),
            Pressed(&'static str),
        }

        impl App for Notes {
            type Message = Note;

            fn view(&self, _: &ViewContext) -> s4_rui::View<Note> {
                let note = self.0.lock().unwrap().0.clone();
                let button = |name| view::button(name, Note::Pressed(name)).with_id(Id::root(name));
                let clear = (!note.is_empty()).then(|| button("Clear"));
                let field = view::field(note, Note::Typed).with_id(Id::root("note"));
                let column = clear.into_iter().fold(view::column().child(field), |column, clear| column.child(clear));
                s4_rui::View::new(column.child(button("Send")))
            }

            fn update(&mut self, note: Note, _: &mut Cx<Note>) {
                let (text, pressed) = &mut *self.0.lock().unwrap();
                match note {
                    Note::Typed(typed) => *text = typed,
                    Note::Pressed(name) => pressed.push(name),
                }
            }
        }

        let notes = Notes::default();
        let mut spoken = Spoken::so_far(notes.clone());
        spoken.steps.select(spoken.steps.target(1).1);
        spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        spoken.hears(Heard::Ended(Ok(())));
        let text = || notes.0.lock().unwrap().0.clone();
        spoken.steps.keys(&typing("m"));
        spoken.steps.settle();
        assert_eq!((text().as_str(), notes.0.lock().unwrap().1.len()), ("Water the peas.", 0));
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
        assert!(spoken.ear.is_asked_nothing());
        spoken.steps.keys(&[Key::Escape, Key::Char('m')]);
        spoken.steps.settle();
        assert_eq!(text(), "Water the peas.m");

        let names = Names { changes: true, ..Names::new(|_| String::new()) };
        let mut spoken = Spoken::so_far(names.clone());
        spoken.steps.select(spoken.steps.target(1).1);
        spoken.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        spoken.steps.keys(&typing("m"));
        spoken.steps.settle();
        assert_eq!(names.got(), (vec!["Water the peas.".into()], vec![]));
    }

    /// A field that asks for something else since the user picked it opens no microphone as the window is
    /// back in front.
    #[test]
    fn a_field_put_in_the_place_of_another_does_not_listen() {
        for changes in [false, true] {
            let names = Names { changes, ..Names::new(|text| text) };
            let mut spoken = Spoken::so_far(names);
            spoken.steps.viewer.voice.seen(false);
            spoken.ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
            spoken.ear.hears(Heard::Ended(Ok(())));
            while spoken.steps.viewer.voice.marker(Instant::now()).is_some() {
                thread::yield_now();
            }
            // Both at once: it listens no more as the app answers.
            spoken.steps.viewer.heard(Instant::now());
            spoken.steps.keys(&[]);
            spoken.steps.settle();
            spoken.steps.lay_out();
            assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Finish { .. })));
            spoken.steps.viewer.voice.seen(true);
            let Steps { viewer, client, .. } = &mut spoken.steps;
            viewer.input(client, [Input::Seen(true)], Instant::now()).unwrap();
            assert_eq!(spoken.ear.is_asked_nothing(), changes);
        }
    }

    /// The views are told that the user sees the marker, or no more, only once: a shell says it at each turn.
    #[test]
    fn the_views_are_told_once_that_the_marker_is_seen() {
        let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
        views.views[0] = Some(unserved(0, giver));
        for seen in [true, true, false, false, true, true] {
            views.marker_seen(seen);
        }
        assert_eq!(inputs.take().unwrap(), [Input::Seen(false), Input::Seen(true)]);
    }

    /// The last words go where they were said, though the user picked a field elsewhere by then, which listens
    /// after that; or though the window is behind. If they had not muted it, the field listens again as they
    /// come back to that.
    #[test]
    fn a_field_listens_again_as_the_window_is_in_front() {
        let (mut two, mut ear) = heard_so_far("Water the");
        let ends = |two: &mut Two, ear: &mut Ear| {
            assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
            ear.hears(Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
            ear.hears(Heard::Ended(Ok(())));
            two.gets(0, "Water the peas.", 0);
        };
        two.views.select(1, two.field, None);
        ends(&mut two, &mut ear);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        let (mut two, mut ear) = heard_so_far("Water the");
        two.views.marker_seen(false);
        ends(&mut two, &mut ear);
        two.views.marker_seen(true);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        two.views.speak(0, Language::ENGLISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        ear.hears(Heard::Ended(Ok(())));
        two.until(|two, _| two.views.marker(Instant::now()).is_none());
        two.views.marker_seen(false);
        two.views.marker_seen(true);
        // A key after that is taken after that.
        two.keys(0, &[Key::Copy]);
        two.taken();
        assert!(ear.is_asked_nothing());
    }

    /// If the process that hears ends as the user speaks, what was heard stays, once. Until it is
    /// started again a dictation begins nowhere, and then it does.
    #[test]
    fn the_words_outlast_what_heard_them() {
        let (mut two, ear) = heard_so_far("Water the");
        let says = |two: &Two, why| assert_eq!(two.views.marker(Instant::now()), Some(Marker::Says(why)));
        drop(ear);
        two.gets(0, "Water the", 0);
        says(&two, Why::BrokeOff);
        two.views.speak(0, Language::ENGLISH);
        two.taken();
        says(&two, Why::Muted);
        let mut ear = Ear::new(&two.views.voice, || ());
        two.views.speak(0, Language::ENGLISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        two.keys(0, &typing("m"));
        two.gets(0, "Water them", 0);
    }

    /// The process that hears may end and be started again: no microphone opens until the user picks a field
    /// anew. Not where they spoke, nor on another panel, where they went before the last text was in, nor where
    /// they come back to as the window is in front again.
    #[test]
    fn no_field_listens_to_the_next_process_by_itself() {
        type Leaves = fn(&mut Two, &mut Ear);
        let leaves: [(Leaves, usize); 3] = [
            (|_, _| (), 0),
            (
                |two, ear| {
                    two.views.select(1, two.field, None);
                    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                    two.taken();
                },
                1,
            ),
            (
                |two, ear| {
                    two.views.marker_seen(false);
                    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                    ear.hears(Heard::Sentence(Some(Line::new("Water the").unwrap())));
                    ear.hears(Heard::Ended(Ok(())));
                    two.gets(0, "Water the", 0);
                },
                0,
            ),
        ];
        for (leaves, panel) in leaves {
            let (mut two, mut ear) = heard_so_far("Water the");
            leaves(&mut two, &mut ear);
            drop(ear);
            two.until(|two, _| !two.views.voice.can_hear());
            let mut ear = Ear::new(&two.views.voice, || ());
            two.views.marker_seen(true);
            two.keys(panel, &[Key::Copy]);
            two.taken();
            assert!(ear.is_asked_nothing());
            two.views.select(panel, two.field, None);
            assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        }
    }

    /// What the user muted stays so for the next process that hears, also if they did as none was there: no field
    /// that they pick listens until they ask for it.
    #[test]
    fn a_mute_holds_for_the_next_process() {
        for hears in [true, false] {
            let (mut two, mut ear) = heard_so_far("Water the");
            if hears {
                two.views.speak(0, Language::ENGLISH);
                assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
            }
            drop(ear);
            two.until(|two, _| !two.views.voice.can_hear());
            if !hears {
                two.views.speak(0, Language::ENGLISH);
                two.until(|two, _| two.views.marker(Instant::now()) == Some(Marker::Says(Why::Muted)));
            }
            let mut ear = Ear::new(&two.views.voice, || ());
            for panel in [1, 0] {
                two.views.select(panel, two.field, None);
                two.taken();
            }
            assert!(ear.is_asked_nothing());
            two.views.speak(0, Language::ENGLISH);
            assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        }
    }

    /// Where there is no model at all the marker says so, and nothing is asked again as the user types on,
    /// until they pick a field anew.
    #[test]
    fn what_is_not_set_up_is_asked_once() {
        let mut spoken = Spoken::silent(Names::new(|text| text));
        spoken.hears(Heard::Ended(Err(Stopped::NotSetUp)));
        assert_eq!(spoken.steps.viewer.voice.marker(Instant::now()), Some(Marker::Says(Why::NoVoice)));
        spoken.steps.keys(&typing("Ada"));
        spoken.steps.settle();
        spoken.steps.lay_out();
        assert!(spoken.ear.is_asked_nothing());
        spoken.steps.viewer.speak(Language::ENGLISH, Instant::now());
        assert!(matches!(spoken.ear.asked(), Ok(ToVoice::Listen { .. })));
        assert!(spoken.ear.is_asked_nothing());
    }

    /// A press while the last sentence is being written has the field listen again once its text is there, in
    /// the language of that press, and the marker says so at once. The next press takes that back. While it has
    /// yet to close the microphone, each press asks for that again.
    #[test]
    fn a_press_as_it_writes_is_for_what_is_said_next() {
        let names = Names::new(|text| text);
        let mut steps = Steps::new(names.clone());
        let (wakes, woken) = mpsc::channel();
        let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
        let press = |steps: &mut Steps, language| {
            let speak = Input::Speak { language, faced: true };
            steps.viewer.input(&mut steps.client, [speak], Instant::now()).unwrap();
        };
        let hears = |steps: &mut Steps, ear: &Ear, heard| {
            ear.hears(heard);
            woken.recv_timeout(Duration::from_secs(10)).unwrap();
            steps.viewer.heard(Instant::now());
            steps.viewer.report(&mut steps.client).unwrap();
        };
        let marker = |steps: &Steps| steps.viewer.voice.marker(Instant::now());
        steps.keys(&[Key::Tab]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
        hears(&mut steps, &ear, Heard::Words(Line::new("Water").unwrap()));
        press(&mut steps, Language::ENGLISH);
        assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        hears(&mut steps, &ear, Heard::Closed);
        assert_eq!(marker(&steps), Some(Marker::Writes { then: false }));
        press(&mut steps, Language::SPANISH);
        assert_eq!(marker(&steps), Some(Marker::Writes { then: true }));
        hears(&mut steps, &ear, Heard::Sentence(Some(Line::new("Water the peas.").unwrap())));
        hears(&mut steps, &ear, Heard::Ended(Ok(())));
        steps.settle();
        steps.lay_out();
        assert_eq!(names.got().0, ["Water the peas."]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::SPANISH, .. })));
        assert_eq!(marker(&steps), Some(Marker::Opens));
        for _ in 0..3 {
            press(&mut steps, Language::SPANISH);
            assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
        }
        hears(&mut steps, &ear, Heard::Ended(Ok(())));
        assert_eq!((marker(&steps), steps.viewer.speaks.is_none()), (None, true));
        assert!(ear.is_asked_nothing());
    }

    /// Ctrl+Space mutes whatever is heard, as the marker says, or is about to be; muted, it has English heard.
    /// With Shift it goes on in Spanish, and mutes only that.
    #[test]
    fn ctrl_space_mutes_any_language() {
        let speak = |two: &mut Two, shift| two.views.typed(0, Typed::speak(shift));
        for (shift, language) in [(false, Language::ENGLISH), (true, Language::SPANISH)] {
            for opens in [true, false] {
                let (mut two, mut ear) = heard_so_far("Water the");
                let shows =
                    |two: &mut Two, marker| two.until(|two, _| two.views.marker(Instant::now()) == Some(marker));
                let closes = |ear: &mut Ear| {
                    assert!(matches!(ear.asked(), Ok(ToVoice::Finish { .. })));
                    ear.hears(Heard::Closed);
                };
                speak(&mut two, false);
                closes(&mut ear);
                // Before it listens again, and after it was muted once more.
                for _ in 0..2 {
                    shows(&mut two, Marker::Writes { then: false });
                    speak(&mut two, shift);
                    shows(&mut two, Marker::Writes { then: true });
                    speak(&mut two, false);
                }
                shows(&mut two, Marker::Writes { then: false });
                speak(&mut two, shift);
                ear.hears(Heard::Ended(Ok(())));
                assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: heard, .. }) if heard == language));
                shows(&mut two, Marker::Opens);
                if !opens {
                    ear.hears(Heard::Level(90));
                    shows(&mut two, Marker::Listens { language, level: 80, hint: true });
                }
                speak(&mut two, false);
                closes(&mut ear);
                ear.hears(Heard::Ended(Ok(())));
                two.until(|two, _| two.views.marker(Instant::now()).is_none());
                speak(&mut two, false);
                assert!(matches!(ear.asked(), Ok(ToVoice::Listen { language: Language::ENGLISH, .. })));
                speak(&mut two, true);
                assert!(matches!(ear.asked(), Ok(ToVoice::Next { language: Language::SPANISH, .. })));
                speak(&mut two, true);
                closes(&mut ear);
            }
        }
    }

    /// If the field asks for something else as the user speaks in it, what they say goes nowhere, and the
    /// marker says so; even if all of it is there before that field shows.
    #[test]
    fn nothing_is_said_in_a_field_that_changed() {
        let names = Names { changes: true, ..Names::new(|_| String::new()) };
        let mut steps = Steps::new(names.clone());
        let (wakes, woken) = mpsc::channel();
        let mut ear = Ear::new(&steps.viewer.voice, move || wakes.send(()).unwrap_or_default());
        // The app has yet to answer the letter, which changes the field.
        steps.keys(&[Key::Tab, Key::Char('A')]);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        assert!(matches!(ear.asked(), Ok(ToVoice::Next { .. })));
        steps.settle();
        ear.hears(Heard::Sentence(Some(Line::new("Ada").unwrap())));
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        steps.viewer.heard(Instant::now());
        steps.lay_out();
        assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
        ear.hears(Heard::Ended(Err(Stopped::Cancelled)));
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(steps.viewer.voice.marker(Instant::now()), Some(Marker::Says(Why::FieldChanged)));
        steps.viewer.heard(Instant::now());
        steps.settle();
        assert_eq!(names.got().0, ["A"]);
    }

    /// The app named `voice` hears, and has no panel.
    #[test]
    fn what_hears_has_no_panel() {
        let mut views = Views::default();
        let (shell, ear) = ShellEnd::pair().unwrap();
        views.connect("voice", rustix::io::dup(&shell).unwrap(), May::default());
        assert!(views.views.iter().all(Option::is_none));
        let _dictation = views.voice.listen(true, Instant::now()).unwrap();
        assert!(matches!(ear.try_recv(), Ok(Some(ToVoice::Listen { .. }))));
    }

    /// An app that greets as it starts, and says it again at each press of its button and whenever it was cut;
    /// under a field.
    #[derive(Clone, Default)]
    struct Chatty(Arc<Mutex<Vec<speaker::Said>>>);

    #[derive(Clone)]
    enum Chat {
        Typed,
        Say,
        Said(speaker::Said),
    }

    impl App for Chatty {
        type Message = Chat;

        fn view(&self, _: &ViewContext) -> s4_conduit::s4_rui::View<Chat> {
            s4_conduit::s4_rui::View::new(view::column().button("say", Chat::Say).field("", |_| Chat::Typed))
        }

        fn start(&mut self, cx: &mut Cx<Chat>) {
            self.update(Chat::Say, cx);
        }

        fn update(&mut self, chat: Chat, cx: &mut Cx<Chat>) {
            match chat {
                Chat::Typed => return,
                Chat::Say => {}
                Chat::Said(said) => {
                    self.0.lock().unwrap().push(said);
                    if said != speaker::Said::Cut {
                        return;
                    }
                }
            }
            cx.effect(s4_conduit::say("Good morning", speaker::Voice::Calm, Chat::Said).unwrap());
        }
    }

    /// An app greets once its view is before the user, with no press, and is told what came of it; and as they
    /// pick a field, it is cut, and the field listens, though the app wants to go on.
    #[test]
    fn an_app_speaks_until_the_user_does() {
        use speaker::{
            Said::{Begun, Cut, Refused, Spoken},
            ToSpeaker,
        };
        let (mut views, (mut mouth, socket)) = (Views::for_window(|| (), Board::default()), Mouth::new());
        let mut ear = Ear::new(&views.voice, || ());
        views.connect(SPEAKER, socket, May::default());
        let (chatty, (shell, view)) = (Chatty::default(), pair(SocketType::SEQPACKET));
        views.connect("a", shell, May { speak: true, ..May::default() });
        let mut server = Server::new(view, chatty.clone()).unwrap();
        let app = thread::spawn(move || {
            while server.turn().is_ok() {
                let _ = poll(&mut [PollFd::new(&server, PollFlags::IN)], None);
            }
        });
        let told = |all: &[speaker::Said]| {
            let until = Instant::now() + Duration::from_secs(10);
            while *chatty.0.lock().unwrap() != all {
                assert!(Instant::now() < until, "{:?}", chatty.0.lock().unwrap());
                thread::yield_now();
            }
        };
        until(&views, &mut [], |shown| levels_on(shown, 0).is_some_and(|levels| levels[0].ink.len() > 100));
        views.faces(1);
        thread::sleep(READS * 2);
        assert!(mouth.is_asked_nothing());
        views.faces(0);
        let ToSpeaker::Say { what, .. } = mouth.asked() else { panic!("nothing is said") };
        assert_eq!((what.app.as_str(), what.voice), ("a", speaker::Voice::Calm));
        mouth.tells(mouth.id, Begun);
        told(&[Begun]);
        mouth.tells(mouth.id, Spoken);
        told(&[Begun, Spoken]);
        views.key(0, Key::Tab, false);
        views.key(0, Key::Enter, false);
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        // A press past the panel is one, too: this app says it again.
        views.press_behind();
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
        mouth.tells(mouth.id, Cut);
        assert!(matches!(mouth.asked(), ToSpeaker::Say { .. }));
        views.key(0, Key::Tab, false);
        assert_eq!(mouth.asked(), ToSpeaker::Stop);
        // For the field to have tried a few times.
        thread::sleep(READS * 3);
        assert!(ear.is_asked_nothing());
        mouth.tells(mouth.id, Cut);
        assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
        told(&[Begun, Spoken, Cut, Cut, Refused]);
        assert!(mouth.is_asked_nothing());
        drop(views);
        app.join().unwrap();
    }

    /// Has a text kept as it starts, and then says it; and what it heard of both.
    #[derive(Clone, Default)]
    struct Greets(Arc<Mutex<Vec<Greeted>>>);

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Greeted {
        Kept(speaker::Kept),
        Said(speaker::Said),
    }

    impl App for Greets {
        type Message = Greeted;

        fn view(&self, _: &ViewContext) -> s4_conduit::s4_rui::View<Greeted> {
            s4_conduit::s4_rui::View::new(view::text("Good morning"))
        }

        fn start(&mut self, cx: &mut Cx<Greeted>) {
            cx.effect(s4_conduit::keep_sound("Good morning", speaker::Voice::Calm, Greeted::Kept).unwrap());
        }

        fn update(&mut self, greeted: Greeted, cx: &mut Cx<Greeted>) {
            self.0.lock().unwrap().push(greeted);
            if greeted == Greeted::Kept(speaker::Kept::Yes) {
                cx.effect(s4_conduit::say("Good morning", speaker::Voice::Calm, Greeted::Said).unwrap());
            }
        }
    }

    /// An app's text is kept though the user has another before them, once there is what speaks; and none is as
    /// that goes, or for an app that may not speak, which what speaks never hears of.
    #[test]
    fn an_app_has_a_text_kept_and_then_says_it() {
        use {
            Greeted::{Kept, Said},
            speaker::Kept::{No, Yes},
        };
        for (may, kept, heard) in [
            (true, Some(Yes), &[Kept(Yes), Said(speaker::Said::NotKept)][..]),
            (true, None, &[Kept(No)]),
            (false, None, &[Kept(No)]),
        ] {
            let (mut views, (mut mouth, socket)) = (Views::for_window(|| (), Board::default()), Mouth::new());
            let (greets, (shell, view)) = (Greets::default(), pair(SocketType::SEQPACKET));
            views.faces(1);
            views.connect("a", shell, May { speak: may, ..May::default() });
            let mut server = Server::new(view, greets.clone()).unwrap();
            let app = thread::spawn(move || {
                while server.turn().is_ok() {
                    let _ = poll(&mut [PollFd::new(&server, PollFlags::IN)], None);
                }
            });
            until(&views, &mut [], |shown| levels_on(shown, 0).is_some());
            views.connect(SPEAKER, socket, May::default());
            if may {
                let asked = mouth.asked();
                let speaker::ToSpeaker::Keep { id, .. } = asked else { panic!("{asked:?}") };
                match kept {
                    Some(kept) => mouth.keeps(id, kept),
                    None => mouth = Mouth::new().0,
                }
            }
            if kept.is_some() {
                views.faces(0);
                assert!(matches!(mouth.asked(), speaker::ToSpeaker::Say { .. }));
                mouth.tells(mouth.id, speaker::Said::NotKept);
            }
            let until = Instant::now() + Duration::from_secs(5);
            while *greets.0.lock().unwrap() != heard {
                assert!(Instant::now() < until, "{:?}", greets.0.lock().unwrap());
                thread::yield_now();
            }
            assert!(!may || kept.is_none() || mouth.is_asked_nothing());
            drop(views);
            app.join().unwrap();
        }
    }

    /// The microphone is closed as the view goes that the user speaks in.
    #[test]
    fn a_view_that_ends_is_not_spoken_in() {
        let (mut two, mut ear) = heard_so_far("Water the");
        two.servers[0] = None;
        assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
    }

    /// Where the user can't speak the marker says so, the microphone stays closed, and the keys go on.
    #[test]
    fn a_user_who_can_not_speak_there_types_on() {
        let marker = |two: &mut Two, says| {
            two.taken();
            assert_eq!(two.views.marker(Instant::now()), Some(Marker::Says(says)));
        };
        let (mut two, ear) = spoken_in([Field::password, |field| field]);
        marker(&mut two, Why::Password);
        drop(ear);
        // With its end, the process is gone.
        until(&two.views, &mut [], |_| !two.views.voice.can_hear());
        two.keys(0, &[Key::Escape]);
        two.views.speak(1, Language::ENGLISH);
        marker(&mut two, Why::Muted);
        two.keys(1, &typing("peas"));
        two.gets(1, "peas", 0);
    }

    /// With nothing that hears, one Escape ends the typing, as if the user had not asked to speak.
    #[test]
    fn an_escape_is_not_for_a_dictation_that_did_not_begin() {
        let mut steps = Steps::new(Names::new(|text| text));
        steps.keys(&[Key::Tab, Key::Char('A')]);
        let speak = Input::Speak { language: Language::ENGLISH, faced: true };
        steps.viewer.input(&mut steps.client, [speak], Instant::now()).unwrap();
        assert!(steps.viewer.kept.typing());
        steps.keys(&[Key::Escape]);
        assert!(!steps.viewer.kept.typing());
    }

    /// A field takes as many words as it has room for, and listens no more then: the marker says why.
    #[test]
    fn a_full_field_says_so() {
        let (mut two, mut ear) = heard_so_far("Peas");
        // As long as a line may be, of which a field takes two.
        let peas = Line::new(&"Peas. ".repeat(340)).unwrap();
        for full in [false, false, true] {
            assert!(ear.is_asked_nothing());
            ear.hears(Heard::Sentence(Some(peas.clone())));
            let times = two.apps[0].got().0.len();
            two.until(|two, _| two.apps[0].got().0.len() > times);
            if full {
                assert!(matches!(ear.asked(), Ok(ToVoice::Cancel { .. })));
                ear.hears(Heard::Ended(Err(Stopped::Cancelled)));
                two.until(|two, _| two.views.marker(Instant::now()) == Some(Marker::Says(Why::Full)));
            }
        }
    }

    /// Whatever the user does, with no wait and the head turning, no key comes to a view that it
    /// is not for, and each comes to the one it is, in order; but one typed elsewhere right after
    /// an Enter that submits, here in capitals, may come to none, as each after it until Escape.
    /// One view has a line, and the other a textarea.
    #[test]
    fn no_key_comes_to_a_view_it_is_not_for() {
        let mut random = 7u32;
        for _ in 0..12 {
            let mut two = Two::of(Views::default(), [|field| field, Field::multiline]);
            two.on_fields();
            // Where the user types, and what they typed and submitted in each.
            let (mut on, mut texts, mut submitted) = (None, [const { String::new() }; 2], 0);
            for c in ('a'..='z').cycle().take(60) {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (ahead, does) = ((random >> 16) as usize % 2, (random >> 20) % 10);
                let to = on.unwrap_or(ahead);
                match does {
                    0 => {
                        two.views.select(ahead, two.field, None);
                        on = Some(ahead);
                    }
                    1 => {
                        two.keys(ahead, &[Key::Escape]);
                        on = None;
                    }
                    2 if to == 0 => {
                        two.keys(ahead, &[Key::Enter]);
                        two.keys(1, &[Key::Char('C'), Key::Escape]);
                        submitted += 1;
                        on = None;
                    }
                    2 => {
                        two.keys(ahead, &[Key::Enter]);
                        texts[1].push('\n');
                        on = Some(1);
                    }
                    _ => {
                        two.keys(ahead, &[Key::Char(c)]);
                        texts[to].push(c);
                        on = Some(to);
                    }
                }
            }
            two.taken();
            two.gets(0, &texts[0], submitted);
            let text = |two: &Two| two.apps[1].got().0.last().map_or(String::new(), |text| text.replace('C', ""));
            two.until(|two, _| text(two) == texts[1]);
        }
    }

    /// After a select in another view the keys go there, however soon, and Enter too; and
    /// stay there as the head turns back.
    #[test]
    fn a_select_takes_the_keys_at_once() {
        for (from, to) in [(0, 1), (1, 0)] {
            for ahead in [from, to] {
                let mut two = Two::new();
                two.on_fields();
                two.keys(from, &typing("x"));
                two.views.select(to, two.field, None);
                two.keys(ahead, &typing("secret"));
                two.keys(ahead, &[Key::Enter]);
                two.gets(to, "secret", 1);
                two.gets(from, "x", 0);
                two.until(|two, _| !two.views.views[from].as_ref().unwrap().shared.may_hold());
            }
        }
    }

    /// Gives `view` as many inputs as there is room for.
    fn fill(view: &AppView) {
        while view.inputs.give(Input::Gaze(None)) {}
    }

    /// A view whose thread had no room for a select, there or elsewhere, or for a key, is told
    /// later that the user stopped typing; but not once they are there again, by a select: where
    /// that or a key was lost, another key is for none.
    #[test]
    fn a_view_left_is_told_once_there_is_room() {
        let at = gaze_at([0; 2]);
        // Where the head is, the key, or none for a select, and whether it is lost.
        let ways = [(1, None, false), (0, Some(Key::Escape), false), (0, None, true), (0, Some(Key::Tab), true)];
        for ((ahead, key, lost), back) in ways.into_iter().flat_map(|way| [(way, false), (way, true)]) {
            let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
            let view = views.views[0].insert(unserved(0, giver));
            views.last = Some(view.shared.clone());
            fill(view);
            match key {
                Some(key) => views.key(ahead, key, false),
                None => views.select(ahead, at, None),
            }
            assert_eq!(views.lost, lost);
            while !inputs.take().unwrap().is_empty() {}
            if back {
                views.select(0, at, None);
            } else if views.lost {
                views.key(0, Key::Char('p'), false);
            }
            views.gaze(1, None);
            views.gaze(1, None);
            let given = inputs.take().unwrap();
            assert!(match given[..] {
                [Input::Select { aim, keymap: None, .. }] => back && aim == at,
                [Input::StopTyping] => !back,
                _ => false,
            });
        }
    }

    /// Two apps, each with a field that has the focus, whose views take what they are given only
    /// when they are told to.
    struct Stepped {
        views: Views,
        apps: [Names; 2],
        steps: [Steps; 2],
        inputs: [Inputs; 2],
    }

    impl Stepped {
        fn new() -> Stepped {
            let apps = [(); 2].map(|()| Names::new(|text| text));
            let steps = [0, 1].map(|n| {
                let mut steps = Steps::connected_on(n, apps[n].clone());
                steps.lay_out();
                steps
            });
            let mut views = Views::default();
            let inputs = [0, 1].map(|n| {
                let (giver, inputs) = inputs().unwrap();
                let shared = steps[n].viewer.shared.clone();
                views.views[n] = Some(AppView { shared, ..unserved(n, giver) });
                inputs
            });
            let mut two = Stepped { views, apps, steps, inputs };
            for n in [0, 1] {
                two.keys(n, &[Key::Tab]);
                two.take();
            }
            two
        }

        fn keys(&mut self, ahead: usize, keys: &[Key]) {
            keys.iter().for_each(|&key| self.views.key(ahead, key, false));
        }

        /// Leaves no room for a key to the first view, until it takes what it was given.
        fn fill(&self) {
            fill(self.views.views[0].as_ref().unwrap());
        }

        /// Has the views take all that they were given, and the apps what they send, with the
        /// head on none of them.
        fn take(&mut self) {
            self.face(2);
        }

        /// So with the head on the panel `ahead`.
        fn face(&mut self, ahead: usize) {
            // Told as at each frame, and again once there is room.
            for _ in 0..2 {
                self.views.gaze(ahead, None);
                for (steps, inputs) in self.steps.iter_mut().zip(&self.inputs) {
                    while let given @ [_, ..] = &inputs.take().unwrap()[..] {
                        steps.viewer.input(&mut steps.client, given.iter().copied(), Instant::now()).unwrap();
                    }
                    steps.settle();
                    steps.lay_out();
                }
            }
        }
    }

    /// Once a key is lost, a Tab or a letter, as one typed elsewhere before the view took the
    /// Enter that ended typing, or one there was no room for, what follows comes to no view,
    /// wherever the head is and whether the view took all by then: until a select, there or
    /// anywhere, or an Escape, which does nothing else.
    #[test]
    fn what_follows_a_lost_key_is_for_none() {
        for way in 0..64 {
            // Whether there was no room for the key, whether the views take all before each of
            // what follows, whether the key is a Tab, whether the head turns back meanwhile, and
            // on which panel the select is, the last with no view, or none for an Escape.
            let [full, late, tab, back] = [0, 1, 2, 3].map(|bit| way >> bit & 1 == 1);
            let select = [None, Some(0), Some(1), Some(2)][way >> 4];
            let last = usize::from(back);
            let mut two = Stepped::new();
            two.keys(0, &[Key::Char('x')]);
            two.take();
            if full {
                two.fill();
            } else {
                two.keys(1, &[Key::Enter]);
            }
            two.keys(1, &[if tab { Key::Tab } else { Key::Char('s') }]);
            for ahead in [1 - last, last] {
                if late {
                    two.take();
                }
                two.keys(ahead, &typing("pw"));
                two.views.key(ahead, Key::Down, true);
            }
            if let Some(on) = select {
                if full {
                    two.take();
                }
                let at = two.steps[1].target(0).1;
                two.views.select(on, gaze_at(at), None);
            } else {
                two.keys(last, &[Key::Escape]);
                assert_eq!(two.inputs[1].take().unwrap(), []);
            }
            two.keys(1, &typing("ok"));
            two.take();
            two.keys(1, &[Key::Escape]);
            two.keys(0, &[Key::Char('y')]);
            two.take();
            let submitted = if full { vec![] } else { vec!["x"] };
            let texts: [&[&str]; 2] = match select {
                Some(0) => [&["x", "xo", "xok", "xoky"], &[]],
                _ => [&["x", "xy"], &["o", "ok"]],
            };
            let way = format!("full: {full}, late: {late}, tab: {tab}, back: {back}, select: {select:?}");
            assert_eq!(two.apps.each_ref().map(|app| app.got().0), texts, "{way}");
            assert_eq!(two.apps.map(|app| app.got().1), [submitted, vec![]], "{way}");
        }
    }

    /// So it is with a key typed at a panel before its view is there, or once it ended.
    #[test]
    fn a_key_for_no_view_is_lost() {
        for ended in [false, true] {
            let mut views = Views::default();
            if ended {
                let mut server = connect(&mut views, "a", Names::new(|text| text));
                until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
                drop(server);
                until(&views, &mut [], |shown| says(shown, 0, "a", Some("stopped")));
            }
            // Of a key held since before, it does not count.
            views.key(0, Key::Down, true);
            assert!(!views.lost);
            views.key(0, Key::Escape, false);
            assert!(!views.lost);
            views.key(0, Key::Char('x'), false);
            let app = Names::new(|text| text);
            let mut server = connect(&mut views, "a", app.clone());
            until(&views, &mut [&mut server], |shown| says(shown, 0, "a", None));
            for (text, end) in [("pw", Key::Escape), ("ok", Key::Enter)] {
                views.key(0, Key::Tab, false);
                typing(text).into_iter().chain([end]).for_each(|key| views.key(0, key, false));
            }
            until(&views, &mut [&mut server], |_| !app.got().1.is_empty());
            assert_eq!(app.got(), (vec!["o".into(), "ok".into()], vec!["ok".into()]));
        }
    }

    /// The repeat of a key held may be lost, as when the head turns from the view, and the keys go
    /// on.
    #[test]
    fn the_loss_of_a_repeat_does_not_count() {
        use Key::{BackTab, Backspace, Char, Down, Tab};
        for key in [Down, Backspace, Tab, BackTab, Char(' ')] {
            for full in [false, true] {
                let mut two = Stepped::new();
                if full {
                    two.keys(0, &[Char('x')]);
                    two.take();
                    two.fill();
                } else {
                    two.keys(0, &[Down]);
                }
                two.views.key(1, key, true);
                two.take();
                two.keys(1, &typing("pw"));
                two.take();
                let texts: [&[&str]; 2] = if full { [&["x", "xp", "xpw"], &[]] } else { [&[], &["p", "pw"]] };
                assert_eq!(two.apps.map(|app| app.got().0), texts, "{key:?}, full: {full}");
            }
        }
    }

    /// After a key that ends typing in a view while the head is turned to another, what follows is
    /// for neither, however late it is typed, until an Escape; but for the one ahead if that key was
    /// Escape.
    #[test]
    fn a_key_that_ends_typing_elsewhere_gives_the_keys_to_none() {
        use Key::{BackTab, Enter, Escape, Tab};
        // From the last field Shift+Tab goes to a button, and Tab from the first.
        for (before, ends) in [(None, Tab), (Some(BackTab), BackTab), (None, Enter), (None, Escape)] {
            let mut two = Stepped::new();
            two.keys(0, before.as_slice());
            two.keys(0, &typing("al"));
            two.keys(1, &typing("ice"));
            two.keys(1, &[ends]);
            two.take();
            two.keys(1, &typing("secret"));
            two.take();
            let last = |app: &Names| app.got().0.last().cloned().unwrap_or_default();
            let given = if ends == Escape { "secret" } else { "" };
            assert_eq!(two.apps.each_ref().map(last), ["alice", given], "{ends:?}");
            two.keys(1, &[Escape]);
            two.keys(0, &typing("!"));
            two.take();
            // On the button now, or still in the field.
            let on = if matches!(ends, Tab | BackTab) { "alice" } else { "alice!" };
            assert_eq!(two.apps.each_ref().map(last), [on, given], "{ends:?}");
        }
    }

    /// The keys that come before an app's first layout are for none, and so is what follows,
    /// though the app asks for the focus on a field, until Escape.
    #[test]
    fn keys_before_the_first_layout_are_for_none() {
        for meanwhile in [false, true] {
            let names = Names { asks: true, ..Names::new(|text| text) };
            let mut steps = Steps::connected(names.clone());
            let early = [&typing("al")[..], &[Key::Tab]].concat();
            if meanwhile {
                steps.type_meanwhile(&early);
            } else {
                steps.keys(&early);
            }
            steps.lay_out();
            steps.keys(&typing("secret"));
            steps.keys(&[Key::Escape]);
            steps.keys(&typing("ok"));
            steps.settle();
            assert_eq!(names.got().0, ["o", "ok"], "{meanwhile}");
        }
    }

    /// How the keys come to be for none: a Tab ends typing elsewhere, there is no room for a key,
    /// or the app typed in has gone.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Loss {
        Ended,
        NoRoom,
        Gone,
    }

    /// While the keys are for none, and as soon as they are, the view the head is on says so,
    /// wherever it turns, until Escape or a select. The loss of a repeat does not count.
    #[test]
    fn the_view_ahead_says_that_the_keys_are_for_none() {
        // With the head on each panel, whether each view says it.
        let says_so = |two: &mut Stepped| {
            [0, 1, 2].map(|ahead| {
                two.face(ahead);
                [0, 1].map(|panel| says(&two.views.shown(), panel, "app", Some(LOST)))
            })
        };
        for (loss, select) in
            [Loss::Ended, Loss::NoRoom, Loss::Gone].into_iter().flat_map(|loss| [(loss, false), (loss, true)])
        {
            let mut two = Stepped::new();
            two.keys(0, &typing("al"));
            two.take();
            if loss == Loss::Gone {
                two.views.views[0] = None;
            }
            for (key, repeat) in [(Key::Down, true), (Key::Tab, false)] {
                assert_eq!(says_so(&mut two), [[false; 2]; 3], "{loss:?}");
                if loss == Loss::NoRoom {
                    two.fill();
                }
                two.views.key(1, key, repeat);
            }
            assert_eq!(says_so(&mut two), [[loss != Loss::Gone, false], [false, true], [false; 2]], "{loss:?}");
            if select {
                two.views.select(2, gaze_at([0; 2]), None);
            } else {
                two.keys(0, &[Key::Escape]);
            }
            assert_eq!(says_so(&mut two), [[false; 2]; 3], "{loss:?}");
            // Nor as the next key is given, before its view took it.
            two.keys(0, &[Key::Char('!')]);
            two.views.gaze(0, None);
            assert!(two.views.views[0].as_ref().is_none_or(|view| !view.says_lost), "{loss:?}");
        }
    }

    /// Once an app stops whose view said that the keys are for none, they are so until Escape: then
    /// they are for the view ahead.
    #[test]
    fn after_an_escape_no_key_is_lost_for_an_app_that_stopped() {
        let mut two = Two::new();
        two.on_fields();
        two.keys(0, &typing("al"));
        two.keys(1, &[Key::Tab]);
        two.taken();
        two.servers[0] = None;
        two.until(|_, shown| says(shown, 0, "a", Some("stopped")));
        for (keys, status) in [(vec![], Some(LOST)), (vec![Key::Escape], None)] {
            two.keys(1, &keys);
            two.views.gaze(1, None);
            two.until(|_, shown| says(shown, 1, "b", status));
        }
        two.keys(1, &typing("ok"));
        two.gets(1, "ok", 0);
    }

    /// Only a view that shows says it, as only there Escape gives the next key to anything: not
    /// one that has yet to show, nor one that stopped.
    #[test]
    fn a_view_that_does_not_show_says_nothing_of_the_keys() {
        let mut steps = Steps::connected(Demo::default());
        let shown = |steps: &Steps| {
            let mut shown = Frame::default();
            shown[0] = Some(lock(&steps.viewer.shared).shown.clone());
            shown
        };
        steps.viewer.input(&mut steps.client, [Input::SayLost(true)], Instant::now()).unwrap();
        assert!(notes(&shown(&steps), 0, "app is starting…"));
        steps.lay_out();
        assert!(says(&shown(&steps), 0, "app", Some(LOST)));
        steps.viewer.hand_over(true);
        assert!(says(&shown(&steps), 0, "app", Some("stopped")));
    }

    /// A view with no room to be told that it is to say so is told later, which is due until then.
    #[test]
    fn a_busy_view_is_told_later_that_the_keys_are_for_none() {
        let ((giver, inputs), mut views) = (inputs().unwrap(), Views::default());
        fill(views.views[0].insert(unserved(0, giver)));
        views.key(2, Key::Char('s'), false);
        assert!(!views.gaze(0, None));
        while !inputs.take().unwrap().is_empty() {}
        assert!(views.gaze(0, None));
        assert_eq!(inputs.take().unwrap(), [Input::SayLost(true)]);
    }

    /// A field for a PIN, which goes once anything is typed in it, and one for a name: the texts
    /// typed in either.
    #[derive(Clone, Default)]
    struct Goes([Arc<Mutex<Vec<String>>>; 2]);

    impl App for Goes {
        type Message = (usize, String);

        fn view(&self, _context: &ViewContext) -> s4_rui::View<(usize, String)> {
            let field = |id, n| view::field("", move |text| (n, text)).with_id(Id::root(id));
            let pin = self.0[0].lock().unwrap().is_empty().then(|| field("pin", 0));
            let page = pin.into_iter().fold(view::column(), |page, pin| page.child(pin));
            s4_rui::View::new(page.child(field("name", 1)))
        }

        fn update(&mut self, (n, text): (usize, String), _cx: &mut Cx<(usize, String)>) {
            self.0[n].lock().unwrap().push(text);
        }
    }

    /// Once the field typed in has gone, what is typed on is for none, whether it types or is a
    /// Tab, and so is what follows, until Escape; which ends the typing at once if nothing was.
    #[test]
    fn a_key_for_a_field_that_has_gone_is_lost() {
        for on in [&[][..], &[Key::Char('2')], &[Key::Tab], &[Key::Enter]] {
            let app = Goes::default();
            let mut steps = Steps::new(app.clone());
            steps.keys(&[Key::Tab, Key::Char('1')]);
            steps.settle();
            steps.lay_out();
            let held = Input::Key { key: Key::Backspace, faced: true, repeat: true };
            steps.viewer.input(&mut steps.client, [held], Instant::now()).unwrap();
            assert!(!steps.viewer.lost && steps.viewer.kept.typing());
            steps.keys(on);
            assert!(!steps.viewer.kept.changed(), "it is drawn as it is");
            if !on.is_empty() {
                steps.keys(&[Key::Tab, Key::Char('3')]);
                assert!(steps.viewer.shared.lost.load(Ordering::Relaxed), "{on:?}");
            }
            steps.keys(&[Key::Escape, Key::Tab]);
            steps.keys(&typing("ok"));
            steps.settle();
            assert_eq!(app.0.map(|texts| texts.lock().unwrap().clone()), [vec!["1"], vec!["o", "ok"]], "{on:?}");
        }
    }

    /// A shell that waits is woken once the next keys are for none, and once they are for a view.
    #[test]
    fn a_view_whose_keys_are_lost_wakes_the_shell() {
        let mut steps = Steps::new(Names::new(|text| text));
        let woken = Arc::new(AtomicU64::new(0));
        let wakes = woken.clone();
        steps.viewer.wake = Some(Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        }));
        for (key, times) in [(Key::Tab, 1), (Key::Char('p'), 1), (Key::Escape, 2)] {
            let lost = Input::Key { key, faced: false, repeat: false };
            steps.viewer.input(&mut steps.client, [lost], Instant::now()).unwrap();
            assert_eq!(woken.load(Ordering::Relaxed), times, "{key:?}");
        }
    }

    /// The Escape that ends that does only that: it dismisses no dialog, as the next one does.
    #[test]
    fn an_escape_after_a_lost_key_dismisses_nothing() {
        let mut steps = Steps::new(Asks::default());
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.lay_out();
        let lost = Input::Key { key: Key::Tab, faced: false, repeat: false };
        steps.viewer.input(&mut steps.client, [lost], Instant::now()).unwrap();
        for levels in [2, 1] {
            steps.keys(&[Key::Escape]);
            steps.settle();
            steps.lay_out();
            assert_eq!(steps.viewer.shown.as_ref().unwrap().view.levels().len(), levels);
        }
    }

    /// Once the app typed in closed, or started again, the rest is for no app, what comes after
    /// an Enter too, until Escape or a select.
    #[test]
    fn what_is_typed_for_an_app_that_has_gone_is_for_none() {
        for again in [false, true] {
            for select in [false, true] {
                let mut two = Two::new();
                two.on_fields();
                two.keys(0, &typing("se"));
                two.taken();
                two.servers[0] = None;
                two.until(|_, shown| says(shown, 0, "a", Some("stopped")));
                if again {
                    two.servers[0] = Some(connect(&mut two.views, "a", two.apps[0].clone()));
                    two.until(|_, shown| says(shown, 0, "a", None));
                }
                two.keys(1, &typing("cret"));
                two.keys(1, &[Key::Tab, Key::Enter, Key::Char('c')]);
                if select {
                    two.views.select(1, two.field, None);
                } else {
                    two.keys(1, &[Key::Escape]);
                }
                two.keys(1, &typing("b"));
                two.gets(1, "b", 0);
                assert!(!two.apps[0].got().0.concat().contains('c'));
            }
        }
    }

    /// A list of forty rows, more than the panel shows.
    struct Rows;

    impl App for Rows {
        type Message = u64;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<u64> {
            let rows = (0..40).map(|row| ListItem::new(format!("row {row}"))).collect();
            s4_rui::View::new(view::list(rows, std::convert::identity).build())
        }

        fn update(&mut self, _row: u64, _cx: &mut Cx<u64>) {}
    }

    /// Keys that scroll a list under a gaze held still keep the focus: the row
    /// then under the gaze counts as dwelt on.
    #[test]
    fn keys_scrolling_a_list_under_the_gaze_keep_the_focus() {
        let mut steps = Steps::new(Rows);
        let ((first, at), start) = (steps.target(0), Instant::now());
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(first));
        steps.keys(&[Key::Down; 39]);
        let last = Some(Target { part: Part::Item(39), ..first });
        assert_eq!(steps.viewer.kept.focus(), last);
        assert!(steps.viewer.gazed().is_some_and(|under| under != first), "scrolled under the gaze");
        steps.gaze(Some(at), start + 2 * DWELL);
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.kept.focus(), last);
    }

    /// A wheel scrolls the list under the pointer, and leaves the focus: neither what the
    /// pointer was about to have dwelt on takes it, nor what comes under it.
    #[test]
    fn a_wheel_scrolls_and_leaves_the_focus() {
        let mut steps = Steps::new(Rows);
        let ((first, at), start) = (steps.target(0), Instant::now());
        steps.gaze(Some(at), start);
        steps.viewer.input(&mut steps.client, [Input::Scroll(gaze_at(at).gaze, 200.0)], start + DWELL / 2).unwrap();
        assert!(steps.viewer.gazed().is_some_and(|under| under != first), "scrolled");
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.kept.focus(), None);
    }

    /// A key that scrolls a list from under a gaze that is about to have dwelt is not undone
    /// by that.
    #[test]
    fn a_key_that_scrolls_ends_a_dwell() {
        let mut steps = Steps::new(Rows);
        let ((_, at), start) = (steps.target(1), Instant::now());
        steps.gaze(Some(at), start);
        let row = |steps: &Steps| steps.viewer.gazed();
        let first = row(&steps);
        steps.keys(&[Key::PageDown]);
        let paged = row(&steps);
        assert_ne!(paged, first);
        steps.dwell(start + DWELL);
        assert_eq!((row(&steps), steps.viewer.kept.focus()), (paged, None));
    }

    /// A button that opens a dialog, which its × closes.
    #[derive(Default)]
    struct Asks(bool);

    impl App for Asks {
        type Message = bool;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<bool> {
            let page = view::column().button("Clear", true);
            let ask = || view::dialog().header(view::text("Clear the bench?")).on_dismiss(false).build();
            s4_rui::View::new(if self.0 { page.child(ask()) } else { page })
        }

        fn update(&mut self, open: bool, _cx: &mut Cx<bool>) {
            self.0 = open;
        }
    }

    /// A dialog rises from the panel to its level as it opens, once, handed over no more for
    /// it; Escape has the app close it, and the focus is back on what opened it.
    #[test]
    fn a_dialog_rises_and_is_dismissed() {
        let mut steps = Steps::new(Asks::default());
        steps.keys(&[Key::Tab, Key::Enter]);
        let clear = steps.viewer.kept.focus();
        steps.settle();
        steps.lay_out();
        let height = steps.viewer.shown.as_ref().unwrap().view.levels()[1].height;
        let rose = |steps: &Steps| lock(&steps.viewer.shared).shown.levels[1].rose;
        let first = rose(&steps);
        assert!(first.from == -height && first.since <= clock(ClockId::Monotonic), "{first:?}");
        // The gaze meets it where it is laid out.
        let (close, at) = steps.target(1);
        steps.viewer.aim = Some(gaze_at(at));
        assert_eq!(steps.viewer.gazed(), Some(close));
        steps.viewer.aim = None;
        steps.keys(&[Key::Tab]);
        steps.viewer.hand_over(false);
        assert!(rose(&steps) == first && steps.viewer.kept.focus() != clear);
        steps.keys(&[Key::Escape]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.shown.as_ref().unwrap().view.levels().len(), 1);
        assert_eq!(steps.viewer.kept.focus(), clear);
    }

    /// A switch that is turned has its knob go over from where it was, however often the view
    /// is handed over meanwhile; and turned back on its way, from where it is then.
    #[test]
    fn a_knob_goes_over() {
        let laid_out = |child: s4_rui::Node<()>| {
            let mut root = s4_rui::View::new(view::column().child(child)).into_protocol();
            root.children[0].id = 7;
            drawn(root)
        };
        let switch = |on| laid_out(view::switch("Heater", on, |_| ()));
        let (views, mut places) = ([switch(false), switch(true)], Vec::new());
        let left = |on: usize| views[on].levels()[0].moving[0].left;
        let mut went = |on: usize, now| {
            let mut levels = levels(0, "app", &views[on], None);
            places = go(&mut levels, views[on].levels(), &places, Duration::from_millis(now));
            levels[0].moving[0].1
        };
        let far = left(1) - left(0);
        assert!(far > 0.0 && went(0, 1000).from == 0.0);
        let there = went(1, 2000);
        assert_eq!(there, Went { from: -far, since: Duration::from_millis(2000) });
        assert_eq!(went(1, 2050), there);
        let back = went(0, 2050);
        assert!(0.0 < back.from && back.from < far, "{back:?}");
        assert_eq!(went(1, 9000).from, -far);

        // It doesn't come from where a level of the same node was.
        let dialog = laid_out(view::dialog().header(view::text("Heater")).on_dismiss(()).build());
        let places = go(&mut levels(0, "app", &dialog, None), dialog.levels(), &[], Duration::ZERO);
        let mut levels = levels(0, "app", &views[0], None);
        go(&mut levels, views[0].levels(), &places, Duration::from_secs(1));
        assert_eq!(levels[0].moving[0].1.from, 0.0);
    }

    /// What is chosen goes over within its box, however wide it is by then and whichever row
    /// it comes from, and also if the box is narrower in another drawing.
    #[test]
    fn what_goes_over_stays_in_its_box() {
        let laid_out = |child| drawn(s4_rui::View::<()>::new(view::column().child(child)).into_protocol());
        let tabs = |on, _| {
            let labels = vec!["Conversations and threads", "Files", "Info"];
            let tabs = view::tabs(labels, on, view::text("Seeds"), |_| ()).build();
            laid_out(view::dialog().body(tabs).build())
        };
        let segmented = |on, wide| {
            let options = ["A rather long name"; 5];
            laid_out(view::segmented(options, on, |_| ()).width_units(wide))
        };
        // From the least to the greatest of the pixels across, of what has one of `roles`.
        let across = |levels: &[Level], now, roles: &[Role]| {
            let mut shown: [Option<Shown>; PANELS] = Default::default();
            shown[0] = Some(Shown { levels: levels.into(), ..Shown::default() });
            let scene = Scene::new(now, Quat::IDENTITY, 1.0, None, &shown);
            let colors: Vec<_> = roles.iter().map(|role| role.color()).collect();
            let vertices = scene.runs().into_iter().flat_map(|run| run.parts.concat());
            let at = vertices.filter(|vertex| colors.contains(&vertex.color)).map(|vertex| on(0, vertex.at)[0]);
            at.fold([f32::MAX, f32::MIN], |[least, most], x| [least.min(x), most.max(x)])
        };
        let goes_over = |view: &dyn Fn(u32, f64) -> View, drawn: [(u32, f64); 3]| {
            let (mut places, mut last) = (Vec::new(), Vec::new());
            for (late, (on, wide)) in (0..).zip(drawn) {
                let view = view(on, wide);
                last = levels(0, "app", &view, None);
                places = go(&mut last, view.levels(), &places, late * Duration::from_millis(10));
            }
            let (levels, since) = (last, Duration::from_millis(20));
            let [from, to] = across(&levels, since, &[Role::Surface]);
            // The box is a border wider than its fill, which is what is found here: 2 pixels, and
            // 1 to spare.
            for late in 0..=13 {
                let [left, right] = across(&levels, since + late * Duration::from_millis(10), &[Role::Accent]);
                assert!(from - 3.0 < left && right < to + 3.0, "{drawn:?}, {late}: {left} {right} in {from} {to}");
            }
        };
        goes_over(&tabs, [(2, 0.0), (2, 0.0), (0, 0.0)]);
        goes_over(&tabs, [(0, 0.0), (0, 0.0), (2, 0.0)]);
        goes_over(&segmented, [(3, 82.0), (3, 82.0), (4, 82.0)]);
        goes_over(&segmented, [(4, 82.0), (4, 82.0), (3, 82.0)]);
        goes_over(&segmented, [(1, 82.0), (1, 82.0), (1, 30.0)]);
        // On its way as the box gets narrower, and at the left of both.
        goes_over(&segmented, [(3, 82.0), (0, 82.0), (0, 30.0)]);
    }

    /// How the knob of the one switch of a view, as last handed over, came where it is, if it
    /// moves.
    fn knob(steps: &Steps) -> Option<Went> {
        Some(lock(&steps.viewer.shared).shown.levels[0].moving.first()?.1)
    }

    /// A knob that is turned goes over, but not from where it was in another document, which
    /// only looks the same; and nothing moves once the app stopped, as if it still worked.
    #[test]
    fn nothing_goes_over_from_another_document_or_once_the_app_stopped() {
        let mut steps = Steps::new(Switch(Arc::new(Mutex::new((false, true, Vec::new())))));
        steps.keys(&[Key::Tab]);
        for other in [false, true] {
            steps.keys(&[Key::Enter]);
            steps.settle();
            if other {
                steps.viewer.shown.as_mut().unwrap().drawing.document += 1;
            }
            steps.lay_out();
            assert_eq!(knob(&steps).unwrap().from == 0.0, other);
        }
        steps.viewer.hand_over(true);
        assert_eq!(knob(&steps), None);
    }

    /// A gaze at `point`, of a head that does not tremble.
    fn gaze_at(point: [u16; 2]) -> Aim {
        point.map(f32::from).into()
    }

    /// A menu beside a button, and how often that was pressed.
    struct Tools(Presses);

    impl App for Tools {
        type Message = u32;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<u32> {
            let menu = view::menu("Tools", vec![MenuItem::item("Plane")], |_| 0);
            s4_rui::View::new(view::row().gap(20.0).child(menu).button("Sharpen", 1))
        }

        fn update(&mut self, more: u32, _cx: &mut Cx<u32>) {
            *self.0.0.lock().unwrap() += more;
        }
    }

    /// While a menu is open, the gaze that rests out of it leaves the focus in it, and a press
    /// there only closes it: the next one presses what is there.
    #[test]
    fn a_menu_closes_by_a_press_elsewhere() {
        let presses = Presses::default();
        let mut steps = Steps::new(Tools(presses.clone()));
        let ([(menu, at_menu), (_, at_button)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        let levels = |steps: &Steps| steps.viewer.shown.as_ref().unwrap().view.levels().len();
        steps.select(at_menu);
        assert_eq!(levels(&steps), 2);
        let (item, _) = steps.target(2);
        steps.gaze(Some(at_button), start);
        steps.dwell(start + DWELL);
        assert_eq!((levels(&steps), steps.viewer.kept.focus()), (2, Some(item)));
        for pressed in [0, 1] {
            steps.select(at_button);
            steps.settle();
            assert_eq!((levels(&steps), *presses.0.lock().unwrap()), (1, pressed));
            assert_eq!(steps.viewer.kept.focus() == Some(menu), pressed == 0);
        }
    }

    /// The pills of a scroll across go once the user has looked elsewhere for a while, and come back as they look
    /// at it, with the view as it was drawn; and nothing is handed over while neither is so. The select at
    /// one that is gone, or on its way back, presses nothing. Until there was any gaze they show.
    #[test]
    fn pills_show_while_the_user_is_at_their_scroll() {
        let (mut steps, start) = (Steps::new(Terms), Instant::now());
        let ((_, beside), (_, at_pill)) = (steps.target(0), steps.target(1));
        let after = |seconds| start + Duration::from_secs(seconds);
        assert_eq!([0, 9].map(|seconds| steps.pill(after(seconds))), [(true, false); 2]);
        steps.gaze(Some(beside), after(10));
        assert_eq!(steps.pill(after(10)), (true, false));
        assert!(steps.viewer.pills.goes().is_some_and(|at| at < after(11)));
        assert_eq!([11, 12].map(|seconds| steps.pill(after(seconds))), [(false, true), (false, false)]);
        for (at, scrolls, comes) in [(13, false, true), (13, false, false), (14, true, false)] {
            let select = Input::Select { aim: gaze_at(at_pill), keymap: None, at: after(at) };
            steps.viewer.input(&mut steps.client, [select], after(at)).unwrap();
            assert_eq!((steps.is_scrolled(), steps.pill(after(at))), (scrolls, (true, comes)), "{at}");
        }
    }

    /// The select at a pill of an open popover, gone or on its way back, leaves that open, and is taken:
    /// the next keys may be for another view.
    #[test]
    fn a_popover_stays_open_for_a_press_at_its_pill() {
        let (mut steps, start) = (Steps::new(Unfolds), Instant::now());
        let (_, at_button) = steps.target(0);
        let after = |tenths| start + Duration::from_millis(100) * tenths;
        steps.select(at_button);
        let view = &steps.viewer.shown.as_ref().unwrap().view;
        let mut targets = view.targets().iter();
        let n = targets.position(|(at, shown)| matches!(at.part, Part::Scroll(_)) && shown.is_some()).unwrap();
        let (_, at_pill) = steps.target(n);
        steps.gaze(Some(at_button), after(0));
        assert_eq!([0, 9].map(|tenths| steps.pill(after(tenths)).0), [true, false]);
        let mut pills = |tenths| {
            steps.press_at(gaze_at(at_pill), after(tenths));
            steps.viewer.watch(after(tenths));
            lock(&steps.viewer.shared).shown.levels.get(1).map(|popover| popover.pills.len())
        };
        assert_eq!([10, 11, 13].map(&mut pills), [Some(1), Some(1), Some(2)]);
    }

    /// A select beside an open popover closes it and does nothing else, one on it does nothing, and one on another button
    /// is for that.
    #[test]
    fn a_popover_closes_by_a_press_beside_it() {
        /// Whether it is open, and how often something else was pressed.
        #[derive(Default)]
        struct Basket(bool, usize);

        impl App for Basket {
            type Message = Option<bool>;

            fn view(&self, _context: &ViewContext) -> s4_rui::View<Option<bool>> {
                let basket = view::popover(view::button("Basket", Some(true))).on_dismiss(Some(false));
                let basket = if self.0 { basket.content(view::text("Peas").height_units(5.0)) } else { basket };
                let other = view::button(format!("Weed {}", "I".repeat(self.1)), None);
                s4_rui::View::new(view::row().child(basket).child(other))
            }

            fn update(&mut self, does: Option<bool>, _cx: &mut Cx<Option<bool>>) {
                match does {
                    Some(open) => self.0 = open,
                    None => self.1 += 1,
                }
            }
        }

        let mut steps = Steps::new(Basket::default());
        let select = |steps: &mut Steps, at: [u16; 2]| {
            steps.select(at);
            steps.goes();
        };
        let (_, basket) = steps.target(0);
        select(&mut steps, basket);
        let is_open = |steps: &Steps| lock(&steps.viewer.shared).shown.levels.len() > 1;
        let [[left, top], _] = lock(&steps.viewer.shared).shown.levels[1].surfaces[0].0;
        select(&mut steps, [left, top].map(|side| side as u16 + 4));
        assert!(is_open(&steps));
        let (_, other) = steps.target(1);
        select(&mut steps, other);
        assert!(is_open(&steps), "that is the app's to say");
        select(&mut steps, [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as u16 - 4));
        assert!(!is_open(&steps));
    }

    /// A pill that the gaze put the focus on goes too. But Enter and Space press it at once all the same,
    /// and it stays, wherever the user looks, as long as they go by the keys.
    #[test]
    fn a_pill_stays_for_the_keys() {
        for key in [Key::Enter, Key::Space] {
            let (mut steps, start) = (Steps::new(Terms), Instant::now());
            let ((_, beside), (pill, at_pill)) = (steps.target(0), steps.target(1));
            let after = |seconds| start + Duration::from_secs(seconds);
            steps.gaze(Some(at_pill), after(0));
            steps.dwell(after(1));
            assert_eq!(steps.viewer.kept.focus(), Some(pill));
            steps.gaze(None, after(1));
            assert_eq!([1, 2].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
            steps.keys(&[key]);
            assert!(steps.is_scrolled());
            assert_eq!([3, 9].map(|seconds| steps.pill(after(seconds))), [(true, true), (true, false)]);
            // The gaze takes the focus away from there, and then the pill goes.
            steps.gaze(Some(beside), after(10));
            assert_eq!([10, 19].map(|seconds| steps.pill(after(seconds)).0), [true; 2]);
            steps.dwell(after(20));
            assert_eq!([20, 21].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
        }
    }

    /// A key that scrolls from elsewhere shows the pills of what it scrolls, for as long as a look past
    /// them does.
    #[test]
    fn pills_show_as_a_key_scrolls_from_elsewhere() {
        let (mut steps, start) = (Steps::new(Terms), Instant::now());
        let (_, beside) = steps.target(0);
        let after = |seconds| start + Duration::from_secs(seconds);
        steps.gaze(Some(beside), after(0));
        assert_eq!([0, 1].map(|seconds| steps.pill(after(seconds)).0), [true, false]);
        steps.keys(&[Key::Right]);
        assert!(steps.is_scrolled());
        assert_eq!([2, 3, 4].map(|seconds| steps.pill(after(seconds))), [(true, true), (false, true), (false, false)]);
    }

    /// More texts side by side than show.
    fn terms() -> NodeBuilder<()> {
        let terms = (0..60).fold(view::row().gap(2.0), |terms, n| terms.text(format!("Term {n}")));
        view::scroll().axis(ScrollAxis::Horizontal).child(terms)
    }

    /// A button, and beside it a scroll across.
    struct Terms;

    impl App for Terms {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let terms = view::column().child(terms()).build().grow(1.0);
            s4_rui::View::new(view::row().child(view::column().button("Agree", ())).child(terms))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
    }

    /// A button that opens them.
    struct Unfolds;

    impl App for Unfolds {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            s4_rui::View::new(view::popover(view::button("Terms", ())).content(terms()))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
    }

    /// A list of 300 rows, of which rui sends as many as it is told show, and some around.
    struct Lazy;

    impl App for Lazy {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let rows = VirtualizationSpec { start: 0, total: 300, exact: true, estimated_item_extent: 1.0, epoch: 0 };
            let row = |n: u64| view::button_at(Id::root("row").key(n), format!("row {n}"), ()).into();
            s4_rui::View::new(view::scroll().virtualize(rows, move |range| range.map(row).collect()))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {}
    }

    /// A list goes on past the rows its app sent first, to its last: the app is told what
    /// shows, and sends the rows around, each time once; and the focus stays in it.
    #[test]
    fn a_list_goes_on_to_its_last_row() {
        let mut steps = Steps::new(Lazy);
        // The rows that show, and the first that is here.
        let rows = |steps: &Steps| {
            let root = &steps.client.documents().document().unwrap().root;
            let start = root.virtualization.unwrap().start;
            let shown = steps.viewer.shown.as_ref().unwrap().view.targets().iter().filter(|(_, shown)| shown.is_some());
            let row = |node| root.children.iter().position(|row| row.id == node).map(|at| start + at as u64);
            (shown.filter_map(|(target, _)| row(target.node)).collect::<Vec<_>>(), start)
        };
        let (mut slices, mut ends) = (Vec::new(), Vec::new());
        for key in [Key::Tab].into_iter().chain([Key::PageDown; 40]).chain([Key::Home, Key::End]) {
            steps.keys(&[key]);
            steps.settle();
            steps.lay_out();
            let (rows, start) = rows(&steps);
            assert!(rows.len() > 10 && rows.is_sorted_by(|above, row| above + 1 == *row), "{key:?}: {rows:?}");
            assert!(steps.viewer.kept.focus().is_some(), "{key:?}");
            slices.push(start);
            ends.push([rows[0], rows[rows.len() - 1]]);
        }
        let [.., [_, paged], [home, _], [_, end]] = ends[..] else { panic!("{ends:?}") };
        assert_eq!([paged, home, end], [299, 0, 299]);
        slices.dedup();
        assert!(slices.len() <= 14, "a slice for each two pages or so: {slices:?}");
        let acknowledged = steps.acknowledged();
        for _ in 0..3 {
            steps.settle();
            steps.lay_out();
        }
        assert_eq!(steps.acknowledged(), acknowledged, "nothing more to tell");
    }

    /// What shows of a list is told once there is room for it, if there was none.
    #[test]
    fn what_shows_is_told_at_last() {
        let mut steps = Steps::new(Lazy);
        let drawn = steps.viewer.shown.as_ref().unwrap().drawing;
        while steps.client.try_send(UiEvent::Focus { node: None }, drawn).unwrap().is_some() {}
        steps.keys(&[Key::End]);
        assert!(matches!(steps.viewer.kept.report(), Some(UiEvent::Scrolled { last: 299, .. })));
        while steps.viewer.kept.report().is_some() {
            steps.settle();
            steps.viewer.report(&mut steps.client).unwrap();
        }
        while steps.client.documents().document().unwrap().root.virtualization.unwrap().start == 0 {
            steps.settle();
        }
    }

    /// Buttons a and b, and once one is pressed, a new one before them; all keyed.
    #[derive(Default)]
    struct Grows(bool);

    impl App for Grows {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let new = self.0.then(|| view::button_at(Id::root("new"), "new", ()));
            let column = new.into_iter().fold(view::column(), |column, new| column.child(new));
            let [a, b] = ["a", "b"].map(|name| view::button_at(Id::root(name), name, ()));
            s4_rui::View::new(column.child(a).child(b))
        }

        fn update(&mut self, _press: (), _cx: &mut Cx<()>) {
            self.0 = true;
        }
    }

    /// A layout that puts another target under a gaze held still starts no
    /// dwell: the focus a key moved stays.
    #[test]
    fn a_layout_never_starts_a_dwell() {
        let mut steps = Steps::new(Grows::default());
        let ([(a, at), (b, _)], start) = ([0, 1].map(|n| steps.target(n)), Instant::now());
        steps.gaze(Some(at), start);
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(a));
        steps.keys(&[Key::Tab, Key::Enter]);
        steps.settle();
        steps.lay_out();
        assert_eq!(steps.viewer.kept.focus(), Some(b));
        assert!(steps.viewer.gazed().is_some_and(|under| under != a), "another target is under the gaze");
        steps.gaze(Some(at), start + 2 * DWELL);
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(b));
    }

    /// The first layout under a gaze held still keeps the focus where the
    /// document says.
    #[test]
    fn the_first_layout_under_the_gaze_keeps_the_document_s_focus() {
        let at = Steps::new(Hides::default()).target(1).1;
        let (mut steps, start) = (Steps::connected(Hides::default()), Instant::now());
        steps.gaze(Some(at), start);
        steps.lay_out();
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.gazed(), Some(steps.target(1).0));
        assert_eq!(steps.viewer.kept.focus(), Some(steps.target(0).0));
    }

    /// Buttons a, b and c, keyed: a focused by the app at its start, and c once
    /// one is pressed.
    struct Moves;

    impl App for Moves {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let buttons = ["a", "b", "c"].map(|name| view::button_at(Id::root(name), name, ()));
            s4_rui::View::new(buttons.into_iter().fold(view::column(), |column, button| column.child(button)))
        }

        fn update(&mut self, _press: (), cx: &mut Cx<()>) {
            cx.focus(Id::root("c"));
        }

        fn start(&mut self, cx: &mut Cx<()>) {
            cx.focus(Id::root("a"));
        }
    }

    /// A dwell under way goes on through a layout that keeps the focus and what
    /// is under the gaze, and ends at one where the document moves the focus.
    #[test]
    fn a_layout_keeps_a_dwell_unless_the_document_moves_the_focus() {
        let demo = Demo::default();
        let mut steps = Steps::new(demo.clone());
        let ((minus, at), start) = (steps.target(0), Instant::now());
        steps.keys(&[Key::Tab, Key::Tab, Key::Enter]);
        steps.gaze(Some(at), start);
        steps.settle();
        steps.lay_out();
        assert_eq!(*demo.0.lock().unwrap(), (1, 0));
        steps.dwell(start + DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(minus));
        let mut steps = Steps::new(Moves);
        let ([(a, _), (b, at), (c, _)], start) = ([0, 1, 2].map(|n| steps.target(n)), Instant::now());
        assert_eq!(steps.viewer.kept.focus(), Some(a));
        steps.keys(&[Key::Enter]);
        steps.gaze(Some(at), start);
        steps.settle();
        steps.lay_out();
        assert_eq!((steps.viewer.kept.focus(), steps.viewer.gazed()), (Some(c), Some(b)));
        steps.dwell(start + 10 * DWELL);
        assert_eq!(steps.viewer.kept.focus(), Some(c));
    }

    /// Through the view's thread: the gaze resting on + focuses it, and Enter
    /// presses it.
    #[test]
    fn the_gaze_focuses_through_the_view_s_thread() {
        let at = Steps::new(Demo::default()).target(1).1;
        let (mut views, demo) = (Views::default(), Demo::default());
        let mut server = shown(&mut views, &demo);
        let drawn = views.shown()[0].clone().unwrap();
        views.gaze(0, Some(gaze_at(at)));
        until(&views, &mut [&mut server], |shown| {
            shown[0].as_ref().is_some_and(|now| !Arc::ptr_eq(&now.levels, &drawn.levels))
        });
        keyed(&mut views, &mut server, &[Key::Enter], &demo, (1, 0));
    }

    /// The chrome is above its panel, on its plate: the app's name, then its status after it,
    /// bright. That of one at the top goes `OVER_EDGE` over its edge, and of one at the bottom under its lower one.
    #[test]
    fn the_chrome_is_above_the_panel() {
        let [name, both] = [None, Some("stopped")].map(|status| chrome(Some("demo"), status, None));
        let ((_, name), (plate, both)) = (name.split_at(6), both.split_at(6));
        assert!(!name.is_empty() && both.len() > name.len() && both[..name.len()] == *name);
        let ([[from, _], [to, _]], [[_, high], [_, low]]) = (plate[0].rect, plate[1].rect);
        assert!(low < -24.0, "clear of the panel's surface");
        for Quad { rect: [[left, top], [right, bottom]], .. } in both {
            assert!(from <= *left && *right <= to && high <= *top && *bottom <= low, "{both:?}");
        }
        let name_right = name.iter().map(|quad| quad.rect[1][0]).fold(0.0, f32::max);
        let status = &both[name.len()..];
        assert!(status.iter().all(|quad| quad.rect[0][0] > name_right && quad.color == Role::Text.color()));
        let [at_top, at_bottom] =
            [panel::Place::Top, panel::Place::Bottom].map(|place| chrome(Some("demo"), None, Some((place, ONE))));
        let high = at_top.iter().map(|quad| quad.rect[0][1]).fold(0.0, f32::min);
        let low = at_bottom.iter().map(|quad| quad.rect[1][1]).fold(0.0, f32::max) - pixels(ONE)[1];
        assert!((high + OVER_EDGE).abs() < 0.01 && (low - OVER_EDGE).abs() < 0.01, "{high} {low}");
    }

    /// A demo-like view: a volume of one box, which its pose flow turns a step at
    /// each tick, every 4 ms while it spins, as far along x as ‹ and › moved it;
    /// under it those buttons, one that starts or stops the spin, and one that
    /// grows the volume. What it did, as the tests see it too. A turn of its server
    /// runs a timer due before it reads, so the tick is a few of `until`'s turns
    /// apart, for the others to read what the view sent.
    #[derive(Clone, Default)]
    struct Spinner(Arc<Mutex<Spin>>);

    #[derive(Default)]
    struct Spin {
        spinning: bool,
        steps: u32,
        at: i32,
        grown: bool,
        place: Option<panel::Place>,
    }

    #[derive(Clone)]
    enum Turn {
        Tick,
        Move(i32),
        Spin,
        Grow,
        Answered,
    }

    impl Spinner {
        fn spinning() -> Spinner {
            Spinner(Arc::new(Mutex::new(Spin { spinning: true, ..Spin::default() })))
        }

        fn spin(&self) -> std::sync::MutexGuard<'_, Spin> {
            self.0.lock().unwrap()
        }
    }

    fn volume_id() -> Id {
        Id::root("spinner").child("volume")
    }

    fn cube_id() -> Id {
        volume_id().child("cube")
    }

    /// The box's colour, and its volume's extent, before it grows.
    const BLUE: u32 = 0x4a_90e2;
    const EXTENT: [f32; 3] = [6.0, 4.0, 2.0];

    /// The box after `steps` steps, `at` steps along x: turned 0.6 radians, and a
    /// tenth more each step, about an axis that shows the eye three of its faces.
    /// At rest, it is the box after none, in the middle.
    fn pose(steps: u32, at: i32) -> Transform {
        let (sin, cos) = ((0.6 + 0.1 * steps as f32) / 2.0).sin_cos();
        let rotation = [0.6 * sin, 0.8 * sin, 0.0, cos];
        Transform { translation: [0.5 * at as f32, 0.0, 0.0], rotation, ..Transform::IDENTITY }
    }

    impl App for Spinner {
        type Message = Turn;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<Turn> {
            let extent = if self.spin().grown { [8.0, 4.0, 2.0] } else { EXTENT };
            let cube = s4_rui::spatial::cuboid_at(cube_id(), [1.0; 3], BLUE).transform(pose(0, 0));
            let volume = s4_rui::spatial::volume_at(volume_id(), extent).cuboid(cube).fallback(view::text("a box"));
            let buttons = view::row().button("‹", Turn::Move(-1)).button("›", Turn::Move(1));
            let buttons = buttons.button("spin", Turn::Spin).button("grow", Turn::Grow);
            s4_rui::View::new(standing(view::column(), self.spin().place).child(volume).child(buttons))
        }

        fn start(&mut self, cx: &mut Cx<Turn>) {
            cx.effect(Effect::pose_flow("spin", volume_id(), |_| Turn::Answered));
        }

        fn update(&mut self, turn: Turn, cx: &mut Cx<Turn>) {
            let mut spin = self.spin();
            match turn {
                Turn::Tick => {
                    spin.steps += 1;
                    // 10 ms of the app's time a step, slower than S4's pacing.
                    let time = Duration::from_millis(10 * u64::from(spin.steps));
                    cx.send_poses(volume_id(), time, [(cube_id(), pose(spin.steps, spin.at))]);
                    cx.skip_redraw();
                }
                Turn::Move(by) => {
                    spin.at += by;
                    cx.skip_redraw();
                }
                Turn::Spin => spin.spinning = !spin.spinning,
                Turn::Grow => spin.grown = true,
                Turn::Answered => cx.skip_redraw(),
            }
        }

        fn subscriptions(&self) -> Subscriptions<Turn> {
            match self.spin().spinning {
                true => Subscriptions::new().timer("tick", 4, |_| Turn::Tick),
                false => Subscriptions::new(),
            }
        }
    }

    /// The boxes panel `panel` shows of its view.
    fn boxes_on(shown: &Frame, panel: usize) -> &[Cuboid] {
        shown[panel].as_ref().map_or(&[], |shown| &shown.boxes[..])
    }

    /// Whether `cuboid` is turned as `rotation` turns: on the first panel, whose
    /// axes are the world's, each of its edges along the rotation's axes.
    fn turned_as(cuboid: &Cuboid, [x, y, z, w]: [f32; 4]) -> bool {
        let axes = glasses::Quat { w, x, y, z }.columns();
        cuboid.model[..3].iter().zip(axes).all(|(edge, axis)| {
            let length = edge[..3].iter().map(|t| t * t).sum::<f32>().sqrt();
            edge[..3].iter().zip(axis).all(|(t, a)| (t / length - a).abs() < 1e-3)
        })
    }

    /// Gives the view on the first panel `keys`, then turns `server` until its
    /// app's state is `done`.
    fn pressed(views: &mut Views, server: &mut Server, keys: &[Key], spinner: &Spinner, done: impl Fn(&Spin) -> bool) {
        for &key in keys {
            views.key(0, key, false);
        }
        until(views, &mut [server], |_| done(&spinner.spin()));
    }

    /// Turns `server` until the box on the first panel moved `moves` times; what
    /// shows then.
    fn spun(views: &Views, server: &mut Server, moves: usize) -> Frame {
        let mut seen = Vec::new();
        until(views, &mut [server], |shown| {
            if let [cuboid] = boxes_on(shown, 0)
                && !seen.contains(&cuboid.model)
            {
                seen.push(cuboid.model);
            }
            seen.len() > moves
        })
    }

    /// Through the view's thread: as poses come, the box moves on its panel, while
    /// the view is neither laid out nor drawn again, its levels as they were.
    #[test]
    fn a_pose_moves_the_box_and_lays_nothing_out() {
        let mut views = Views::default();
        let mut server = connect(&mut views, "spinner", Spinner::spinning());
        let first = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
        let moved = spun(&views, &mut server, 5);
        assert!(Arc::ptr_eq(&first[0].as_ref().unwrap().levels, &moved[0].as_ref().unwrap().levels));
    }

    /// A view replaced by a new conduit from its app starts with no boxes; one that
    /// ended keeps those it showed.
    #[test]
    fn a_new_view_has_no_boxes_and_an_ended_one_keeps_its_own() {
        let mut views = Views::default();
        let mut server = connect(&mut views, "spinner", Spinner::default());
        until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
        let mut server = connect(&mut views, "spinner", Spinner::default());
        assert!(boxes_on(&views.shown(), 0).is_empty());
        let shown = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).len() == 1);
        drop(server);
        let ended = until(&views, &mut [], |shown| says(shown, 0, "spinner", Some("stopped")));
        assert_eq!(boxes_on(&ended, 0), boxes_on(&shown, 0));
    }

    /// Through the view's thread, while poses flow: Tab focuses ‹ and Enter
    /// presses it, and the box moves left.
    #[test]
    fn a_press_lands_while_poses_flow() {
        let (mut views, spinner) = (Views::default(), Spinner::spinning());
        let mut server = connect(&mut views, "spinner", spinner.clone());
        let middle = boxes_on(&spun(&views, &mut server, 3), 0)[0].model[3];
        pressed(&mut views, &mut server, &[Key::Tab, Key::Enter], &spinner, |spin| spin.at == -1);
        let moved = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0)[0].model[3][0] < middle[0] - 0.01);
        assert!(spinner.spin().spinning && (boxes_on(&moved, 0)[0].model[3][1] - middle[1]).abs() < 1e-4);
    }

    /// A volume that changes has its flow closed, and its box rests, in the
    /// volume as it is now; its flow, offered again, moves the box again.
    #[test]
    fn a_volume_changed_rests_its_box_until_its_flow_moves_it_again() {
        let (mut views, spinner) = (Views::default(), Spinner::spinning());
        let mut server = connect(&mut views, "spinner", spinner.clone());
        let posed = boxes_on(&spun(&views, &mut server, 3), 0)[0].model;
        let rest = pose(0, 0).rotation;
        let keys = [Key::Tab, Key::Tab, Key::Tab, Key::Enter];
        pressed(&mut views, &mut server, &keys, &spinner, |spin| !spin.spinning);
        pressed(&mut views, &mut server, &[Key::Tab, Key::Enter], &spinner, |spin| spin.grown);
        let at_rest = until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).iter().all(|c| turned_as(c, rest)));
        // Smaller, as the volume grew across.
        let [edge, ..] = boxes_on(&at_rest, 0)[0].model;
        assert!(edge[..3].iter().map(|t| t * t).sum::<f32>() < posed[0][..3].iter().map(|t| t * t).sum::<f32>());
        pressed(&mut views, &mut server, &[Key::BackTab, Key::Enter], &spinner, |spin| spin.spinning);
        until(&views, &mut [&mut server], |shown| boxes_on(shown, 0).iter().all(|c| !turned_as(c, rest)));
    }

    /// The volumes of a view on any panel of the ring are drawn: there, its box
    /// on its rect.
    #[test]
    fn a_view_s_volumes_are_drawn_on_any_panel() {
        for panel in 0..PANELS {
            let mut steps = Steps::connected_on(panel, Spinner::default());
            steps.lay_out();
            let drawn = steps.viewer.volumes_drawn();
            assert!(drawn.boxes.len() == 1 && !drawn.cut, "{panel}: {drawn:?}");
            assert_eq!(lock(&steps.viewer.shared).shown.boxes[..], drawn.boxes[..]);
        }
    }

    /// A pose that takes the box out of its volume leaves it out, and the chrome
    /// says so, drawn again; one that brings it back draws it, and the chrome as it
    /// was.
    #[test]
    fn a_box_posed_out_of_its_volume_is_left_out_and_the_chrome_says_so() {
        let Steps { viewer, .. } = &mut Steps::new(Spinner::default());
        let handed = |viewer: &Viewer| lock(&viewer.shared).shown.clone();
        let (volume, node) = (volume_id().as_raw(), cube_id().as_raw());
        let at = |at| [Pose { node, transform: pose(1, at) }];
        let before = handed(viewer);
        viewer.volumes.pose(volume, &at(9));
        viewer.draw_volumes();
        let out = handed(viewer);
        assert!(out.boxes.is_empty() && chrome_is(&out, 0, "app", Some("content left out")));
        viewer.volumes.pose(volume, &at(1));
        viewer.draw_volumes();
        let back = handed(viewer);
        assert!(back.boxes.len() == 1 && back.levels == before.levels);
        // Drawn again only as the cut flips.
        viewer.volumes.pose(volume, &at(2));
        viewer.draw_volumes();
        let again = handed(viewer);
        assert!(Arc::ptr_eq(&again.levels, &back.levels) && again.boxes[..] != back.boxes[..]);
    }

    /// What `root` is laid out as, and as it is drawn at first.
    fn laid_out(root: WidgetInstance) -> Layout {
        let (route, root) = (Route::root(), Box::new(root));
        Layout::new(&Document { document: 1, route, revision: 1, input_ack: 0, root, focus: None }, VIEWPORT)
    }
    fn drawn(root: WidgetInstance) -> View {
        laid_out(root).draw(&mut Kept::default())
    }

    /// The view `root` on the first panel, as a frame shows it, with the focus on the
    /// target `focus`, in their order, if any.
    pub(crate) fn drawn_as(root: impl Into<s4_rui::Node<()>>, focus: Option<usize>) -> Shown {
        typed(root, focus, &[])
    }

    /// The same, once `keys` were typed, all at once as the monotonic clock began.
    pub(crate) fn typed(root: impl Into<s4_rui::Node<()>>, focus: Option<usize>, keys: &[Key]) -> Shown {
        used(root, focus, |layout, view, kept| {
            for &key in keys {
                layout.key(view, kept, key);
                *view = layout.draw(kept);
            }
        })
    }

    /// The same, as the user speaks in that target, a field, once `words` were heard.
    pub(crate) fn heard(root: impl Into<s4_rui::Node<()>>, focus: usize, words: &str) -> Shown {
        used(root, Some(focus), |layout, view, kept| {
            layout.listen(view, kept);
            kept.hears(words);
        })
    }

    /// The same, once the user `does` something.
    fn used(
        root: impl Into<s4_rui::Node<()>>,
        focus: Option<usize>,
        does: impl FnOnce(&Layout, &mut View, &mut Kept),
    ) -> Shown {
        let (layout, mut kept) = (laid_out(s4_rui::View::new(root).into_protocol()), Kept::default());
        let mut view = layout.draw(&mut kept);
        if let Some(focus) = focus {
            kept.focus_on(Some(view.targets()[focus].0));
            view = layout.draw(&mut kept);
        }
        let places = go(&mut levels(0, "app", &view, None), view.levels(), &[], Duration::ZERO);
        does(&layout, &mut view, &mut kept);
        view = layout.draw(&mut kept);
        let mut levels = levels(0, "app", &view, view.cut().then_some("content left out"));
        go(&mut levels, view.levels(), &places, Duration::ZERO);
        Shown { levels: levels.into(), ..Shown::default() }
    }

    /// The keys on the screen over `Joins`: by its name or its password, once `labels` were
    /// pressed, the last still `down` or not, and the user was as loud as these `levels`, or muted it if
    /// there are none, as `orientation` turns the head, all risen to where it rests.
    pub(crate) fn tapped(
        field: usize,
        labels: &[&str],
        levels: &[u8],
        down: bool,
        orientation: glasses::Quat,
    ) -> Shown {
        let mut steps = Steps::new(Joins::default());
        let mut ear = Ear::new(&steps.viewer.voice, || ());
        steps.viewer.voice.mute(levels.is_empty());
        steps.press(field);
        for &label in labels {
            steps.tap(&[label]);
            if label == "Speak" && steps.viewer.voice.is_muted() {
                while !matches!(ear.asked(), Ok(ToVoice::Finish { .. })) {}
                ear.hears(Heard::Closed);
                while steps.viewer.voice.marker(Instant::now()) != Some(Marker::Writes { then: false }) {
                    thread::yield_now();
                }
            }
        }
        if !levels.is_empty() {
            assert!(matches!(ear.asked(), Ok(ToVoice::Listen { .. })));
            levels.iter().for_each(|&level| ear.hears_level(&steps.viewer.voice, level));
            steps.viewer.heard(Instant::now());
        }
        if !down {
            steps.viewer.come_up(Instant::now() + HELD);
        }
        let gaze = Input::Gaze(scene::gaze(orientation, orientation, 0.into(), VIEWPORT));
        steps.viewer.input(&mut steps.client, [gaze], Instant::now()).unwrap();
        rested(&steps)
    }

    /// What the view shows, all risen to where it rests.
    fn rested(steps: &Steps) -> Shown {
        risen(lock(&steps.viewer.shared).shown.clone())
    }

    /// What is `shown`, all risen so.
    fn risen(mut shown: Shown) -> Shown {
        let at_rest = |level: &Level| {
            let rising = level.rising.iter().map(|(raised, _)| (raised.clone(), Went::default())).collect();
            Level { rose: Went::default(), rising, ..level.clone() }
        };
        shown.levels = shown.levels.iter().map(at_rest).collect();
        shown
    }

    /// What the focus leaves goes back as what it comes to rises, and no more is on its way.
    #[test]
    fn the_focus_and_a_press_have_things_rise() {
        let root = view::column::<()>().button("Sow", ()).button("Find", ()).button("Lend", ());
        let (layout, mut kept) = (laid_out(s4_rui::View::new(root).into_protocol()), Kept::default());
        let (mut places, mut view) = (Vec::new(), layout.draw(&mut kept));
        // After a key, or once what one pressed is let go.
        let mut after = |key: Option<Key>, now| {
            match key {
                Some(key) => drop(layout.key(&view, &mut kept, key)),
                None => kept.release(),
            }
            view = layout.draw(&mut kept);
            let (mut levels, now) = (levels(0, "app", &view, None), Duration::from_millis(now));
            places = go(&mut levels, view.levels(), &places, now);
            levels[0].rising.iter().map(|(raised, went)| (raised.out, went.away(now))).collect::<Vec<_>>()
        };
        let [(high, lift)] = after(Some(Key::Tab), 1000)[..] else { panic!() };
        assert!(high > -lift && lift < 0.0, "{high} {lift}");
        assert_eq!(after(Some(Key::Tab), 2000), [(high + lift, -lift), (high, lift)]);
        assert_eq!(after(Some(Key::Enter), 3000), [(-DIP, high + DIP)]);
        assert_eq!(after(Some(Key::Char('x')), 4000), [(-DIP, 0.0)]);
        assert_eq!(after(None, 5000), [(high, -DIP - high)]);
        assert_eq!(after(Some(Key::Char('x')), 6000), []);
    }

    /// What a key or the glasses press is down for `HELD`, and then comes up, or as soon as
    /// something else is asked. The next page waits for that, but no longer for those pressed
    /// meanwhile.
    #[test]
    fn what_is_pressed_comes_up() {
        let mut steps = Steps::new(Counter::default());
        let down = |steps: &Steps| {
            let shown = &lock(&steps.viewer.shared).shown;
            shown.levels[0].rising.iter().any(|(raised, _)| raised.is_down())
        };
        let (start, (_, at)) = (Instant::now(), steps.target(0));
        for (n, inputs) in
            [&[Key::Tab, Key::Enter].map(faced)[..], &[Input::Select { aim: gaze_at(at), keymap: None, at: start }]]
                .iter()
                .enumerate()
        {
            let pressed = start + 10 * HELD * n as u32;
            steps.viewer.input(&mut steps.client, inputs.iter().copied(), pressed).unwrap();
            steps.viewer.come_up(pressed + HELD / 2);
            assert!(down(&steps), "{n}");
            steps.viewer.come_up(pressed + HELD);
            assert!(!down(&steps), "{n}");
        }
        let first = start + 20 * HELD;
        for quick in [first, first + HELD / 3, first + HELD / 2] {
            steps.viewer.input(&mut steps.client, [faced(Key::Enter)], quick).unwrap();
            assert!(down(&steps) && steps.viewer.lays_out_from == first + HELD);
        }
        steps.keys(&[Key::Tab]);
        assert!(!down(&steps));
    }

    /// The page that a press brings comes once that was down, and what is pressed springs up in it.
    #[test]
    fn the_page_a_press_brings_comes_as_it_springs_up() {
        let mut steps = Steps::new(Presses::default());
        let (start, (target, _)) = (Instant::now(), steps.target(0));
        steps.viewer.input(&mut steps.client, [Key::Tab, Key::Enter].map(faced), start).unwrap();
        steps.settle();
        assert_eq!(steps.viewer.lays_out_at(), Some(start + HELD));
        steps.viewer.come_up(start + HELD);
        let springs = |steps: &Steps| {
            let place = steps.viewer.places.iter().find(|place| place.of == Of::Press(target)).unwrap();
            (place.at, place.went)
        };
        let up = springs(&steps);
        assert!(up.0 > 0.0 && up.1.from < 0.0);
        steps.lay_out();
        assert!(shows(&steps, "pressed 1") && springs(&steps) == up);

        let (mut views, presses) = (Views::default(), Presses::default());
        let mut server = connect(&mut views, "app", presses.clone());
        let mut page = until(&views, &mut [&mut server], |shown| says(shown, 0, "app", None));
        // The focus, and then what the press brings: other quads, wherever they are.
        for (key, waits) in [(Key::Tab, Duration::ZERO), (Key::Enter, HELD)] {
            let ink = |shown: &Frame| {
                shown[0].as_ref().unwrap().levels[0].ink.iter().map(|vertex| vertex.uv).collect::<Vec<_>>()
            };
            let (was, given) = (ink(&page), Instant::now());
            views.key(0, key, false);
            page = until(&views, &mut [&mut server], |shown| ink(shown) != was);
            assert!(given.elapsed() >= waits, "{key:?}");
        }
        assert_eq!(*presses.0.lock().unwrap(), 1);
    }

    /// A view on the first panel whose app stopped, as a frame shows it.
    pub(crate) fn stopped() -> Shown {
        let mut steps = Steps::new(Demo::default());
        steps.viewer.hand_over(true);
        lock(&steps.viewer.shared).shown.clone()
    }

    /// A view on the first panel that says that the keys are for none, as a frame shows it.
    pub(crate) fn keys_lost() -> Shown {
        let mut steps = Steps::new(Demo::default());
        steps.viewer.input(&mut steps.client, [Input::SayLost(true)], Instant::now()).unwrap();
        lock(&steps.viewer.shared).shown.clone()
    }

    /// The demo-like view on the first panel, laid out, its box at rest, and the
    /// rect of its volume there.
    pub(crate) fn at_rest() -> (Shown, panels::Rect) {
        let steps = Steps::new(Spinner::default());
        let [(_, rect)] = steps.viewer.shown.as_ref().unwrap().view.volumes()[..] else { panic!("no volume") };
        (lock(&steps.viewer.shared).shown.clone(), rect)
    }
}
