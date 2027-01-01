//! The shell as a window has it: apps' views, seen by the pointer in place of a gaze, whose
//! button is the glasses' select. The pointer beside the panels, or its other button anywhere,
//! pulls the ring of them round, as a swipe sideways does; it comes to rest at the nearest
//! that shows anything, where the keys go. Over what goes across in a view, a swipe sideways, or a pull
//! from where nothing is to press, has that go on by a page instead, once.
//!
//! A finger presses as it is lifted, unless it went on from where it was put down: then what is under it goes
//! along, as by a swipe. A field that it presses has keys on the screen, but on a phone, which has its own. Held still
//! on a word there, it selects that at once, and then does nothing more. While it stays another may press too, each in
//! its turn, as two thumbs type. If the app is told of swipes there, one that goes that way moves nothing: the app hears
//! of it, once it is far enough.
//!
//! If its app is told of that, the world is pulled instead: along by a finger or the button from where no panel is; and
//! nearer by two fingers that go apart, or the wheel where no panel is, or farther off the other way. The app hears of
//! a finger or the button there as it is put down, so that nothing else moves the world under it. But the first finger
//! waits at a side of a phone from where a swipe aside is the phone's: it pulls once it goes up or down, never aside.
//!
//! While nothing changes, only the world behind the panels, if there is one, goes on, a few
//! pictures a second, and none while the window is hidden. The views wake the window as they
//! change, and [`Front::due`] says whether what is seen of them did.

use std::{
    array, mem,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use models::Pose;
use panels::{Key, Swipe, Way};
use qdos_shell::{
    Result, clock,
    gpu::{Looked, Things},
    keymap::Keymap,
    scene::{Aim, Leans, Marked, PANELS, Scene, Shown, Stand, VIEWPORT},
    views::{Clipboard, May, Typed, Views, notice},
    voice::Marker,
};
use rustix::time::ClockId;
use winit::event::TouchPhase;
#[cfg(any(target_os = "android", test))]
use {
    panels::{Target, Written},
    qdos_shell::views::{Clip, Field},
    std::task::Poll,
};

use crate::{look::Look, pull::Pulling};

/// The colour behind the panels without a world, or until it is made: about its sky's.
const SKY: [f32; 4] = [0.80, 0.90, 0.89, 1.0];
/// How long after a swipe's last step the ring is still held where it is, or the world after the wheel's.
const HELD: Duration = Duration::from_millis(150);
/// How far a swipe goes, or what is pressed is pulled, for what goes across there to go on, in the window's
/// pixels; and for the app to be told of it, where one of them is one on the screen.
const SWIPED: f32 = 40.0;
/// How far sideways a swipe goes over what goes across until it is told which way that is: a finger's first pixels may
/// go the other.
const SETS_OUT: f32 = 8.0;
/// How far a finger goes until it is not to press what it was put on, but to move it, in the window's pixels where one
/// of them is one on the screen; and the button in any, as a mouse doesn't tremble.
const STAYS: f32 = 8.0;
/// How far a panel's text scrolls by as much of the wheel as has the world twice as near, in lines: two notches.
const NEARER: f32 = 6.0;
/// How high a line of a panel's text is, in its pixels.
const LINE: f32 = VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32;
/// The pointer's button as a finger: what pulls the world is one.
const BUTTON: u64 = u64::MAX;
/// How long a finger is held until it selects a word, where the system doesn't say.
const HOLDS: Duration = Duration::from_millis(500);
/// How long until a view that could not be told where the pointer is, is told again.
const AGAIN: Duration = Duration::from_millis(50);

pub struct Front {
    views: Views,
    /// What shows in place of the views, and on which panel.
    said: Option<(usize, Shown)>,
    /// What stands in the world behind the panels while no app has one: nothing, if there is one then.
    world: Option<Things>,
    look: Look,
    /// What the panels show, seen or not.
    open: [Option<Shown>; PANELS],
    /// Where the pointer is in the window, from its top left, if it is; whether it pulls the
    /// ring; and until when a swipe holds it.
    pointer: Option<[f32; 2]>,
    /// Where the mouse is, if it is in the window: the pointer, unless there are fingers.
    mouse: Option<[f32; 2]>,
    pulls: bool,
    held: Instant,
    /// Where it is on what a screen in the world shows, if it is on that.
    behind: Option<Looked>,
    /// The panel that the button went down on, until it is let go or pulled `SWIPED`, where on that, and where
    /// the pointer was.
    pressed: Option<(usize, [f32; 2], f32)>,
    /// The last swipe sideways.
    swiped: Option<Swiped>,
    /// The fingers on the window, in the order that they were put down in, and the `BUTTON` as one of them, if it may
    /// pull the world; and the first two fingers together, if they may.
    fingers: Vec<Finger>,
    pinch: Option<Pinch>,
    /// How long one is held until it selects a word.
    pub holds_after: Duration,
    /// How the world is pulled, if it is.
    pull: Option<Pulling>,
    /// How far the wheel turned since the views were told, in a panel's pixels.
    turned: f64,
    /// When the last frame was that turned the ring, unless it rests.
    turning: Option<Instant>,
    drawn: Option<Drawn>,
    /// Whether the window is out of sight, and whether it is in front of the desktop's others.
    hidden: bool,
    focused: bool,
    /// Whether a world may sway, as far as the user wants motion.
    pub sways: bool,
    /// How far they lean as they tilt a phone, right and up, of 1.
    pub tilted: [f32; 2],
    /// How wide the window's sides are, the left and the right one, from which a swipe aside is the phone's.
    pub sides: [f32; 2],
}

/// What the window shows: since when, from where, what is seen on each panel, whether that
/// moves by the time, the microphone's marker, if any, and whether a world is behind it all.
struct Drawn {
    at: Instant,
    look: Look,
    seen: [Option<Shown>; PANELS],
    moves: bool,
    marker: Option<Marker>,
    leans: Option<Leans>,
    world: bool,
}

impl Front {
    /// A window of `size`, with no views yet, and with a `world` always, or only while an app has one.
    /// Each view calls `wake`, from a thread of its own, once a frame may be due for it. They copy to
    /// the `clipboard` and paste from it.
    pub fn new(
        size: [u32; 2],
        world: bool,
        wake: impl Fn() + Send + Sync + 'static,
        clipboard: impl Clipboard + 'static,
    ) -> Front {
        let (mut views, look) = (Views::for_window(wake, clipboard), Look::new(size));
        views.have_sizes(look.sizes());
        // Until the desktop says that it is in front.
        views.marker_seen(false);
        Front {
            views,
            said: None,
            world: world.then(Things::default),
            look,
            open: [const { None }; PANELS],
            pointer: None,
            mouse: None,
            pulls: false,
            held: Instant::now(),
            behind: None,
            pressed: None,
            swiped: None,
            fingers: Vec::new(),
            holds_after: HOLDS,
            pinch: None,
            pull: None,
            turned: 0.0,
            turning: None,
            drawn: None,
            hidden: false,
            focused: false,
            sways: true,
            tilted: [0.0; 2],
            sides: [0.0; 2],
        }
    }

    /// Shows the view of the app `name`, over its conduit `view`. It `may` do so much beside.
    pub fn connect(&mut self, name: &str, view: OwnedFd, may: May) {
        self.views.connect(name, view, may);
    }

    /// What stands in the world behind the panels, if there is one: an app's, or always the shell's own.
    fn world(&self) -> Option<Things> {
        self.views.world().or_else(|| self.world.clone())
    }

    /// How the user leans, for this `world` to sway: to where the mouse is, if something in it is to be looked into and
    /// they want motion. While a finger or the mouse has hold of anything all stays as it is, whatever comes or goes.
    fn leans(&self, world: Option<&Things>) -> Option<Leans> {
        let world = world?;
        if self.pulls || self.pull.is_some() || !self.fingers.is_empty() {
            return Some(Leans::Holds);
        }
        (self.sways && world.may_sway()).then(|| self.lean())
    }

    /// Whether the window is in front.
    #[cfg(target_os = "android")]
    pub fn is_used(&self) -> bool {
        self.focused && !self.hidden
    }

    /// To where the mouse is, or as they tilt the phone.
    fn lean(&self) -> Leans {
        Leans::To(self.mouse.map_or(self.tilted, |at| self.look.leans(at)))
    }

    /// Says where the world that shows rests by now, if it does.
    pub fn rests(&self, at: Option<Pose>) {
        self.views.rests(at);
    }

    /// Whether the user faces the app `name`: its view has the keys, and is not only passed by as
    /// they pull the ring.
    pub fn faces(&self, name: &str, now: Instant) -> bool {
        let comes_to_rest = !self.pulls && now >= self.held;
        self.focused && comes_to_rest && self.views.panel(name) == Some(self.look.panel)
    }

    /// Shows a line of `text` ahead, in place of the views, which are let go.
    pub fn say(&mut self, text: &str) {
        self.views = Views::default();
        self.said = Some((self.look.panel, notice(Stand::new(self.look.panel, None), VIEWPORT, text)));
    }

    /// The user closes the window: whether it may, as no app that `runs`, by its name, has something
    /// to settle with them. Else it turns to one to wait for (`Views::close`).
    pub fn close(&mut self, now: Instant, runs: impl Fn(&str) -> bool) -> bool {
        let waits = self.views.close(self.look.panel, now, runs);
        self.turns_to(&waits);
        waits.is_empty()
    }

    /// Whether the window closes by itself, as the apps it waited for have ended. If others are to
    /// be waited for now, it turns to one.
    pub fn settled(&mut self, now: Instant, runs: impl Fn(&str) -> bool) -> bool {
        let Some(waits) = self.views.settled(now, runs) else { return false };
        self.turns_to(&waits);
        waits.is_empty()
    }

    /// Turns to the first of these `panels`, if there are any, unless one of them is ahead.
    fn turns_to(&mut self, panels: &[usize]) {
        if let Some(&first) = panels.first()
            && !panels.contains(&self.look.panel)
        {
            self.look.panel = first;
        }
    }

    /// The window is of this `size` now, with so much of it covered from its left, top, right and lower edge.
    pub fn resize(&mut self, size: [u32; 2], edges: [f32; 4]) {
        self.look.resize(size, edges);
        self.views.have_sizes(self.look.sizes());
    }

    /// Whether something hears the user, and the shell has not let go of it.
    pub fn can_hear(&self) -> bool {
        self.views.can_hear()
    }

    /// The window went out of sight, or came back.
    pub fn hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        // Not every system still has it as the window comes back.
        self.drawn.take_if(|_| hidden);
        if hidden {
            self.let_go(false);
        }
        self.views.marker_seen(self.focused && !hidden);
    }

    /// The window came in front of the desktop's others, or another did.
    pub fn focused(&mut self, focused: bool) {
        self.focused = focused;
        self.views.marker_seen(focused && !self.hidden);
        // Of a button let go of elsewhere nothing is told.
        if !focused {
            if !mem::take(&mut self.fingers).is_empty() {
                self.points(self.mouse);
            }
            self.pinch = None;
            self.let_go(false);
            self.release();
        }
    }

    /// The mouse moved to `at`, or left the window.
    pub fn point(&mut self, at: Option<[f32; 2]>) {
        self.mouse = at;
        match at {
            Some(at) if self.button().is_some() => self.touch(BUTTON, TouchPhase::Moved, at, 1.0),
            _ if self.fingers.is_empty() => self.points(at),
            _ => {}
        }
    }

    /// The button, if it is one of the fingers.
    fn button(&self) -> Option<&Finger> {
        self.fingers.iter().find(|finger| finger.id == BUTTON)
    }

    fn points(&mut self, at: Option<[f32; 2]>) {
        if let (true, Some([was, _]), Some([is, _])) = (self.pulls, self.pointer, at) {
            self.pull(is - was);
        }
        self.pointer = at;
        let pulled = |&mut (.., from): &mut (usize, [f32; 2], f32)| at.is_some_and(|at| (at[0] - from).abs() >= SWIPED);
        if let (Some((panel, gaze, from)), Some([is, _])) = (self.pressed.take_if(pulled), at) {
            self.views.swipe(panel, gaze, way(is - from), true);
        }
    }

    /// From where and which way it is into the world `at` there in the window, unless a panel is there or something is
    /// open on one, or the pointer pulls the ring.
    fn looks_past(&self, at: [f32; 2]) -> Option<[[f32; 3]; 2]> {
        (!self.pulls && !self.is_open() && self.panel_at(at).is_none()).then(|| self.look.past(at))
    }

    /// Asks where on what a screen in the world `shows` the pointer is, and where each finger was put down, if on that.
    pub fn looks_behind(&mut self, shows: impl Fn([[f32; 3]; 2]) -> Option<Looked>) {
        for nth in 0..self.fingers.len() {
            self.fingers[nth].behind = self.looks_past(self.fingers[nth].from).and_then(&shows);
        }
        self.is_behind(self.pointer.and_then(|at| self.looks_past(at)).and_then(shows));
    }

    /// The pointer is there on it.
    fn is_behind(&mut self, at: Option<Looked>) {
        self.behind = at;
        self.views.looks_behind(at);
    }

    /// Pulls the ring round by so many of the window's pixels, right or left.
    fn pull(&mut self, right: f32) {
        self.look.pull(right * self.look.grain(), self.open.each_ref().map(Option::is_some));
    }

    /// The pointer's button went down.
    pub fn press(&mut self) {
        match self.pointer.filter(|&at| self.may_pull(at)) {
            Some(at) => self.touch(BUTTON, TouchPhase::Started, at, 1.0),
            None => self.select(None, false),
        }
    }

    /// And up again.
    pub fn release(&mut self) {
        if let Some(&Finger { at, .. }) = self.button() {
            self.touch(BUTTON, TouchPhase::Ended, at, 1.0);
        }
        (self.pulls, self.pressed) = (false, None);
    }

    /// Whether what is put down there can pull the world.
    fn may_pull(&self, at: [f32; 2]) -> bool {
        self.panel_at(at).is_none() && !self.is_open() && self.views.is_pulled()
    }

    /// Whether a swipe aside from there is the phone's: it takes the finger, and may do so once that went far.
    fn is_at_side(&self, [x, _]: [f32; 2]) -> bool {
        let [left, right] = self.sides;
        x < left || x >= self.look.size[0] - right
    }

    /// Whether something is open on the panel before the user, which a press anywhere beside it only closes.
    fn is_open(&self) -> bool {
        self.open[self.look.panel].as_ref().is_some_and(Shown::is_open)
    }

    /// The finger `id` was put `at` there on the window, moved, or was lifted. The first that has something to press or
    /// to move is the pointer. `scale` of its pixels are as large as one is on a common screen.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, at: [f32; 2], scale: f32) {
        // X11 says of the first finger that the mouse is there.
        self.mouse.take_if(|mouse| id != BUTTON && *mouse == at);
        match phase {
            TouchPhase::Started => {
                // One that was lifted elsewhere may be told of by nothing but the next.
                self.lifted(id, false);
                self.put_down(id, at);
            }
            TouchPhase::Moved => self.moved(id, at, scale),
            TouchPhase::Ended => {
                self.moved(id, at, scale);
                self.lifted(id, true);
            }
            // The phone took it, and its last step with it.
            TouchPhase::Cancelled => self.lifted(id, false),
        }
        self.points(if self.fingers.is_empty() { self.mouse } else { self.fingers.iter().find_map(Finger::points) });
    }

    fn put_down(&mut self, id: u64, at: [f32; 2]) {
        let pulls = self.pinch.as_ref().is_some_and(|pinch| pinch.pulls);
        let is_alone = !pulls && self.fingers.iter().all(|finger| matches!(finger.does, Does::Presses | Does::Nothing));
        let does = if is_alone { Does::Presses } else { Does::Nothing };
        let holds = is_alone && self.may_pull(at);
        // The phone takes no other than the first.
        let waits = self.fingers.is_empty() && self.is_at_side(at);
        if self.fingers.is_empty() {
            // It is over, and so is a pull of the wheel.
            self.swiped = None;
            self.let_go(false);
        }
        self.fingers.push(Finger { id, since: Instant::now(), from: at, at, behind: None, does, holds });
        if let [one, other] = &self.fingers[..]
            && self.button().is_none()
            && self.views.is_pulled()
        {
            self.pinch = Some(Pinch::new([one.at, other.at]));
        }
        if holds && !waits {
            self.pull_world([0.0; 3], None);
        }
    }

    /// It moved, and if that is as far as `STAYS`, it doesn't press any more.
    fn moved(&mut self, id: u64, at: [f32; 2], scale: f32) {
        let Some(nth) = self.fingers.iter().position(|finger| finger.id == id) else { return };
        let Finger { from, at: last, does, holds, .. } = self.fingers[nth];
        self.fingers[nth].at = at;
        let stays = STAYS * scale;
        if self.pinches(stays) {
            return;
        }
        let (swipe, [far, aside]) = swipe([from, at]);
        if let Does::Swipes(begun) = does {
            if swipe == begun && far >= (SWIPED * scale).max(2.0 * aside) {
                self.fingers[nth].does = Does::Nothing;
                if let Some((panel, gaze)) = self.panel_at(from) {
                    self.views.swiped(panel, gaze, swipe);
                }
            }
            return;
        }
        let last = match does {
            Does::Presses if apart([from, at]) >= stays => from,
            Does::Moves | Does::Pulls => last,
            _ => return,
        };
        // One alone moves anything.
        if self.fingers[..nth].iter().any(|finger| finger.does != Does::Nothing) {
            self.fingers[nth].does = Does::Nothing;
            return;
        }
        self.fingers.iter_mut().for_each(|finger| finger.does = Does::Nothing);
        // It waited at the phone's side, and is the phone's.
        if holds && self.pull.is_none() && matches!(swipe, Swipe::Left | Swipe::Right) {
            self.fingers[nth].holds = false;
            return;
        }
        let is_swiped = |(panel, gaze): (usize, _)| {
            self.views.is_there(panel) && self.open[panel].as_ref().is_some_and(|shown| shown.is_swiped(gaze, swipe))
        };
        if does == Does::Presses && !holds && self.panel_at(from).is_some_and(is_swiped) {
            self.fingers[nth].does = Does::Swipes(swipe);
            return;
        }
        self.fingers[nth].does = if holds { Does::Pulls } else { Does::Moves };
        let [right, down] = [at[0] - last[0], at[1] - last[1]];
        if !holds {
            self.swipe([right, down]);
            self.points(Some(at));
        } else if [right, down] != [0.0; 2] {
            self.pull_world([right, -down, 0.0].map(|by| by * self.look.angle()), None);
        }
    }

    /// Has the first two fingers pull the world once either went as far as `stays`: whether they do. From then on
    /// none presses or moves anything else.
    fn pinches(&mut self, stays: f32) -> bool {
        let (Some(pinch), [one, other, ..]) = (&mut self.pinch, &self.fingers[..]) else { return false };
        let at = [one.at, other.at];
        pinch.pulls |= pinch.from.into_iter().zip(at).any(|(from, at)| apart([from, at]) >= stays);
        if !pinch.pulls {
            return false;
        }
        // On one spot they would be twice as far from each other any number of times.
        let nearer = (apart(at).max(1.0) / mem::replace(&mut pinch.apart, apart(at)).max(1.0)).log2();
        self.scroll();
        for finger in &mut self.fingers {
            (finger.does, finger.holds) = (Does::Nothing, true);
        }
        if nearer != 0.0 {
            self.pull_world([0.0, 0.0, nearer], None);
        }
        true
    }

    /// It is on the window no more; and if it was the last that had hold of the world, or one of two that pulled it,
    /// that is let go of. Whether that `counts`, or the system took it.
    fn lifted(&mut self, id: u64, counts: bool) {
        let Some(nth) = self.fingers.iter().position(|finger| finger.id == id) else { return };
        if counts && self.fingers[nth].does == Does::Presses {
            // Those before it first, as the letters of a word.
            (0..=nth).for_each(|nth| self.presses(nth, false));
        }
        // It may have gone all its way since the views were last told.
        self.scroll();
        let holds = self.fingers.remove(nth).holds;
        let pinched = nth < 2 && self.pinch.take().is_some_and(|pinch| pinch.pulls);
        self.fingers.iter_mut().for_each(|finger| finger.holds &= !pinched);
        if holds && self.fingers.iter().all(|finger| !finger.holds) {
            self.let_go(counts);
        }
    }

    /// Has a finger that was held long enough on a word in a field select it, instead of a press as it is lifted:
    /// whether it did.
    pub fn hold(&mut self) -> bool {
        let holds = self.holds_from().is_some_and(|from| from <= Instant::now());
        if holds {
            self.presses(0, true);
            self.points(None);
        }
        holds
    }

    /// When the finger there is does so, if it is still where it was put down: only one alone, and on a text.
    fn holds_from(&self) -> Option<Instant> {
        let &[Finger { from, since, does: Does::Presses, holds: false, .. }] = &self.fingers[..] else { return None };
        let (panel, gaze) = self.panel_at(from)?;
        let is_text = self.open[panel].as_ref()?.is_text(gaze) && self.views.is_there(panel);
        is_text.then(|| since + self.holds_after)
    }

    /// The `nth` finger presses what it was put on, if it is to, or `selects` the word there.
    fn presses(&mut self, nth: usize, selects: bool) {
        let Finger { from, behind, does, holds, .. } = self.fingers[nth];
        if does != Does::Presses {
            return;
        }
        if holds && self.pull.is_none() {
            self.pull_world([0.0; 3], None);
        }
        if self.pointer != Some(from) {
            self.points(Some(from));
            self.is_behind(behind);
        }
        // A phone has a keyboard of its own.
        self.select((!cfg!(target_os = "android")).then(Keymap::default), selects);
        (self.pulls, self.pressed) = (false, None);
        self.fingers[nth].does = Does::Nothing;
    }

    /// The user took hold of the world, or pulled it so much further, and still does `until` then, or until they let
    /// go of it.
    fn pull_world(&mut self, by: [f32; 3], until: Option<Instant>) {
        let now = Instant::now();
        if self.pull.is_none() {
            self.views.begins_pull();
        }
        let pull = self.pull.get_or_insert_with(|| Pulling::new(now));
        pull.goes(by, now);
        pull.until = until;
    }

    /// They let go of it, if they pulled it: whether it `goes_on` as fast.
    fn let_go(&mut self, goes_on: bool) {
        if let Some(pull) = self.pull.take() {
            self.views.pulled(pull.ends(goes_on, Instant::now()));
        }
    }

    /// What is under the pointer goes as far as the wheel turned: a view, or the world where no panel is. Not while it
    /// pulls the ring.
    fn scroll(&mut self) {
        let turned = mem::take(&mut self.turned);
        if self.pulls || turned == 0.0 {
            return;
        }
        if let Some((panel, gaze)) = self.pointed() {
            self.views.scroll(panel, gaze, turned);
        } else if self.pointer.is_some() && self.fingers.is_empty() && self.views.is_pulled() {
            self.pull_world([0.0, 0.0, -turned as f32 / LINE / NEARER], Some(Instant::now() + HELD));
        }
    }

    /// Presses what is under the pointer, or selects the `word` there. A field has keys on the screen, of the layout
    /// `keymap`, if any.
    fn select(&mut self, keymap: Option<Keymap>, word: bool) {
        match self.pointed() {
            Some((panel, gaze)) => {
                self.look.panel = panel;
                let press = if word { Views::hold } else { Views::select };
                press(&mut self.views, panel, gaze.into(), keymap);
                self.pressed = self.pointer.map(|[from, _]| (panel, gaze, from));
            }
            None if self.views.closes(self.look.panel) => {}
            None => {
                self.views.put_back();
                // It cuts what is said, with nothing there too.
                self.views.press_behind();
                if self.behind.is_none() {
                    self.grab();
                }
            }
        }
    }

    /// The pointer pulls the ring, wherever it is, until the `ungrab`.
    pub fn grab(&mut self) {
        self.pulls = true;
    }

    pub fn ungrab(&mut self) {
        self.pulls = false;
    }

    /// The wheel turned by so many lines of a panel's text, down or, if negative, up.
    pub fn wheel(&mut self, lines: f32) {
        self.turned += f64::from(lines * LINE);
    }

    /// Fingers swiped, for what is under the pointer to move by so many of the window's pixels
    /// right and down: what goes across there goes on by one, if it has more that way, and else the ring turns.
    pub fn swipe(&mut self, [right, down]: [f32; 2]) {
        let now = Instant::now();
        // One way at a time, as fingers never go quite straight.
        let is_sideways = right.abs() > down.abs();
        if !is_sideways {
            self.turned -= f64::from(down * self.look.grain());
        }
        // All of a swipe is for what it began over, whatever is under the pointer by then.
        let last = self.swiped.take().filter(|swiped| !self.fingers.is_empty() || now < swiped.until);
        let goes = |(panel, gaze): (usize, [f32; 2]), way: Way| {
            self.open[panel].as_ref().is_some_and(|shown| shown.goes_across(gaze, way))
        };
        let begins = || {
            let on = self.pointed().filter(|&on| goes(on, Way::Up) || goes(on, Way::Down));
            Swiped { of: on.map_or(Of::Ring, Of::Unknown), went: [0.0; 2], until: now }
        };
        let Some(Swiped { mut of, went, .. }) = last.or_else(|| is_sideways.then(begins)) else { return };
        let went = [went[0] + right, went[1] + down];
        let mut turns = if is_sideways { right } else { 0.0 };
        if let Of::Unknown(on) = of
            && went[0].abs() >= SETS_OUT
        {
            of = if goes(on, way(went[0])) { Of::Cards(on) } else { Of::Ring };
            turns = went[0];
        }
        match of {
            Of::Cards((panel, gaze)) if went[0].abs() >= SWIPED.max(2.0 * went[1].abs()) => {
                self.views.swipe(panel, gaze, way(went[0]), false);
                of = Of::Nothing;
            }
            Of::Ring if turns != 0.0 => {
                self.pull(turns);
                self.held = now + HELD;
            }
            _ => {}
        }
        self.swiped = Some(Swiped { of, went, until: now + HELD });
    }

    /// Goes back in the app that is faced, as an Escape does, if it has anything to go back from: whether it had.
    pub fn back(&mut self) -> bool {
        let goes = self.open[self.look.panel].as_ref().is_some_and(|shown| shown.goes_back);
        if goes {
            self.typed(Typed::Key { key: Key::Escape, repeat: false });
        }
        goes
    }

    /// This was `typed` on the keyboard.
    pub fn typed(&mut self, typed: Typed) {
        self.views.typed(self.look.panel, typed);
    }

    #[cfg(target_os = "android")]
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Whether a press put anything down since this was last asked.
    #[cfg(any(target_os = "android", test))]
    pub fn went_down(&self) -> bool {
        self.views.went_down()
    }

    /// The field that the user types in, if they do and see it, once all that was typed is in it.
    #[cfg(any(target_os = "android", test))]
    pub fn field(&self) -> Poll<Option<Field>> {
        if self.hidden { Poll::Ready(None) } else { self.views.field() }
    }

    /// Has a field hold what a phone's own keyboard made of it, as [`Views::edit`] says.
    #[cfg(any(target_os = "android", test))]
    pub fn edit(&mut self, panel: usize, target: Target, written: Option<(String, Written)>) -> bool {
        self.views.edit(panel, target, written)
    }

    /// Whether the phone is to offer what can be done with what is selected in the field, as [`Views::touched`] says.
    #[cfg(any(target_os = "android", test))]
    pub fn touched(&self) -> bool {
        self.views.touched()
    }

    #[cfg(any(target_os = "android", test))]
    pub fn offer(&mut self, panel: usize, target: Target, pastes: bool) -> bool {
        self.views.offer(panel, target, pastes)
    }

    /// What the user pressed of that.
    #[cfg(any(target_os = "android", test))]
    pub fn clip(&self) -> Option<Clip> {
        self.views.clip()
    }

    /// Tells the views what the pointer did, and when the next frame is due: at once, if what
    /// the window shows changed; or later, so long after the last frame as the `world` in that says; or
    /// none while it is hidden.
    pub fn due(&mut self, world: Option<Duration>) -> Option<Instant> {
        let on = self.pointed().filter(|_| !self.pulls);
        let (panel, gaze) = on.map_or((self.look.panel, None), |(panel, gaze)| (panel, Some(gaze)));
        self.views.faces(self.look.panel);
        let told = self.views.gaze(panel, gaze.map(Aim::from));
        self.scroll();
        let now = Instant::now();
        if self.pull.as_ref().is_some_and(|pull| pull.until.is_some_and(|until| until <= now)) {
            self.let_go(false);
        }
        if let Some(pull) = self.pull.as_mut().and_then(Pulling::news) {
            self.views.pulled(pull);
        }
        let holds = self.pull.as_ref().and_then(|pull| pull.until);
        let seen = self.seen();
        let same = |(one, other): (&Option<Shown>, &Option<Shown>)| match (one, other) {
            (Some(one), Some(other)) => one.is(other),
            (None, None) => true,
            _ => false,
        };
        let world_behind = self.world();
        let is = (self.look, self.views.marker(now), self.leans(world_behind.as_ref()), world_behind.is_some());
        let as_drawn = |drawn: &Drawn| {
            !drawn.moves
                && (drawn.look, drawn.marker, drawn.leans, drawn.world) == is
                && drawn.seen.iter().zip(&seen).all(same)
        };
        let changed = (!self.drawn.as_ref().is_some_and(as_drawn)).then_some(now);
        let again = (!told).then(|| now + AGAIN);
        let world = self.drawn.as_ref().zip(world).map(|(drawn, again)| drawn.at + again);
        [changed, self.turns(now), again, world, holds, self.holds_from(), self.views.marker_due(now)]
            .into_iter()
            .flatten()
            .min()
            .filter(|_| !self.hidden)
    }

    /// When the ring turns on to the panel it is to rest at, unless it is pulled, or let go of
    /// there.
    fn turns(&self, now: Instant) -> Option<Instant> {
        let pulled = self.pulls || self.fingers.iter().any(|finger| finger.does == Does::Moves);
        (!pulled && (now < self.held || !self.look.rests())).then_some(self.held)
    }

    /// Gives `draw` what the window shows now, and what stands in the world behind it, if there is one; it
    /// says whether that was shown.
    pub fn frame(&mut self, draw: impl FnOnce(&Scene, Option<&Things>) -> Result<bool>) -> Result<()> {
        let now = Instant::now();
        let turns = self.turns(now).is_some_and(|from| from <= now);
        if let Some(last) = self.turning.filter(|_| turns) {
            self.look.turn((now - last).as_secs_f32());
        }
        self.turning = turns.then_some(now);
        let seen = self.seen();
        let scene = Scene::new(clock(ClockId::Monotonic), self.look.orientation(), self.look.fov(), None, &seen);
        let [shift, shift_behind] = self.look.shifts();
        let (marker, world) = (self.views.marker(now), self.world());
        let leans = self.leans(world.as_ref());
        let marked = marker.map(|marker| Marked::ahead(marker, self.look.marker()));
        let scene = Scene { background: SKY, reticle: None, marker: marked, shift, shift_behind, leans, ..scene };
        let moves = scene.moves();
        let shown = draw(&scene, world.as_ref())?;
        let (look, world) = (self.look, world.is_some());
        self.drawn = shown.then_some(Drawn { at: now, look, seen, moves, marker, leans, world });
        Ok(())
    }

    /// What shows on the panels that are seen.
    fn seen(&mut self) -> [Option<Shown>; PANELS] {
        let mut shown = match &self.said {
            Some((ahead, said)) => array::from_fn(|panel| (panel == *ahead).then(|| said.clone())),
            None => self.views.shown(),
        };
        self.open = shown.clone();
        // While nothing was shown there is nothing to go from.
        let place = shown[self.look.panel].as_ref().and_then(|shown| shown.place.zip(shown.size()));
        self.look.stands(place, self.drawn.is_none());
        (0..).zip(&mut shown).for_each(|(panel, shown)| {
            shown.take_if(|_| !self.look.sees(panel));
        });
        shown
    }

    /// The panel under the pointer, of those that show anything and are seen, and where on it.
    fn pointed(&self) -> Option<(usize, [f32; 2])> {
        self.panel_at(self.pointer?)
    }

    /// And the one at any place.
    fn panel_at(&self, at: [f32; 2]) -> Option<(usize, [f32; 2])> {
        let mut seen = (0..PANELS).filter(|&panel| self.look.sees(panel));
        seen.find_map(|panel| {
            let shown = self.open[panel].as_ref()?;
            let gaze = self.look.gaze(at, panel, shown.size()?).filter(|&gaze| shown.is_on(gaze))?;
            Some((panel, gaze))
        })
    }
}

/// A finger, with when and where it was put down, and where that is on what a screen in the world shows, if it is on
/// that; where it is, what it does, and whether it has hold of the world: it pulls that, or was put down where it can.
#[derive(Clone, Copy)]
struct Finger {
    id: u64,
    since: Instant,
    from: [f32; 2],
    behind: Option<Looked>,
    at: [f32; 2],
    does: Does,
    holds: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Does {
    /// It presses what it was put on, if it is lifted there.
    Presses,
    /// It moves that.
    Moves,
    /// It pulls the world. What it passes over is not looked at.
    Pulls,
    /// It swipes so where the app is told of that, but not yet far enough. Nor is what it passes over looked at.
    Swipes(Swipe),
    /// Nothing by itself: it pressed already, or another moves something, or two pull the world.
    Nothing,
}

impl Finger {
    /// Where it has the pointer, if it does anything.
    fn points(&self) -> Option<[f32; 2]> {
        match self.does {
            Does::Presses => Some(self.from),
            Does::Moves => Some(self.at),
            Does::Pulls | Does::Swipes(_) | Does::Nothing => None,
        }
    }
}

/// Two fingers that may pull the world.
struct Pinch {
    /// Where each was as the second was put down.
    from: [[f32; 2]; 2],
    /// How far they were from each other when last they pulled, and whether they do.
    apart: f32,
    pulls: bool,
}

impl Pinch {
    fn new(from: [[f32; 2]; 2]) -> Pinch {
        Pinch { from, apart: apart(from), pulls: false }
    }
}

/// How far these are from each other.
fn apart([[x, y], [right, down]]: [[f32; 2]; 2]) -> f32 {
    (right - x).hypot(down - y)
}

/// A swipe sideways.
struct Swiped {
    of: Of,
    /// How far right and down it went.
    went: [f32; 2],
    /// When it is over, unless it goes on.
    until: Instant,
}

/// What a swipe moves.
#[derive(Clone, Copy)]
enum Of {
    /// It has yet to go `SETS_OUT`, on this panel, and there on that, where something goes across.
    Unknown((usize, [f32; 2])),
    /// That.
    Cards((usize, [f32; 2])),
    /// Nothing more, once that went on.
    Nothing,
    Ring,
}

/// Which way that is most of all, how far it is that way, and how far aside.
fn swipe([[x, y], [right, down]]: [[f32; 2]; 2]) -> (Swipe, [f32; 2]) {
    let [right, down] = [right - x, down - y];
    match right.abs() > down.abs() {
        true => (if right < 0.0 { Swipe::Left } else { Swipe::Right }, [right.abs(), down.abs()]),
        false => (if down < 0.0 { Swipe::Up } else { Swipe::Down }, [down.abs(), right.abs()]),
    }
}

/// The way on, for what is there to move right, or left if negative.
fn way(right: f32) -> Way {
    if right > 0.0 { Way::Up } else { Way::Down }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        env,
        io::{BufRead, BufReader, pipe},
        os::fd::FromRawFd,
        process::{self, Command},
        sync::{
            Arc, Mutex,
            mpsc::{Receiver, RecvTimeoutError, Sender, channel},
        },
        thread,
    };

    use qdos::{CONNECTION_FD, System};
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use s4_conduit::{
        CLOSE, Host, Server,
        panel::{self, Place, stands, swiped},
        s4_rui::{self, App, Cx, ListItem, ScrollAxis, Subscriptions, ViewContext, view},
        world::{Move, Pull, pulled, world},
    };

    use qdos_shell::{scene::pixels, voice::Why};
    use speech::{
        FromVoice, Heard, Language, ShellEnd, Stopped, ToVoice, VoiceEnd,
        speaker::{self, FromSpeaker, ToSpeaker},
    };

    use crate::{apps::Apps, look::tests::seen};

    /// The size of a window that shows one panel, and of one that shows those beside it too.
    pub const SIZE: [u32; 2] = [1280, 800];
    const WIDE: [u32; 2] = [3200, 800];
    /// The longest an app takes to start, or to answer.
    pub const SOON: Duration = Duration::from_secs(20);
    /// How long nothing comes from an app at rest: longer than a dwell and what it brings.
    pub const QUIET: Duration = Duration::from_millis(400);

    /// A clipboard with nothing in it.
    struct Empty;

    impl Clipboard for Empty {
        fn copy(&self, _: String) {}

        fn paste(&self) -> Option<String> {
            None
        }
    }

    /// A list, which says which row is pressed, and all that were. In its place it has a spinner
    /// after the first, and after the fourth a switch, which counts as that row. After the sixth it
    /// has something to settle before it is closed, for good, and being asked to counts as the seventh.
    struct Rows {
        pressed: Vec<u64>,
        /// Where its panel stands, if not as any other.
        place: Option<Place>,
        /// Whether it is three cards side by side instead, each with a button, over one alone, and all of it is swiped,
        /// to the left for the eleventh row and up for the twelfth.
        in_cards: bool,
    }

    impl App for Rows {
        type Message = u64;

        fn view(&self, _: &ViewContext) -> s4_rui::View<u64> {
            let rows = (0..40).map(|row| ListItem::new(format!("row {row}"))).collect();
            let card = |n| {
                let body = view::column().child(view::button("Sow", n).build().width_units(30.0));
                view::card().body(body.child(view::column().height_units(4.0))).build().width_units(76.0)
            };
            let page = match self.pressed.last() {
                _ if self.in_cards => {
                    let cards = view::row().gap(1.0).child(card(0)).child(card(1)).child(card(2));
                    let cards = view::scroll().axis(ScrollAxis::Horizontal).child(cards);
                    let page = view::column().child(view::column().height_units(4.0)).child(cards);
                    let page = page.child(view::card().body(view::text("All of them")).build());
                    let page = swiped(page, panel::Swipe::Left, "Next", 10).unwrap();
                    swiped(page, panel::Swipe::Up, "Menu", 11).unwrap()
                }
                Some(0) => view::column().child(view::spinner()).build(),
                Some(3) => {
                    view::column().child(view::switch("Lamp", self.pressed.len().is_multiple_of(2), |_| 3)).build()
                }
                Some(5 | 6) => {
                    view::column().command(s4_rui::Command::new(CLOSE, "Close", 6).unwrap()).unwrap().build()
                }
                Some(9) => view::column().child(view::field("", |_| 9)).build(),
                _ => view::list(rows, std::convert::identity).build(),
            };
            s4_rui::View::new(match self.place.map(|place| stands(place).unwrap()) {
                // With nothing in the last two lines, and something open over it after the second row; then a toast.
                Some(stands) if self.place == Some(Place::Bottom) => {
                    let rows = (0..4).map(|row| ListItem::new(format!("row {row}"))).collect();
                    let rows = view::list(rows, std::convert::identity);
                    let rows = match self.pressed.last() {
                        Some(1) => view::popover(rows).content(view::text("Moss")).on_dismiss(8).build(),
                        Some(8) => view::column().child(rows).child(view::toast(view::text("It is gone."))).build(),
                        _ => rows.build(),
                    };
                    view::column().child(view::column().grow(1.0)).child(rows).child(stands).build()
                }
                Some(stands) => {
                    view::column().child(page).child(view::column().height_units(2.0)).child(stands).build()
                }
                None => page,
            })
        }

        fn update(&mut self, row: u64, _: &mut Cx<u64>) {
            println!("pressed {row}");
            self.pressed.push(row);
        }
    }

    /// Set if this process is that app, to what it does as its connection ends, or before.
    const IS_APP: &str = "QDOS_WINDOW_TEST_APP";

    /// This program as the app, which then `ends`, or `stays`; or which only `fails`; or which wants
    /// to be `aside`, at the `top` or the `bottom`, or is of `cards`.
    pub fn app(then: &str) -> Command {
        let mut app = Command::new(env::current_exe().unwrap());
        app.args(["--exact", "front::tests::an_app", "--nocapture"]).env(IS_APP, then);
        app
    }

    /// No test, but the app, as `app` starts it.
    #[test]
    fn an_app() {
        if let Some(then) = env::var_os(IS_APP) {
            if then == "fails" {
                process::exit(1);
            }
            // SAFETY: `Apps` starts it with its connection there.
            let connection = unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) };
            // Until the window ends its connection, which it may have before this.
            if let Ok(host) = System::connect(connection).map_err(Into::into).and_then(Host::new) {
                let place = match then.to_str() {
                    Some("aside") => Some(Place::Side),
                    Some("top") => Some(Place::Top),
                    Some("bottom") => Some(Place::Bottom),
                    _ => None,
                };
                let _ = host.serve("shell", Rows { pressed: Vec::new(), place, in_cards: then == "cards" });
            }
            if then == "stays" {
                thread::sleep(Duration::from_secs(3600));
            }
        }
    }

    /// As many of the app as there are `names`, in a window of `size`, once they show, that named
    /// "aside" at the side, those named "top" and "bottom" there, and that named "cards" with those; when they wake the
    /// window; and the rows that each says are pressed.
    pub fn rows<const N: usize>(names: [&str; N], size: [u32; 2]) -> (Front, Receiver<()>, Apps, [Receiver<u64>; N]) {
        let (wake, woken) = channel();
        let wake = move || {
            let _ = wake.send(());
        };
        let (mut front, mut apps) = (Front::new(size, false, wake.clone(), Empty), Apps::default());
        let told = names.map(|name| {
            let (said, stdout) = pipe().unwrap();
            let mut app = app(if ["aside", "top", "bottom", "cards"].contains(&name) { name } else { "ends" });
            app.stdout(stdout);
            front.connect(name, apps.start(name, app, wake.clone()).unwrap(), May::default());
            let (tell, told) = channel();
            thread::spawn(move || {
                for line in BufReader::new(said).lines().map_while(std::result::Result::ok) {
                    if let Some((_, row)) = line.split_once("pressed ") {
                        let _ = tell.send(row.parse().unwrap());
                    }
                }
            });
            told
        });
        // Those that only start have no surface yet.
        let shows = |shown: &&Shown| shown.levels.iter().any(|level| !level.surfaces.is_empty());
        while front.views.shown().iter().flatten().filter(shows).count() < N {
            woken.recv_timeout(SOON).expect("they show");
        }
        draw(&mut front);
        (front, woken, apps, told)
    }

    /// Draws each frame that is due, until none is: how many.
    fn draw(front: &mut Front) -> usize {
        let mut frames = 0;
        while let Some(at) = front.due(None) {
            thread::sleep(at.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)));
            front.frame(|_, _| Ok(true)).unwrap();
            frames += 1;
        }
        frames
    }

    /// Draws so until the app has not woken the window for a while: how many frames.
    fn rest(front: &mut Front, woken: &Receiver<()>) -> usize {
        let mut frames = draw(front);
        while woken.recv_timeout(QUIET).is_ok() {
            frames += draw(front);
        }
        frames
    }

    /// Draws so until the window `is` so, however long a busy machine takes for it.
    #[track_caller]
    fn until(front: &mut Front, woken: &Receiver<()>, is: impl Fn(&Front) -> bool) {
        let deadline = Instant::now() + SOON;
        loop {
            rest(front, woken);
            if is(front) {
                return;
            }
            assert!(Instant::now() < deadline, "not done in time");
        }
    }

    /// How far down the panel the middle of the `nth` row that shows is.
    fn row(nth: f32) -> [f32; 2] {
        [200.0, (2.0 * nth + 1.0) * VIEWPORT.pixel_height as f32 / VIEWPORT.rows as f32]
    }

    /// Presses what is at `at` on `panel`, in a window of `size`.
    fn click(front: &mut Front, size: [u32; 2], panel: usize, at: [f32; 2]) {
        front.point(Some(seen(&front.look, size, panel, VIEWPORT, at)));
        front.press();
        front.release();
    }

    /// How much is written on `panel`.
    fn written(front: &Front, panel: usize) -> usize {
        front.open[panel].as_ref().unwrap().levels.iter().map(|level| level.ink.len()).sum()
    }

    /// Presses the `nth` row on `panel`, in a window of `size`, until its page, of far less, is in the list's place.
    #[track_caller]
    fn turn_to(front: &mut Front, woken: &Receiver<()>, size: [u32; 2], panel: usize, nth: f32) {
        let list = written(front, panel);
        click(front, size, panel, row(nth));
        until(front, woken, |front| written(front, panel) < list / 2);
    }

    /// An app in a process of its own is used by the mouse and the keys: a click presses what
    /// is under the pointer, the wheel scrolls it, and the keys go on from there. The process
    /// ends with the window.
    #[test]
    fn an_app_is_used_by_mouse_and_keys() {
        let (mut front, _, apps, [pressed]) = rows(["rows"], SIZE);
        click(&mut front, SIZE, 0, row(1.0));
        assert_eq!(pressed.recv_timeout(SOON), Ok(1));
        // Six rows, of two lines each.
        front.wheel(12.0);
        front.due(None);
        click(&mut front, SIZE, 0, row(1.0));
        assert_eq!(pressed.recv_timeout(SOON), Ok(7));
        press(&mut front, Key::Down);
        press(&mut front, Key::Enter);
        assert_eq!(pressed.recv_timeout(SOON), Ok(8));
        drop((front, apps));
        assert_eq!(pressed.recv_timeout(SOON), Err(RecvTimeoutError::Disconnected), "it ended");
    }

    /// The focus has no ring where a mouse or a finger pressed, but as a key moves it on.
    #[test]
    fn the_focus_is_ringed_once_a_key_moves_it() {
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        let is_ringed = |front: &Front| {
            let levels = &front.open[0].as_ref().unwrap().levels;
            let mut vertices = levels.iter().flat_map(|level| level.solid.iter().chain(&level.ink));
            vertices.any(|vertex| vertex.color == panels::Role::Focus.color())
        };
        for finger in [false, true] {
            let at = seen(&front.look, SIZE, 0, VIEWPORT, row(1.0));
            if finger {
                front.touch(1, TouchPhase::Started, at, 1.0);
                front.touch(1, TouchPhase::Ended, at, 1.0);
            } else {
                click(&mut front, SIZE, 0, row(1.0));
            }
            assert_eq!(pressed.recv_timeout(SOON), Ok(1));
            until(&mut front, &woken, |front| !is_ringed(front));
            press(&mut front, Key::Down);
            until(&mut front, &woken, is_ringed);
            press(&mut front, Key::Enter);
            assert_eq!(pressed.recv_timeout(SOON), Ok(2));
        }
    }

    /// A swipe over cards that go across turns to the next, once however far it goes, and so does a pull; one
    /// from a button does not, nor does a swipe that goes as far down. A click on the card that peeks goes there
    /// too. Beside them, and past the last, a swipe turns the ring, but not by its first pixel alone.
    #[test]
    fn cards_are_turned_by_a_swipe() {
        let (mut front, woken, _apps, [pressed]) = rows(["cards"], SIZE);
        let [[left, top], [right, bottom]] = front.open[0].as_ref().unwrap().levels[0].across[0].0;
        let there = |front: &Front, at| seen(&front.look, SIZE, 0, VIEWPORT, at);
        let (button, free) = ([left + 250.0, top + 60.0], [left + 250.0, bottom - 40.0]);
        let pull = |front: &mut Front, at, right: f32| {
            let [x, y] = there(front, at);
            front.point(Some([x, y]));
            front.press();
            (1..=5).for_each(|step| front.point(Some([x + right * step as f32 / 5.0, y])));
            front.release();
        };
        let check = |front: &mut Front, card| {
            rest(front, &woken);
            click(front, SIZE, 0, button);
            assert_eq!(pressed.recv_timeout(SOON), Ok(card));
        };
        check(&mut front, 0);
        front.point(Some(there(&front, free)));
        // At the first card there is none that way.
        front.swipe([1.0, 0.0]);
        for step in 0..9 {
            front.swipe([-30.0, 4.0]);
            // It stays with the cards, though the pointer is beside them by then.
            front.point(Some(there(&front, if step == 0 { [free[0], top - 30.0] } else { free })));
        }
        assert!(front.held <= Instant::now(), "it turns the ring");
        check(&mut front, 1);
        pull(&mut front, free, 60.0);
        check(&mut front, 0);
        pull(&mut front, button, -60.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(0));
        pull(&mut front, free, -20.0);
        check(&mut front, 0);
        click(&mut front, SIZE, 0, [right - 10.0, free[1]]);
        check(&mut front, 1);
        front.point(Some(there(&front, free)));
        for n in 0..12 {
            front.swipe(if n % 2 == 0 { [-13.0, 12.0] } else { [-12.0, 13.0] });
        }
        check(&mut front, 1);
        for (at, card) in [([free[0], top - 30.0], 1), (free, 2)] {
            if card == 2 {
                pull(&mut front, free, -60.0);
                check(&mut front, 2);
            }
            front.point(Some(there(&front, at)));
            let swipes = Instant::now();
            front.swipe([-90.0, 0.0]);
            assert!(front.held >= swipes + HELD, "the ring, beside the cards and at the last");
            check(&mut front, card);
        }
    }

    /// A finger presses as it is lifted where it was put down, and else moves what is under it. One that the system
    /// takes does nothing, and one that was lifted elsewhere is forgotten.
    #[test]
    fn a_finger_presses_or_moves() {
        use TouchPhase::*;
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        let [x, y] = seen(&front.look, SIZE, 0, VIEWPORT, row(1.0));
        let tap = |front: &mut Front, down: f32| {
            front.touch(1, Started, [x, y + down], 1.0);
            assert!(front.pointed().is_some());
            front.touch(1, Moved, [x + 5.0, y + down], 1.0);
            assert!(pressed.try_recv().is_err(), "not yet");
            front.touch(1, Ended, [x + 5.0, y + down], 1.0);
            assert_eq!(front.pointer, None);
        };
        tap(&mut front, 0.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(1));
        for (id, last) in [(3, Ended), (4, Cancelled)] {
            front.touch(id, Started, [x, y + 200.0], 1.0);
            (1..=5).for_each(|step| front.touch(id, Moved, [x, y + 200.0 - 40.0 * step as f32], 1.0));
            front.due(None);
            front.touch(id, last, [x, y], 1.0);
        }
        front.touch(5, Started, [x, y], 1.0);
        front.touch(5, Cancelled, [x, y], 1.0);
        front.touch(6, Started, [x, y + 200.0], 1.0);
        front.focused(false);
        assert_eq!(front.pointer, None);
        front.touch(1, Started, [x, y + 200.0], 1.0);
        rest(&mut front, &woken);
        assert!(pressed.try_recv().is_err());
        tap(&mut front, 0.0);
        let row = pressed.recv_timeout(SOON).unwrap();
        assert!((3..12).contains(&row), "what goes with the finger, and not far on by itself: {row}");
    }

    /// An app is told once of a finger's swipe that is far enough and goes the way that it asked for, but not of one
    /// sideways that begins on what goes across, which only turns that. A press there is as ever.
    #[test]
    fn a_finger_swipes() {
        use TouchPhase::*;
        let (mut front, woken, _apps, [pressed]) = rows(["cards"], SIZE);
        let [[left, top], [_, bottom]] = front.open[0].as_ref().unwrap().levels[0].across[0].0;
        let (button, below) = ([left + 250.0, top + 60.0], [left + 250.0, bottom + 30.0]);
        let mut told = |at, [right, down]: [f32; 2], last| {
            let [x, y] = seen(&front.look, SIZE, 0, VIEWPORT, at);
            front.touch(1, Started, [x, y], 1.0);
            for step in 1..5 {
                front.touch(1, Moved, [x + right * step as f32 / 5.0, y + down * step as f32 / 5.0], 1.0);
            }
            front.touch(1, last, [x + right, y + down], 1.0);
            assert!(front.held <= Instant::now(), "it turns the ring");
            rest(&mut front, &woken);
            assert!(front.field().is_ready(), "nothing waits");
            pressed.try_iter().collect::<Vec<_>>()
        };
        assert_eq!(told(below, [-150.0, 20.0], Ended), [10]);
        assert_eq!(told(below, [20.0, -150.0], Ended), [11]);
        assert_eq!(told(button, [0.0, -60.0], Ended), [11]);
        assert_eq!(told(below, [0.0, -30.0], Ended), [], "it is short");
        assert_eq!(told(below, [-70.0, -60.0], Ended), [], "it goes both ways");
        assert_eq!(told(below, [0.0, -45.0], Ended), [11]);
        assert_eq!(told(below, [0.0, -45.0], Cancelled), [], "it is far enough as it ends, but the phone took it");
        assert_eq!(told(button, [0.0, 0.0], Ended), [0]);
        assert_eq!(told(button, [-150.0, 0.0], Ended), []);
        assert_eq!(told(button, [0.0, 0.0], Ended), [1], "the next card");
    }

    /// One put down on the strip of a pill, which is as wide as the list, moves the list as anywhere in it, and
    /// lifted where it was put down it presses the pill.
    #[test]
    fn a_finger_moves_a_list_by_its_strip() {
        use TouchPhase::*;
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        let [x, y] = seen(&front.look, SIZE, 0, VIEWPORT, [200.0, VIEWPORT.pixel_height as f32 - 20.0]);
        let mut shows = |ways: &[f32]| {
            front.touch(1, Started, [x, y], 1.0);
            ways.iter().for_each(|up| front.touch(1, Moved, [x, y - up], 1.0));
            front.touch(1, Ended, [x, y - ways.last().unwrap_or(&0.0)], 1.0);
            rest(&mut front, &woken);
            assert!(pressed.try_recv().is_err());
            click(&mut front, SIZE, 0, row(2.0));
            pressed.recv_timeout(SOON).unwrap()
        };
        assert_eq!(shows(&[40.0, 80.0, 40.0, 0.0]), 2, "there and back");
        let paged = shows(&[]);
        assert!(paged > 9, "{paged}");
        let moved = shows(&[40.0, 80.0]);
        assert!((paged + 1..paged + 9).contains(&moved), "{paged} {moved}");
        // Tapped on to its end, and once more.
        let mut tap = || {
            front.touch(1, Started, [x, y], 1.0);
            front.touch(1, Ended, [x, y], 1.0);
            rest(&mut front, &woken);
            front.open[0].as_ref().unwrap().levels[0].ink.clone()
        };
        let mut last = tap();
        while mem::replace(&mut last, tap()) != last {}
        assert!(pressed.try_recv().is_err());
        tap();
        assert_eq!(pressed.recv_timeout(SOON), Ok(39), "what is there now");
    }

    /// A flick goes all its way, too, if all of it is told of between two frames. And what a finger holds stays as it is,
    /// also if that takes longer than a swipe is waited for.
    #[test]
    fn a_finger_moves_all_its_way() {
        use TouchPhase::*;
        let rows = [true, false].map(|is_slow| {
            let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
            let [x, y] = seen(&front.look, SIZE, 0, VIEWPORT, row(1.0));
            for (phase, up) in [(Started, 0.0), (Moved, 100.0), (Moved, 200.0), (Ended, 200.0)] {
                front.touch(1, phase, [x, y + 200.0 - up], 1.0);
                if is_slow {
                    front.due(None);
                }
            }
            rest(&mut front, &woken);
            click(&mut front, SIZE, 0, row(1.0));
            let pressed = pressed.recv_timeout(SOON).unwrap();
            for (phase, left, stays) in [(Started, 0.0, true), (Moved, 90.0, true), (Ended, 90.0, false)] {
                front.touch(1, phase, [x - left, y], 1.0);
                assert_eq!(front.turns(Instant::now()).is_none(), stays, "{phase:?}");
            }
            pressed
        });
        assert!(rows[0] > 2 && rows[0] == rows[1], "{rows:?}");
    }

    /// On a screen whose pixels are three times as small, a finger may go three times as many and still presses.
    #[test]
    fn a_finger_trembles_as_far_on_any_screen() {
        let (mut front, _woken, _apps, [pressed]) = rows(["rows"], SIZE);
        let [x, y] = seen(&front.look, SIZE, 0, VIEWPORT, row(1.0));
        for (scale, presses) in [(1.0, false), (3.0, true)] {
            for (phase, aside) in [(TouchPhase::Started, 0.0), (TouchPhase::Moved, 20.0), (TouchPhase::Ended, 20.0)] {
                front.touch(1, phase, [x + aside, y], scale);
            }
            assert_eq!(pressed.recv_timeout(if presses { SOON } else { QUIET }).is_ok(), presses, "{scale}");
        }
    }

    /// A finger feels what it presses: not where nothing is, nor what a swipe goes over, nor a key.
    #[test]
    fn a_finger_feels_what_goes_down() {
        use TouchPhase::*;
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        let on = seen(&front.look, SIZE, 0, VIEWPORT, row(4.0));
        let beside = [on[0], 1.0];
        assert!(front.panel_at(beside).is_none());
        for (at, up, is_felt) in [(on, 0.0, true), (beside, 0.0, false), (on, 60.0, false)] {
            for (phase, up) in [(Started, 0.0), (Moved, up), (Ended, up)] {
                front.touch(1, phase, [at[0], at[1] - up], 1.0);
            }
            if is_felt {
                pressed.recv_timeout(SOON).unwrap();
            }
            rest(&mut front, &woken);
            assert_eq!([front.went_down(), front.went_down()], [is_felt, false], "{at:?} {up}");
        }
        press(&mut front, Key::Enter);
        pressed.recv_timeout(SOON).unwrap();
        assert!(!front.went_down());
    }

    /// A field that a finger presses has keys on the screen, which one that is clicked has not.
    #[test]
    fn a_finger_has_keys_to_type_by() {
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        turn_to(&mut front, &woken, SIZE, 0, 9.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(9));
        let at = [200.0, row(0.0)[1]];
        click(&mut front, SIZE, 0, at);
        rest(&mut front, &woken);
        let clicked = written(&front, 0);
        let at = seen(&front.look, SIZE, 0, VIEWPORT, at);
        front.touch(0, TouchPhase::Started, at, 1.0);
        front.touch(0, TouchPhase::Ended, at, 1.0);
        // A key for each letter.
        until(&mut front, &woken, |front| written(front, 0) > clicked + 4 * 26);
        assert!(front.back(), "it ends the typing");
        until(&mut front, &woken, |front| written(front, 0) <= clicked);
        assert!(!front.back());
    }

    /// A finger presses this point of the first panel, or is held there.
    pub fn touch(front: &mut Front, at: [f32; 2], holds: bool) {
        let at = seen(&front.look, SIZE, 0, VIEWPORT, at);
        front.touch(1, TouchPhase::Started, at, 1.0);
        if holds {
            front.holds_after = Duration::ZERO;
            assert!(front.hold());
        }
        front.touch(1, TouchPhase::Ended, at, 1.0);
    }

    /// Where what can be done with a text is, if that shows: it is in front, and lower than the keys.
    pub fn clips(front: &Front) -> Option<panels::Rect> {
        let (rect, _) = front.views.shown()[0].as_ref()?.levels.last()?.surfaces[0];
        Some(rect).filter(|[from, to]| (1.0..100.0).contains(&(to[1] - from[1])))
    }

    /// A field alone, that tells what is in it.
    struct Line(String, Sender<String>);

    impl App for Line {
        type Message = String;

        fn view(&self, _: &ViewContext) -> s4_rui::View<String> {
            s4_rui::View::new(view::column().child(view::field(&self.0, |text| text)))
        }

        fn update(&mut self, text: String, _: &mut Cx<String>) {
            self.0.clone_from(&text);
            let _ = self.1.send(text);
        }
    }

    /// A window with this `app` in a thread, until the window is gone, and what tells that it woke.
    pub fn with_app(app: impl App + Send + 'static) -> (Front, Receiver<()>) {
        let (wake, woken) = channel();
        let mut front = Front::new(SIZE, false, move || _ = wake.send(()), Empty);
        let (shell, view) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        front.connect("app", shell, May::default());
        let ink = |front: &Front| front.open[0].as_ref().map(|shown| shown.levels[0].ink.clone());
        front.due(None);
        let starting = ink(&front);
        thread::spawn(move || {
            let mut server = Server::new(view, app).unwrap();
            while server.turn().is_ok_and(|turn| turn.is_continue()) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        until(&mut front, &woken, |front| ink(front) != starting);
        (front, woken)
    }

    /// A finger that is held still on a word selects it before it is lifted, once, and then does nothing more. One that
    /// went on before, or with another beside it, doesn't, nor does the mouse's button; and on a button it presses as
    /// it is lifted.
    #[test]
    fn a_finger_held_on_a_word_selects_it() {
        use TouchPhase::*;
        let text = "peas dill ".repeat(9);
        let (mut front, woken) = with_app(Line(text, channel().0));
        let at = seen(&front.look, SIZE, 0, VIEWPORT, [200.0, row(0.0)[1]]);
        let aside = |by| [at[0] + by, at[1]];
        // How much is selected in the field, if the user is typing there.
        let selected = |front: &mut Front| {
            rest(front, &woken);
            let Poll::Ready(field) = front.field() else { panic!("it was all taken") };
            field.map(|field| field.written.selected)
        };
        front.touch(1, Started, at, 1.0);
        let due = front.holds_from().unwrap();
        assert!(due > Instant::now() && due <= Instant::now() + HOLDS && !front.hold());
        front.touch(1, Cancelled, at, 1.0);
        assert_eq!(selected(&mut front), None);

        front.holds_after = Duration::ZERO;
        front.touch(1, Started, at, 1.0);
        front.touch(1, Moved, aside(3.0), 1.0);
        assert_eq!([front.hold(), front.hold()], [true, false]);
        assert_eq!(selected(&mut front), Some(4));
        for (phase, by) in [(Moved, 90.0), (Ended, 90.0)] {
            front.touch(1, phase, aside(by), 1.0);
            assert_eq!(selected(&mut front), Some(4), "{phase:?}");
        }
        assert!(front.back());

        front.touch(1, Started, at, 1.0);
        front.touch(1, Moved, aside(20.0), 1.0);
        assert!(!front.hold());
        front.touch(1, Ended, aside(20.0), 1.0);
        for (id, by) in [(1, 0.0), (2, 90.0)] {
            front.touch(id, Started, aside(by), 1.0);
        }
        assert!(!front.hold());
        [1, 2].into_iter().for_each(|id| front.touch(id, Cancelled, at, 1.0));
        assert_eq!(selected(&mut front), None);
        front.point(Some(at));
        front.press();
        assert!(!front.hold());
        assert_eq!(selected(&mut front), Some(0));
        front.release();
        assert_eq!((front.hold(), selected(&mut front)), (false, Some(0)));

        let (mut front, _woken, _apps, [pressed]) = rows(["rows"], SIZE);
        front.holds_after = Duration::ZERO;
        let at = seen(&front.look, SIZE, 0, VIEWPORT, row(4.0));
        front.touch(1, Started, at, 1.0);
        assert!(!front.hold() && front.holds_from().is_none());
        front.touch(1, Ended, at, 1.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(4));
    }

    /// Two thumbs that type are each faster than the other is lifted: no letter is lost, and each is in its place.
    #[test]
    fn two_thumbs_type() {
        let (tells, told) = channel();
        let (mut front, woken) = with_app(Line(String::new(), tells));
        let line = seen(&front.look, SIZE, 0, VIEWPORT, [200.0, row(0.0)[1]]);
        front.touch(0, TouchPhase::Started, line, 1.0);
        front.touch(0, TouchPhase::Ended, line, 1.0);
        rest(&mut front, &woken);
        // What is in the field once it has so many letters: on a busy machine they may take longer than it rests.
        let mut types = |fingers: &[(u64, TouchPhase)], letters: usize| {
            for &(id, phase) in fingers {
                let on = [[500.0, 290.0], [800.0, 290.0]][id as usize];
                front.touch(id, phase, seen(&front.look, SIZE, 0, VIEWPORT, on), 1.0);
                front.due(None);
            }
            let mut typed = String::new();
            while typed.len() < letters
                && let Ok(more) = told.recv_timeout(SOON)
            {
                typed = more;
            }
            rest(&mut front, &woken);
            told.try_iter().last().unwrap_or(typed)
        };
        use TouchPhase::*;
        let one = types(&[(0, Started), (0, Ended)], 1);
        let both = types(&[(1, Started), (1, Ended)], 2);
        assert!(one.len() == 1 && both.len() == 2 && !both.ends_with(&one), "two letters: {both:?}");
        assert_eq!(types(&[(0, Started), (1, Started), (0, Ended), (1, Ended)], 4), both.repeat(2));
        assert_eq!(types(&[(0, Started), (1, Started), (1, Ended), (0, Ended)], 6), both.repeat(3));
        // The one that is lifted late is no hindrance to the next.
        let more = types(&[(0, Started), (1, Started), (1, Ended), (1, Started), (1, Ended), (0, Ended)], 9);
        assert_eq!(more, both.repeat(4) + &both[1..]);
    }

    /// An app at the top or the bottom is clicked there, and the pointer goes past it where nothing is, as in the
    /// world.
    #[test]
    fn an_app_at_an_edge_is_used_there() {
        for (place, size) in ["top", "bottom"].into_iter().flat_map(|place| [(place, SIZE), (place, [400, 850])]) {
            let (mut front, _woken, _apps, [pressed]) = rows([place], size);
            let panel = front.look.sizes().top;
            // The second row at the top, the last but one of four at the bottom, and by the other edge.
            let ([x, down], [_, high]) = (row(1.0), pixels(panel));
            let (on, past, nth) = if place == "top" { (down, high - 5.0, 1) } else { (high - down, 5.0, 2) };
            for (y, said) in [(on, Some(nth)), (past, None)] {
                front.point(Some(seen(&front.look, size, 0, panel, [x, y])));
                assert_eq!(front.pointed().is_some(), said.is_some(), "{place} {size:?} {y}");
                front.press();
                front.release();
                assert_eq!(pressed.recv_timeout(if said.is_some() { SOON } else { QUIET }).ok(), said);
            }
        }
    }

    /// What an app over the world has open is closed by a click beside its panel, which does nothing else.
    #[test]
    fn a_click_beside_all_closes_what_is_open() {
        let (mut front, woken, _apps, [pressed]) = rows(["bottom"], WIDE);
        let panel = front.look.sizes().top;
        // The second of four rows.
        let at = [row(1.0)[0], pixels(panel)[1] - row(2.0)[1]];
        for [x, y] in [seen(&front.look, WIDE, 0, panel, at), [5.0; 2]] {
            front.point(Some([x, y]));
            let is_beside = front.panel_at([x, y]).is_none();
            assert_eq!(is_beside, front.is_open());
            front.press();
            assert_eq!(pressed.recv_timeout(SOON), Ok(if is_beside { 8 } else { 1 }));
            assert!(!front.pulls);
            front.release();
            until(&mut front, &woken, |front| front.is_open() != is_beside);
        }
        assert!(front.open[0].as_ref().unwrap().levels.len() > 1);
        front.press();
        assert!(front.pulls, "a toast stays, and the click turns the ring");
    }

    /// An app that wants to be at the side is clicked there, and below once the window is high, in
    /// the panel of the size for that. The other shows once the ring is turned to it, in the middle.
    #[test]
    fn an_app_at_the_side_is_used_there() {
        const HIGH: [u32; 2] = [400, 850];
        let (mut front, woken, _apps, [pressed, other]) = rows(["aside", "other"], SIZE);
        let beside = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        for (size, nth) in [(SIZE, 1), (HIGH, 2), (SIZE, 4)] {
            front.resize(size, [0.0; 4]);
            let side = front.look.sizes().side;
            until(&mut front, &woken, |front| front.open[0].as_ref().and_then(Shown::size) == Some(side));
            assert!(front.seen()[beside].is_none(), "{size:?}");
            front.point(Some(seen(&front.look, size, 0, side, row(nth as f32))));
            front.press();
            front.release();
            assert_eq!(pressed.recv_timeout(SOON), Ok(nth));
        }
        front.look.panel = beside;
        rest(&mut front, &woken);
        assert_eq!(front.look.shifts(), [[0.0; 2]; 2]);
        click(&mut front, SIZE, beside, row(1.0));
        assert_eq!(other.recv_timeout(SOON), Ok(1));
    }

    /// Only beside all panels the pointer looks into the world. A press on a screen there is no pull of the ring.
    #[test]
    fn the_pointer_is_on_a_screen_in_the_world() {
        let (mut front, ..) = rows(["aside"], SIZE);
        for (at, is_past) in [([200.0, 300.0], true), ([1100.0, 400.0], false)] {
            assert_eq!(front.looks_past(at).is_some(), is_past, "{at:?}");
        }
        front.point(Some([200.0, 300.0]));
        for (behind, pulls) in [(Some(Looked { at: [5.0; 2], nth: 0 }), false), (None, true)] {
            front.looks_behind(|_| behind);
            front.press();
            assert!(front.pulls == pulls && front.looks_past([200.0, 300.0]).is_none() == pulls);
            front.release();
        }
    }

    /// They lean to where the mouse is, as far as the window goes, and to the middle without one; and what a finger is
    /// on holds still.
    #[test]
    fn the_user_leans_with_the_mouse() {
        let (mut front, ..) = rows(["one"], SIZE);
        let [right, down] = SIZE.map(|side| side as f32);
        for (at, to) in [
            (None, [0.0, 0.0]),
            (Some([0.0, 0.0]), [-1.0, 1.0]),
            (Some([right, down / 2.0]), [1.0, 0.0]),
            (Some([0.75 * right, 0.75 * down]), [0.5, -0.5]),
        ] {
            front.point(at);
            assert_eq!(front.lean(), Leans::To(to), "{at:?}");
        }
        front.point(None);
        front.tilted = [0.5, -0.5];
        assert_eq!(front.lean(), Leans::To([0.5, -0.5]), "there is no mouse");
        // Also if nothing in the world is to be looked into, or not any more.
        let world = Things::default();
        for (phase, leans) in [(TouchPhase::Started, Some(Leans::Holds)), (TouchPhase::Ended, None)] {
            front.touch(1, phase, [200.0, 300.0], 1.0);
            assert_eq!((front.leans(Some(&world)), front.leans(None)), (leans, None));
        }
        front.pull_world([0.0, 0.0, 1.0], None);
        assert_eq!(front.leans(Some(&world)), Some(Leans::Holds), "the wheel pulls it");
    }

    /// Of two fingers, each taps what it is on there, the second also as the first still is on the window.
    #[test]
    fn each_finger_is_on_a_screen_in_the_world() {
        let (mut front, ..) = rows(["aside"], SIZE);
        let on = [[200.0, 300.0], [200.0, 400.0]];
        let ways = on.map(|at| front.look.past(at));
        for (id, at) in (0..).zip(on) {
            front.touch(id, TouchPhase::Started, at, 1.0);
        }
        front.looks_behind(|look| {
            let (nth, _) = (0..).zip(ways).find(|&(_, way)| way == look)?;
            Some(Looked { at: [5.0; 2], nth })
        });
        assert_eq!(front.behind.map(|behind| behind.nth), Some(0));
        front.touch(1, TouchPhase::Ended, on[1], 1.0);
        assert_eq!(front.behind.map(|behind| behind.nth), Some(1));
    }

    /// X11 says of the first finger on the window, before each word of it, that the mouse is there: it doesn't stay.
    #[test]
    fn no_pointer_stays_where_a_finger_was() {
        use TouchPhase::*;
        let (mut front, ..) = rows(["one"], SIZE);
        for (phase, at) in [(Started, row(1.0)), (Moved, row(3.0)), (Ended, row(4.0))] {
            front.point(Some(at));
            front.touch(1, phase, at, 1.0);
        }
        assert_eq!((front.pointer, front.mouse), (None, None));
    }

    /// A click beside the panel at the side presses nothing of one that is hidden there.
    #[test]
    fn a_hidden_panel_is_not_pressed() {
        const WIDER: [u32; 2] = [2560, 1080];
        let (mut front, woken, _apps, [_, other]) = rows(["aside", "other"], WIDER);
        rest(&mut front, &woken);
        let at = seen(&front.look, WIDER, 1, VIEWPORT, [VIEWPORT.pixel_width as f32 - 50.0, row(1.0)[1]]);
        assert!(front.open[1].is_some() && at[0] > 0.0, "{at:?}");
        front.point(Some(at));
        front.press();
        front.release();
        assert_eq!((front.look.panel, other.recv_timeout(QUIET)), (0, Err(RecvTimeoutError::Timeout)));
    }

    /// Of two apps, a click on either is for that one, which turns to be ahead, and so are the
    /// keys from then on.
    #[test]
    fn the_app_clicked_has_the_keys() {
        let (mut front, _, _apps, pressed) = rows(["one", "two"], WIDE);
        let beside = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        for (app, panel) in [(0, 0), (1, beside), (0, 0)] {
            click(&mut front, WIDE, panel, row(1.0));
            assert_eq!(pressed[app].recv_timeout(SOON), Ok(1));
            for (key, row) in [(Key::Down, 2), (Key::Up, 1)] {
                press(&mut front, key);
                press(&mut front, Key::Enter);
                assert_eq!(pressed[app].recv_timeout(SOON), Ok(row), "{app}");
            }
            draw(&mut front);
            let [x, _] = seen(&front.look, WIDE, panel, VIEWPORT, [VIEWPORT.pixel_width as f32 / 2.0, 0.0]);
            assert!((x - WIDE[0] as f32 / 2.0).abs() < 1.0, "{app}: {x}");
        }
        assert!(pressed.iter().all(|pressed| pressed.try_recv().is_err()));
    }

    /// As the window closes it turns to the app that is asked to, where that asks the user.
    #[test]
    fn the_app_asked_to_close_is_seen() {
        let (mut front, woken, _apps, [_, pressed]) = rows(["one", "two"], WIDE);
        let now = Instant::now();
        assert!(front.close(now, |_| true), "no app has anything to settle");
        let beside = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        turn_to(&mut front, &woken, WIDE, beside, 5.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(5));
        click(&mut front, WIDE, 0, row(1.0));
        rest(&mut front, &woken);
        assert_eq!(front.look.panel, 0);
        assert!(!front.close(now, |_| true));
        assert_eq!(front.look.panel, beside);
        rest(&mut front, &woken);
        assert_eq!(pressed.recv_timeout(SOON), Ok(6));
        assert!(!front.settled(now, |_| true), "the app still runs");
        assert!(front.settled(now, |_| false));
    }

    /// Of two apps with something to settle, in a window that shows one, each is ended only by a
    /// close after its own warning was there to read.
    #[test]
    fn an_app_out_of_sight_is_not_ended_unwarned() {
        let (mut front, woken, _apps, _) = rows(["one", "two"], SIZE);
        let aside = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        for panel in [aside, 0] {
            front.look.panel = panel;
            draw(&mut front);
            turn_to(&mut front, &woken, SIZE, panel, 5.0);
        }
        let now = Instant::now();
        let closes = [0, 1, 2, 3].map(|seconds| {
            let ends = front.close(now + Duration::from_secs(seconds), |_| true);
            rest(&mut front, &woken);
            (front.look.panel, ends)
        });
        assert_eq!(closes, [(0, false), (0, false), (aside, false), (aside, true)]);
    }

    /// Nothing is drawn of an app at rest, nor for a pointer that changes nothing. What it
    /// rests on, a key, and a new size are drawn, and then nothing again.
    #[test]
    fn nothing_is_drawn_at_rest() {
        let (mut front, woken, _apps, _) = rows(["rows"], SIZE);
        rest(&mut front, &woken);
        let point = |front: &mut Front, x, y| front.point(Some(seen(&front.look, SIZE, 0, VIEWPORT, [x, y])));
        point(&mut front, 200.0, 100.0);
        assert_eq!(front.due(None), None);
        woken.recv_timeout(SOON).expect("the row under the pointer has the focus");
        assert!(rest(&mut front, &woken) > 0);
        point(&mut front, 210.0, 105.0);
        assert_eq!(rest(&mut front, &woken), 0, "in the same row");
        press(&mut front, Key::Down);
        woken.recv_timeout(SOON).expect("the next row has it");
        assert!(rest(&mut front, &woken) > 0);
        front.resize([800, 600], [0.0; 4]);
        assert_eq!(draw(&mut front), 1);
        front.frame(|_, _| Ok(false)).unwrap();
        assert_eq!(draw(&mut front), 1, "as it did not show");
    }

    /// At rest only the world, if there is one, goes on, a few pictures a second; and not while
    /// the window is hidden, whatever happens, until it is back.
    #[test]
    fn the_world_goes_on_while_it_is_seen() {
        let (mut front, woken, _apps, _) = rows(["rows"], SIZE);
        rest(&mut front, &woken);
        let start = Instant::now();
        front.frame(|_, _| Ok(true)).unwrap();
        let again = Duration::from_millis(100);
        assert!(front.due(Some(again)).is_some_and(|at| at >= start + again && at <= Instant::now() + again));
        front.hidden(true);
        press(&mut front, Key::Down);
        woken.recv_timeout(SOON).expect("the next row has the focus");
        assert_eq!(front.due(Some(again)), None);
        front.hidden(false);
        assert!(front.due(Some(again)).is_some_and(|at| at <= Instant::now()));
        rest(&mut front, &woken);
        assert_eq!(front.due(None), None);
        front.hidden(true);
        front.hidden(false);
        assert!(front.due(None).is_some(), "it is drawn anew, though nothing changed");
    }

    /// A list at the side of a world, which `asks` to be told as the user pulls at that; and whom it tells of it, and
    /// of the row pressed.
    struct Beside {
        asks: bool,
        tells: Sender<Told>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Told {
        Row(u64),
        Pull(Pull),
    }

    impl App for Beside {
        type Message = Told;

        fn view(&self, _: &ViewContext) -> s4_rui::View<Told> {
            let rows = (0..40).map(|row| ListItem::new(format!("row {row}"))).collect();
            let world = world().unwrap();
            let world = if self.asks { pulled(world, Told::Pull).unwrap() } else { world };
            let page = view::column().child(view::list(rows, Told::Row)).child(world);
            s4_rui::View::new(page.child(stands(Place::Side).unwrap()))
        }

        fn update(&mut self, heard: Told, _: &mut Cx<Told>) {
            let _ = self.tells.send(heard);
        }
    }

    /// It, once it shows, and what it hears.
    fn beside(asks: bool) -> (Front, Receiver<()>, Receiver<Told>) {
        let (wake, woken) = channel();
        let mut front = Front::new(SIZE, false, move || _ = wake.send(()), Empty);
        let (shell, view) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        front.connect("garden", shell, May { have_world: true, ..May::default() });
        let (tells, told) = channel();
        // Until the window is gone.
        thread::spawn(move || {
            let mut server = Server::new(view, Beside { asks, tells }).unwrap();
            while server.turn().is_ok_and(|turn| turn.is_continue()) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        until(&mut front, &woken, |front| front.world().is_some() && front.look.shifts()[1] != [0.0; 2]);
        (front, woken, told)
    }

    /// What the app hears until a while after the last of it, for which that `is_all`, however long a busy machine
    /// takes for it.
    fn hears(front: &mut Front, told: &Receiver<Told>, is_all: impl Fn(&[Told]) -> bool) -> Vec<Told> {
        let (mut heard, start) = (Vec::new(), Instant::now());
        let mut last = start;
        while last.elapsed() < QUIET || !is_all(&heard) && start.elapsed() < SOON {
            front.due(None);
            if let Ok(more) = told.recv_timeout(Duration::from_millis(5)) {
                heard.push(more);
                last = Instant::now();
            }
        }
        heard
    }

    const RESTS: Told = Told::Pull(Pull { by: Move { right: 0.0, up: 0.0, nearer: 0.0 }, speed: None });

    /// Whether it `heard` last that a finger or the button is there.
    fn is_there(heard: &[Told]) -> bool {
        heard.last() == Some(&RESTS)
    }

    /// Whether it `heard` last that a pull ended.
    fn is_over(heard: &[Told]) -> bool {
        matches!(heard.last(), Some(Told::Pull(Pull { speed: Some(_), .. })))
    }

    /// How it hears that a pull ended: as far as that, and as fast.
    fn ended(heard: &[Told]) -> ([f32; 3], [f32; 3]) {
        let ends = |told: &&Told| matches!(told, Told::Pull(Pull { speed: Some(_), .. }));
        assert_eq!(heard.iter().filter(ends).count(), 1, "{heard:?}");
        assert!(heard.iter().all(|heard| matches!(heard, Told::Pull(_))), "nothing is pressed: {heard:?}");
        let Some(&Told::Pull(Pull { by, speed: Some(speed) })) = heard.last() else { panic!("{heard:?}") };
        (by.into(), speed.into())
    }

    const IN_WORLD: [f32; 2] = [200.0, 300.0];
    const ON_LIST: [f32; 2] = [1000.0, 300.0];

    /// From a side of the window a swipe aside is the phone's, which takes the finger at some time: the app hears
    /// nothing of it. One up or down pulls the world from there too, all the way it went, and a press is one.
    #[test]
    fn a_swipe_aside_from_a_side_is_the_phones() {
        use TouchPhase::*;
        let (mut front, _woken, told) = beside(true);
        let [x, y] = IN_WORLD;
        for (sides, beside) in [([x + 1.0, 0.0], x + 100.0), ([0.0, SIZE[0] as f32 - x], x - 100.0)] {
            front.sides = sides;
            for (right, down, last) in [(300.0, 100.0, Cancelled), (-150.0, 0.0, Ended)] {
                front.touch(1, Started, [x, y], 1.0);
                front.touch(1, Moved, [x + right / 10.0, y], 1.0);
                front.due(None);
                front.touch(1, Moved, [x + right, y + down], 1.0);
                front.due(None);
                // It went aside first.
                front.touch(1, Moved, [x + right, y + 300.0], 1.0);
                front.touch(1, last, [x + right, y + 300.0], 1.0);
                assert_eq!(hears(&mut front, &told, |_| true), []);
            }
            front.touch(1, Started, [x, y], 1.0);
            assert_eq!(hears(&mut front, &told, |_| true), []);
            for down in [30.0, 100.0] {
                front.touch(1, Moved, [x + 20.0, y - down], 1.0);
                front.due(None);
            }
            front.touch(1, Ended, [x + 20.0, y - 100.0], 1.0);
            let ([right, up, _], [.., speed, _]) = ended(&hears(&mut front, &told, is_over));
            assert!((up / right - 5.0).abs() < 1e-3 && speed > 0.0, "{right} {up} {speed}");
            front.touch(1, Started, [x, y], 1.0);
            front.touch(1, Ended, [x + 5.0, y], 1.0);
            assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0; 3], [0.0; 3]));
            // One that went aside has hold of nothing, so that another's press ends as that is lifted.
            front.touch(1, Started, [x, y], 1.0);
            front.touch(1, Moved, [x + 30.0, y], 1.0);
            front.touch(2, Started, [beside, y], 1.0);
            front.touch(2, Ended, [beside, y], 1.0);
            assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0; 3], [0.0; 3]));
            front.touch(1, Cancelled, [x + 30.0, y], 1.0);
            // The phone never takes a second one, which goes on alone.
            for first in [ON_LIST, [beside, y]] {
                front.touch(1, Started, first, 1.0);
                front.touch(2, Started, [x, y], 1.0);
                front.touch(1, Ended, first, 1.0);
                _ = hears(&mut front, &told, |heard| !heard.is_empty());
                front.touch(2, Moved, [x + 200.0, y], 1.0);
                front.touch(2, Ended, [x + 200.0, y], 1.0);
                assert!(ended(&hears(&mut front, &told, is_over)).0[0] > 0.0);
            }
        }
        // Beside that side it pulls, however it goes.
        front.sides = [x, SIZE[0] as f32 - x - 1.0];
        front.touch(1, Started, [x, y], 1.0);
        front.touch(1, Moved, [x + 300.0, y], 1.0);
        front.touch(1, Ended, [x + 300.0, y], 1.0);
        assert!(ended(&hears(&mut front, &told, is_over)).0[0] > 0.0);
    }

    /// The wheel pulls the world nearer or farther off where no panel is, and nothing but that, until it is quiet; and
    /// over a list it scrolls that.
    #[test]
    fn the_wheel_pulls_the_world() {
        for asks in [true, false] {
            let (mut front, _woken, told) = beside(asks);
            front.point(Some(IN_WORLD));
            for (lines, nearer) in [(-6.0, 1.0), (3.0, -0.5)] {
                front.wheel(lines / 2.0);
                front.due(None);
                front.wheel(lines / 2.0);
                if asks {
                    assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0, 0.0, nearer], [0.0; 3]));
                    // The button's is another.
                    front.wheel(lines);
                    front.due(None);
                    front.press();
                    let heard = hears(&mut front, &told, is_there);
                    let (last, wheel) = heard.split_last().unwrap();
                    assert_eq!((*last, ended(wheel)), (RESTS, ([0.0, 0.0, nearer], [0.0; 3])));
                    front.release();
                    assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0; 3], [0.0; 3]));
                } else {
                    assert_eq!(hears(&mut front, &told, |_| true), []);
                }
            }
            front.point(Some(ON_LIST));
            front.wheel(3.0);
            assert_eq!(hears(&mut front, &told, |_| true), []);
        }
    }

    /// Two fingers pull the world, wherever they are, and press nothing and scroll nothing from then on, nor does the
    /// one that is left. Where the app doesn't ask for it, the first presses.
    #[test]
    fn two_fingers_pull_the_world() {
        use TouchPhase::*;
        let [x, y] = ON_LIST;
        let (mut front, _woken, told) = beside(false);
        front.touch(1, Started, [x, y], 1.0);
        front.touch(2, Started, [x, y + 100.0], 1.0);
        front.touch(2, Moved, [x, y + 200.0], 1.0);
        front.touch(2, Ended, [x, y + 200.0], 1.0);
        assert_eq!(hears(&mut front, &told, |_| true), []);
        front.touch(1, Ended, [x, y], 1.0);
        assert!(matches!(hears(&mut front, &told, |heard| !heard.is_empty())[..], [Told::Row(_)]));

        let (mut front, _woken, told) = beside(true);
        for (last, is_held, goes_on) in [(Ended, false, true), (Ended, true, false), (Cancelled, false, false)] {
            front.touch(1, Started, [x, y], 1.0);
            front.touch(2, Started, [x, y + 100.0], 1.0);
            front.touch(3, Started, [x, y + 500.0], 1.0);
            front.touch(2, Moved, [x, y + 105.0], 1.0);
            assert!(front.pull.as_ref().is_none_or(|pull| pull.by() == [0.0; 3]), "not yet");
            for down in [150.0, 200.0] {
                front.touch(2, Moved, [x, y + down], 1.0);
                front.due(None);
            }
            if is_held {
                thread::sleep(Duration::from_millis(120));
            }
            front.touch(2, last, [x, y + 200.0], 1.0);
            front.touch(1, Moved, [x, y + 100.0], 1.0);
            front.touch(1, Ended, [x, y + 100.0], 1.0);
            front.touch(3, Ended, [x, y + 500.0], 1.0);
            let (by, speed) = ended(&hears(&mut front, &told, is_over));
            assert!(by[..2] == [0.0; 2] && (by[2] - 1.0).abs() < 1e-3, "{by:?}");
            assert_eq!((speed[2] > 0.0, speed[2] == 0.0), (goes_on, !goes_on), "{speed:?}");
        }
        // Two that only tap press both, in the order that they were put down in, whichever is lifted first.
        for lifted in [[1, 2], [2, 1]] {
            for (id, down) in [(1, 0.0), (2, 100.0)] {
                front.touch(id, Started, [x, y + down], 1.0);
            }
            for id in lifted {
                front.touch(id, Ended, [x, y + if id == 1 { 0.0 } else { 100.0 }], 1.0);
            }
            let heard = hears(&mut front, &told, |heard| heard.len() > 1);
            assert!(matches!(heard[..], [Told::Row(one), Told::Row(other)] if one < other), "{heard:?}");
        }
        // The world rests as long as either of two is on it, and no longer than those: a third is on the list.
        let [x, y] = IN_WORLD;
        for (id, at) in [(1, [x, y]), (2, [x, y + 100.0]), (3, ON_LIST)] {
            front.touch(id, Started, at, 1.0);
        }
        front.touch(1, Cancelled, [x, y], 1.0);
        assert_eq!(hears(&mut front, &told, is_there), [RESTS]);
        front.touch(2, Cancelled, [x, y + 100.0], 1.0);
        assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0; 3], [0.0; 3]));
        front.touch(3, Cancelled, ON_LIST, 1.0);
        assert_eq!(hears(&mut front, &told, |_| true), []);
    }

    /// A finger, or the button, pulls the world along from where no panel is, over a list too, and turns no ring, nor
    /// is it a press. While one stays where it was put down the app hears that it is there, and of no way: it may be
    /// to press. A second finger goes on with the pull.
    #[test]
    fn a_finger_pulls_the_world_along() {
        use TouchPhase::*;
        let [x, y] = IN_WORLD;
        let (mut front, _woken, told) = beside(true);
        let by = [600.0, -200.0, 0.0].map(|by| by * front.look.angle());
        let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|n| (a[n] - b[n]).abs() < 1e-3);
        let look = front.look;
        for is_button in [true, false] {
            let moves = |front: &mut Front, phase, right, down| {
                let at = [x + right, y + down];
                match phase {
                    _ if !is_button => front.touch(1, phase, at, 1.0),
                    Started => {
                        front.point(Some(at));
                        front.press();
                    }
                    Moved => front.point(Some(at)),
                    _ => front.release(),
                }
                front.due(None);
            };
            moves(&mut front, Started, 0.0, 0.0);
            moves(&mut front, Moved, 5.0, 0.0);
            assert_eq!(hears(&mut front, &told, is_there), [RESTS]);
            moves(&mut front, Ended, 5.0, 0.0);
            assert_eq!(ended(&hears(&mut front, &told, is_over)), ([0.0; 3], [0.0; 3]));
            moves(&mut front, Started, 0.0, 0.0);
            for part in 1..=8 {
                moves(&mut front, Moved, 75.0 * part as f32, 25.0 * part as f32);
                assert_eq!((front.pointer, front.look == look), (None, true));
            }
            // The other button ends nothing of this one's.
            front.grab();
            front.ungrab();
            moves(&mut front, Ended, 600.0, 200.0);
            assert_eq!(front.pointer, front.mouse);
            assert_eq!(front.mouse, is_button.then_some([x + 600.0, y + 200.0]));
            front.point(None);
            let (went, speed) = ended(&hears(&mut front, &told, is_over));
            assert!(near(went, by) && speed[0] > 0.0 && speed[1] < 0.0, "{went:?} {speed:?}");
        }
        // The button is let go of out of the window.
        front.point(Some([x, y]));
        front.press();
        front.point(Some([x + 600.0, y + 200.0]));
        front.point(None);
        front.release();
        assert!(near(ended(&hears(&mut front, &told, is_over)).0, by) && front.pointer.is_none());
        front.touch(1, Started, [x, y], 1.0);
        front.touch(1, Moved, [x + 600.0, y + 200.0], 1.0);
        front.touch(2, Started, [x + 600.0, y + 300.0], 1.0);
        front.touch(2, Moved, [x + 600.0, y + 400.0], 1.0);
        front.touch(1, Cancelled, [x + 600.0, y + 200.0], 1.0);
        front.touch(2, Cancelled, [x + 600.0, y + 400.0], 1.0);
        let (went, speed) = ended(&hears(&mut front, &told, is_over));
        assert!(near(went, [by[0], by[1], 1.0]) && speed == [0.0; 3], "{went:?} {speed:?}");
        // From a list it is that which moves.
        front.touch(1, Started, ON_LIST, 1.0);
        front.touch(1, Moved, IN_WORLD, 1.0);
        front.touch(1, Ended, IN_WORLD, 1.0);
        assert_eq!(hears(&mut front, &told, |_| true), []);
        // And the ring turns where the app doesn't ask.
        let (mut front, _woken, told) = beside(false);
        front.touch(1, Started, [x, y], 1.0);
        front.touch(1, Moved, [x + 600.0, y + 200.0], 1.0);
        assert!(front.look != look);
        assert_eq!(hears(&mut front, &told, |_| true), []);
    }

    /// An app that says the same all along, with a world or without, as it was told last.
    struct Outside(Receiver<bool>, bool);

    impl App for Outside {
        type Message = ();

        fn view(&self, _context: &ViewContext) -> s4_rui::View<()> {
            let page = view::column().text("a garden");
            s4_rui::View::new(if self.1 { page.child(world().unwrap()) } else { page })
        }

        fn update(&mut self, _look: (), _cx: &mut Cx<()>) {
            self.1 = self.0.try_iter().last().unwrap_or(self.1);
        }

        fn subscriptions(&self) -> Subscriptions<()> {
            Subscriptions::new().timer("look", 1, |_| ())
        }
    }

    /// A world comes and goes with a frame as its app says, though all else shows as before, and goes
    /// with the app.
    #[test]
    fn a_world_is_drawn_as_it_comes_and_goes() {
        let (wake, woken) = channel();
        let mut front = Front::new(SIZE, false, move || _ = wake.send(()), Empty);
        let (shell, view) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        front.connect("garden", shell, May { have_world: true, ..May::default() });
        let (tell, told) = channel();
        let mut server = Some(Server::new(view, Outside(told, false)).unwrap());
        let mut drawn = false;
        // As the window draws: only what is due, and after it was woken.
        let mut comes = |server: &mut Option<Server>, is| {
            let deadline = Instant::now() + SOON;
            while drawn != is {
                assert!(Instant::now() < deadline, "{is}");
                if let Some(server) = server {
                    assert!(server.turn().unwrap().is_continue());
                }
                if woken.recv_timeout(Duration::from_millis(1)).is_err() {
                    continue;
                }
                while let Some(at) = front.due(None) {
                    thread::sleep(at.saturating_duration_since(Instant::now()));
                    let shown = front.frame(|_, world| {
                        drawn = world.is_some();
                        Ok(true)
                    });
                    shown.unwrap();
                }
            }
        };
        for is in [true, false, true] {
            tell.send(is).unwrap();
            comes(&mut server, is);
        }
        server = None;
        comes(&mut server, false);
    }

    /// Two halves of a page, which tells each share that the first is given.
    struct Halves(Sender<f64>);

    impl App for Halves {
        type Message = f64;

        fn view(&self, _context: &ViewContext) -> s4_rui::View<f64> {
            let [beds, notes] = ["Beds", "Notes"].map(view::text);
            s4_rui::View::new(view::splitter(beds, notes, 0.5, 0.1, |ratio| ratio).build())
        }

        fn update(&mut self, ratio: f64, _cx: &mut Cx<f64>) {
            let _ = self.0.send(ratio);
        }
    }

    /// A click on a splitter's grip takes the line, which goes with the pointer; a click beside the panel puts
    /// it back, and one on the panel sets it: so the app is told only of the second.
    #[test]
    fn a_click_beside_the_panel_puts_a_line_back() {
        let (tell, told) = channel();
        let (mut front, woken) = with_app(Halves(tell));
        let [middle, side] = [640.0, 896.0].map(|x| [x, VIEWPORT.pixel_height as f32 / 2.0]);
        for sets in [false, true] {
            click(&mut front, SIZE, 0, middle);
            front.point(Some(seen(&front.look, SIZE, 0, VIEWPORT, side)));
            rest(&mut front, &woken);
            if !sets {
                front.point(Some([2.0; 2]));
                front.press();
                front.release();
                rest(&mut front, &woken);
            }
            click(&mut front, SIZE, 0, side);
            let share = told.recv_timeout(if sets { SOON } else { QUIET }).ok();
            assert_eq!(share.map(|share| (share * 100.0).round()), sets.then_some(70.0));
        }
    }

    /// Says a text as it starts, and again if that is cut.
    struct Greets;

    impl App for Greets {
        type Message = speaker::Said;

        fn view(&self, _: &ViewContext) -> s4_rui::View<speaker::Said> {
            s4_rui::View::new(view::text("Good morning"))
        }

        fn start(&mut self, cx: &mut Cx<speaker::Said>) {
            self.update(speaker::Said::Cut, cx);
        }

        fn update(&mut self, said: speaker::Said, cx: &mut Cx<speaker::Said>) {
            if said == speaker::Said::Cut {
                cx.effect(s4_conduit::say("Good morning", s4_conduit::Voice::Calm, |said| said).unwrap());
            }
        }
    }

    /// An app speaks as its panel has the keys, wherever the pointer is: until a press, on nothing too, or until
    /// another has the keys.
    #[test]
    fn an_app_speaks_while_it_is_faced() {
        let (mut front, woken, _apps, _) = rows(["other"], WIDE);
        let (shell, mouth) = speaker::ShellEnd::pair().unwrap();
        front.connect("speaker", rustix::io::dup(&shell).unwrap(), May::default());
        let (shell, view) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        front.connect("greets", shell, May { speak: true, ..May::default() });
        // Until the window is gone.
        thread::spawn(move || {
            let mut server = Server::new(view, Greets).unwrap();
            while server.turn().is_ok_and(|turn| turn.is_continue()) {
                thread::sleep(Duration::from_millis(1));
            }
        });
        front.focused(true);
        rest(&mut front, &woken);
        let greets = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        let points = |front: &mut Front, panel| {
            front.point(Some(seen(&front.look, WIDE, panel, VIEWPORT, row(1.0))));
            assert_eq!(front.pointed().map(|(panel, _)| panel), Some(panel));
            rest(front, &woken);
        };
        points(&mut front, greets);
        assert_eq!(mouth.try_recv().unwrap(), None);
        front.look.panel = greets;
        front.due(None);
        let ToSpeaker::Say { id, .. } = mouth.recv().unwrap() else { panic!("nothing is said") };
        front.point(None);
        front.press();
        front.release();
        assert_eq!(mouth.recv().unwrap(), ToSpeaker::Stop);
        mouth.send(&FromSpeaker::Said { id, said: speaker::Said::Cut }).unwrap();
        assert!(matches!(mouth.recv().unwrap(), ToSpeaker::Say { .. }));
        points(&mut front, 0);
        assert_eq!(mouth.try_recv().unwrap(), None);
        front.look.panel = 0;
        front.due(None);
        assert_eq!(mouth.recv().unwrap(), ToSpeaker::Stop);
    }

    /// With no app, that is drawn once.
    #[test]
    fn a_window_with_no_app_rests() {
        let mut front = Front::new(SIZE, false, || (), Empty);
        front.frame(|_, _| Ok(true)).unwrap();
        assert_eq!(front.due(None), None);
    }

    /// A press of `key`.
    fn press(front: &mut Front, key: Key) {
        front.typed(Typed::Key { key, repeat: false });
    }

    /// A window that is not in front yet, with an app whose field has the focus, and the process that
    /// hears; and what ends with them.
    fn with_voice() -> (Front, Receiver<()>, Apps, VoiceEnd) {
        let (mut front, woken, apps, _) = rows(["notes"], SIZE);
        let (shell, ear) = ShellEnd::pair().unwrap();
        front.connect("voice", rustix::io::dup(&shell).unwrap(), May::default());
        turn_to(&mut front, &woken, SIZE, 0, 9.0);
        press(&mut front, Key::Tab);
        (front, woken, apps, ear)
    }

    /// The window shows the marker as the user is heard, and what is said of a dictation for as long as
    /// that is to be read, though the app shows nothing new.
    #[test]
    fn the_marker_comes_and_goes_in_a_window_at_rest() {
        let (mut front, woken, _apps, ear) = with_voice();
        front.focused(true);
        let ToVoice::Listen { id, .. } = ear.recv().unwrap() else { panic!() };
        let shows = |front: &mut Front, marker| {
            until(front, &woken, |front| front.drawn.as_ref().unwrap().marker == Some(marker));
        };
        shows(&mut front, Marker::Opens);
        ear.send(&FromVoice { id, heard: Heard::Level(90) }).unwrap();
        shows(&mut front, Marker::Listens { language: Language::ENGLISH, level: 80, hint: true });
        front.typed(Typed::speak(false));
        assert!(matches!(ear.recv(), Ok(ToVoice::Finish { .. })));
        ear.send(&FromVoice { id, heard: Heard::Closed }).unwrap();
        shows(&mut front, Marker::Writes { then: false });
        front.typed(Typed::speak(false));
        shows(&mut front, Marker::Writes { then: true });
        ear.send(&FromVoice { id, heard: Heard::Ended(Ok(())) }).unwrap();
        let ToVoice::Listen { id, .. } = ear.recv().unwrap() else { panic!() };
        shows(&mut front, Marker::Opens);
        ear.send(&FromVoice { id, heard: Heard::Ended(Err(Stopped::NoMicrophone)) }).unwrap();
        woken.recv_timeout(SOON).unwrap();
        let mut shown = Vec::new();
        while let Some(at) = front.due(None) {
            thread::sleep(at.saturating_duration_since(Instant::now()));
            front.frame(|_, _| Ok(true)).unwrap();
            shown.push(front.drawn.as_ref().unwrap().marker);
        }
        shown.dedup();
        assert_eq!(shown, [Some(Marker::Says(Why::NoMicrophone)), None]);
    }

    /// The user is heard only in a window that is in front and in sight: the field that they picked listens as
    /// it comes there, and no longer than it is.
    #[test]
    fn a_window_left_hears_nothing() {
        let (mut front, woken, _apps, ear) = with_voice();
        let is_not_heard = |front: &mut Front| {
            press(front, Key::Copy);
            rest(front, &woken);
            assert!(matches!(ear.try_recv(), Ok(None)));
        };
        is_not_heard(&mut front);
        // Shown again it is not in front by that, nor is it shown as it comes in front.
        front.hidden(true);
        front.hidden(false);
        is_not_heard(&mut front);
        front.hidden(true);
        front.focused(true);
        is_not_heard(&mut front);
        front.hidden(false);
        let leaves: [fn(&mut Front, bool); 2] = [|front, left| front.focused(!left), Front::hidden];
        for leave in leaves {
            let Ok(ToVoice::Listen { id, .. }) = ear.recv() else { panic!() };
            leave(&mut front, true);
            assert!(matches!(ear.try_recv(), Ok(Some(ToVoice::Finish { .. }))));
            ear.send(&FromVoice { id, heard: Heard::Ended(Ok(())) }).unwrap();
            leave(&mut front, false);
        }
    }

    /// Which of the apps the user faces `now`.
    fn faced(front: &Front, now: Instant) -> Vec<&'static str> {
        ["one", "two", "three"].into_iter().filter(|app| front.faces(app, now)).collect()
    }

    /// The user faces the app they last turned to, though another is in sight, while the window is
    /// in front; and none once a line is in the apps' place.
    #[test]
    fn the_app_turned_to_is_faced() {
        let (mut front, _, _apps, _) = rows(["one", "two"], WIDE);
        let beside = (1..PANELS).find(|&panel| front.open[panel].is_some()).unwrap();
        let now = Instant::now();
        assert!(faced(&front, now).is_empty(), "another window is in front");
        front.focused(true);
        assert_eq!(faced(&front, now), ["one"]);
        click(&mut front, WIDE, beside, row(1.0));
        assert_eq!(faced(&front, now), ["two"]);
        front.focused(false);
        assert!(faced(&front, now).is_empty());
        front.focused(true);
        front.say("one stopped");
        assert!(faced(&front, now).is_empty());
    }

    /// The apps that the user pulls past are not faced, only the one where they let go.
    #[test]
    fn an_app_passed_by_is_not_faced() {
        let (mut front, _, _apps, _) = rows(["one", "two", "three"], WIDE);
        front.focused(true);
        front.point(Some([0.0, 400.0]));
        front.grab();
        let mut passed = Vec::new();
        for x in 1..=125 {
            front.point(Some([20.0 * x as f32, 400.0]));
            passed.push(front.look.panel);
            assert!(faced(&front, Instant::now()).is_empty(), "{x}");
        }
        passed.dedup();
        assert_eq!(passed.len(), 3);
        front.release();
        assert_eq!(faced(&front, Instant::now()), ["three"]);
        draw(&mut front);

        // By a swipe, until it is over, which the window is woken for however short it was.
        for by in [-1000.0, 0.01] {
            let start = Instant::now();
            front.swipe([by, 0.0]);
            assert!(faced(&front, start + HELD / 2).is_empty());
            draw(&mut front);
            assert!(start.elapsed() >= HELD);
            assert_eq!(faced(&front, Instant::now()), ["two"]);
        }
    }

    /// What is said takes the place of all views, which are used no more, and is drawn once.
    #[test]
    fn what_is_said_shows_alone() {
        let (mut front, woken, _apps, [pressed, _]) = rows(["one", "two"], WIDE);
        rest(&mut front, &woken);
        front.say("one stopped");
        assert_eq!(draw(&mut front), 1);
        click(&mut front, WIDE, 0, row(1.0));
        assert!(pressed.recv_timeout(QUIET).is_err());
        assert_eq!(front.open.iter().flatten().count(), 1);
    }

    /// What moves by itself is drawn on and on, though its app changes nothing.
    #[test]
    fn a_spinner_turns() {
        let (mut front, woken, _apps, _) = rows(["rows"], SIZE);
        click(&mut front, SIZE, 0, row(0.0));
        // In a row, far more than a change brings.
        let mut frames = 0;
        while frames < 20 {
            front.frame(|_, _| Ok(true)).unwrap();
            frames += 1;
            if front.due(None).is_none() {
                woken.recv_timeout(SOON).expect("it turns");
                frames = 0;
            }
        }
    }

    /// What goes over to its place is drawn on the way, and no more once it is there.
    #[test]
    fn a_knob_goes_over_and_rests() {
        let (mut front, woken, _apps, [pressed]) = rows(["rows"], SIZE);
        turn_to(&mut front, &woken, SIZE, 0, 3.0);
        assert_eq!(pressed.recv_timeout(SOON), Ok(3));
        press(&mut front, Key::Tab);
        // Again if the machine was too busy to draw it on its way.
        let goes = (0..10).any(|_| {
            press(&mut front, Key::Space);
            assert_eq!(pressed.recv_timeout(SOON), Ok(3));
            rest(&mut front, &woken) > 10
        });
        assert!(goes);
    }

    /// A view too busy to be told of the pointer is told a little later, though nothing wakes
    /// the window meanwhile.
    #[test]
    fn a_busy_view_is_told_later() {
        let busy = Arc::new(Mutex::new(()));
        let (held, gate) = (busy.lock().unwrap(), busy.clone());
        let mut front = Front::new(SIZE, false, move || drop(gate.lock()), Empty);
        // No app is at the other end, of which the view's thread is to tell the window: it is
        // kept there, and takes nothing it is given.
        let (view, _) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        front.connect("gone", view, May::default());
        let start = Instant::now();
        let mut points = [600.0, 640.0].into_iter().cycle();
        let mut moved = |front: &mut Front| {
            front.point(points.next().map(|x| [x, 400.0]));
            front.due(None).inspect(|_| front.frame(|_, _| Ok(true)).unwrap())
        };
        while moved(&mut front).is_none_or(|at| at <= Instant::now()) {
            assert!(start.elapsed() < SOON);
        }
        drop(held);
        draw(&mut front);
    }

    /// A swipe sideways holds the ring where it is for a while.
    #[test]
    fn a_swipe_holds_the_ring() {
        let (mut front, _, _apps, _) = rows(["rows"], SIZE);
        let start = Instant::now();
        front.swipe([300.0, 0.0]);
        front.frame(|_, _| Ok(true)).unwrap();
        assert!(front.due(None) >= Some(start + HELD));
        draw(&mut front);
        assert!(front.look.rests());
    }

    /// The pointer beside the panels pulls the ring round, and on a panel does not. Let go of,
    /// it comes back to the one that shows, and rests.
    #[test]
    fn a_drag_pulls_the_ring() {
        let (mut front, _, _apps, _) = rows(["rows"], SIZE);
        let ahead = |front: &Front| front.look.orientation().rotate([0.0, 0.0, -1.0])[2];
        for (from, pulls) in [([640.0, 400.0], false), ([2.0, 2.0], true)] {
            front.point(Some(from));
            front.press();
            front.point(Some([from[0] + 300.0, from[1]]));
            draw(&mut front);
            assert_eq!(ahead(&front) > -0.9999, pulls, "{from:?}");
            front.release();
        }
        assert!(draw(&mut front) > 10, "a step at a time, though it had rested");
        assert!(ahead(&front) < -0.9999);
    }
}
