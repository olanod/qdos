//! The world gives way to the panels: by how long the GPU took for the frames, and which came late, the
//! watch says what of the world the next ones leave out.

use std::{collections::VecDeque, mem, time::Duration};

use s4_conduit::s4_protocol::NodeId;

/// How long the GPU may take for a frame that comes in time: a sixtieth of a second, less some 3 ms from a vblank until
/// the frame after it is submitted.
const BOUND: Duration = Duration::from_micros(13_500);
/// The most that nine in ten may take, a step taken back, for it to be taken back: as close to the bound as frames
/// differ from each other. If that fails, the wait that doubles keeps it seldom.
const ROOM: Duration = Duration::from_micros(13_200);
/// How much longer both may be before the first step that one sees: at rest, as one reads, frames of 14.1 ms came in time
/// on the A733 too. Where they don't, the late ones say so.
const READS: Duration = Duration::from_micros(500);
/// What it takes the A733's GPU at most to draw things sharp: 0.6 to 2.6 ms. If more was saved, a load ended just then.
const SHARP: Duration = Duration::from_micros(2600);
/// It is too much if so many of the last frames are over the bound, of this many. One alone isn't.
const OVER: usize = 4;
const LAST: usize = 8;
/// It is too much too if so many frames came late within this time: the GPU has less than the bound if the
/// frames take their thread longer.
const LATE: (usize, Duration) = (3, Duration::from_secs(1));
/// The same before the first step that one sees, as mostly it is over by then: more frames, but in so long that a few late
/// ones again and again are too much too.
const OFTEN: (usize, Duration) = (6, WAIT);
/// A frame is late if it shows so long after the last: a sixtieth of a second, and half of one.
const APART: Duration = Duration::from_millis(25);
/// How long what one reads in the world stays soft after a field closed: the next may open at once.
const TYPED: Duration = Duration::from_secs(1);
/// It isn't the world that made it late if the GPU took no longer than this for it.
const LIGHT: Duration = Duration::from_millis(10);
/// How long there must be room; at first, how long after a step one can be taken back; and how long the world may fly
/// without a step being taken.
const WAIT: Duration = Duration::from_secs(5);
/// The longest that this wait becomes: for how soft the world is, and for what is missing in it. It doubles each time that
/// a step has to be taken so soon after one was taken back. Detail and shades wait for sharpness, and so may as long as it.
const LONGEST: [Duration; 2] = [Duration::from_secs(300), Duration::from_secs(30)];
/// How long what a missing thing saved is held to be so, as a load may have ended just after it went; and if it had to go
/// again so soon after it came back, by the least of all times. Then it is tried without.
const BELIEVED: [Duration; 2] = [Duration::from_secs(30), Duration::from_secs(60)];

/// What the world leaves out in one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// High detail, but for that of what is never left out.
    Detail,
    Shades,
    /// That what shows a view or a picture is sharper than the others: one may be reading there.
    Sharp,
    /// The thing of this node.
    Thing(NodeId),
}

impl Step {
    fn is_thing(self) -> bool {
        matches!(self, Step::Thing(_))
    }
}

/// How a world can give way now.
#[derive(Default)]
pub struct Gives {
    /// The steps that leave something out, in the order that they are to be taken, also those that are taken.
    pub steps: Vec<Step>,
    /// The things that no step leaves out.
    pub kept: Vec<NodeId>,
    /// Whether it is on its way to elsewhere by itself.
    pub flies: bool,
}

/// A step that is taken: when, whether so soon after it was taken back, and what it saved, if that is known.
struct Left {
    step: Step,
    at: Duration,
    again: bool,
    saved: Option<Duration>,
}

/// What the world leaves out: a step more as soon as it is too much, and less only once there is room for longer, so that
/// one doesn't see it go back and forth. What went last is back first: the things, all that there is room for by what
/// each saved, or else one of which that isn't known any more, to try; then sharpness; and detail and shades in the way
/// of the things, unless there is room for sharpness, which they would take. All goes on as the world is another, which it
/// may be ten times a second: what was left out stays so if the next has it too, and what is new in that is there. As a
/// panel closes, what went while it was open is back at once: it had room before.
///
/// While the user types nothing is sharp from the first frame on: one reads the field then, and by the time that frames
/// took too long some would have come late. That is no step for want of room: things go as late as if all was still sharp,
/// so that the world changes no more than without it.
pub struct Watch {
    /// The steps taken, the last at the end.
    left: Vec<Left>,
    /// How long the last frames since the step took, but for the first, which may be from before it.
    last: VecDeque<Duration>,
    first: bool,
    /// When the last frame was shown, and those since the step that came late as the GPU took long.
    shown: Option<Duration>,
    late: VecDeque<Duration>,
    /// How long the longest of those before a step down took, until it is known of those after it.
    before: Option<Duration>,
    /// When the last step was taken, or whether some were taken back then; which these were last, until that has held for
    /// long; and how long the next have to wait.
    taken: Option<(Duration, bool)>,
    back: Vec<Left>,
    waits: [Duration; 2],
    /// When sharpness was last taken back, as others may have been since.
    sharp: Option<Duration>,
    room: Room,
    /// For each panel that is open, the steps that were taken as it opened, and the waits; and when the last two
    /// closed that had any go.
    open: Vec<(Vec<Step>, [Duration; 2])>,
    closed: [Option<Duration>; 2],
    /// When the user typed last, until `TYPED` after that.
    typed: Option<Duration>,
    /// Since when the world flies.
    flies: Option<Duration>,
}

/// Whether there is room for a step up, by all frames since a time.
#[derive(Default)]
struct Room {
    since: Option<Duration>,
    frames: usize,
    /// How long those took of which that is known.
    took: Vec<Duration>,
}

impl Watch {
    pub fn new() -> Watch {
        Watch {
            left: Vec::new(),
            last: VecDeque::with_capacity(LAST),
            first: true,
            shown: None,
            late: VecDeque::with_capacity(OFTEN.0),
            before: None,
            taken: None,
            back: Vec::new(),
            waits: [WAIT; 2],
            sharp: None,
            room: Room::default(),
            open: Vec::new(),
            closed: [None; 2],
            typed: None,
            flies: None,
        }
    }

    /// What the next frame leaves out, in the order that the steps were taken, but sharpness first while the user
    /// types. Some may be of the last worlds.
    pub fn left(&self) -> Vec<Step> {
        let typed = self.typed.map(|_| Step::Sharp);
        typed.into_iter().chain(self.left.iter().map(|left| left.step).filter(|&step| Some(step) != typed)).collect()
    }

    /// Told, before each frame at `now`, whether the user `types`, which is as long as a field is open on any panel:
    /// whether that begins or ends.
    pub fn types(&mut self, now: Duration, types: bool) -> bool {
        let typed = self.typed;
        self.typed = if types { Some(now) } else { typed.filter(|&last| now.saturating_sub(last) < TYPED) };
        let changes = self.typed.is_some() != typed.is_some();
        if changes {
            self.begins();
        }
        changes
    }

    /// Told, before each frame at `now`, how many panels are `open`. The third that closes within ten
    /// seconds may be opening and closing by itself: what went then waits for room, so that one doesn't see it go back and
    /// forth.
    pub fn opens(&mut self, now: Duration, open: usize) {
        if self.open.len() < open {
            // Without what goes only while the user types.
            self.open.resize(open, (self.left.iter().map(|left| left.step).collect(), self.waits));
        }
        let Some((left, waits)) = self.open.drain(open..).next() else { return };
        let stays = |now: &Left| left.contains(&now.step);
        if self.left.iter().all(stays) {
            return;
        }
        self.waits = waits;
        let [before, last] = self.closed;
        self.closed = [last, Some(now)];
        if before.is_none_or(|before| now.saturating_sub(before) >= 2 * WAIT) {
            self.left.retain(stays);
            self.takes(now, false);
        }
    }

    /// Told, at `now`, as the last frame shows, how long the GPU `took` for it, if that is known, and how the world
    /// `gives` way now. If it takes a step then, or some back, it says how long they took, and of what bound: for one
    /// down the longest `OVER` of the last on average, else nine in ten of those of the last `WAIT` at the most.
    pub fn frame(&mut self, now: Duration, took: Option<Duration>, gives: &Gives) -> Option<[Duration; 2]> {
        let apart = self.shown.replace(now).map(|last| now.saturating_sub(last));
        let taken = self.left.len();
        self.left.retain(|left| !matches!(left.step, Step::Thing(node) if gives.kept.contains(&node)));
        if self.left.len() < taken {
            self.before = None;
        }
        // On its way it is as heavy as what it comes by. One that goes on and on is heavy itself.
        if !gives.flies {
            self.flies = None;
        } else if now.saturating_sub(*self.flies.get_or_insert(now)) < WAIT {
            self.begins();
            return None;
        }
        if mem::take(&mut self.first) {
            return None;
        }
        let (since, up) = self.taken.map_or((Duration::MAX, false), |(at, up)| (now.saturating_sub(at), up));
        // A step up that held for so long doesn't prove any more that the next one will fail.
        if up && since >= LONGEST[1] {
            self.waits[1] = WAIT;
            self.back.clear();
        }
        self.room.frames += 1;
        if let Some(took) = took {
            if self.last.len() == LAST {
                self.last.pop_front();
            }
            self.last.push_back(took);
            self.room.took.push(took);
        }
        // Of the longest alone, as the others may be from before what is too much came.
        let mut longest: Vec<_> = self.last.iter().copied().collect();
        longest.sort_by(|a, b| b.cmp(a));
        longest.truncate(OVER);
        let gone = self.left();
        let steps = gives.steps.iter().copied().filter(|step| !gone.contains(step));
        // Of the things first what came back too soon.
        let next = steps.min_by_key(|step| step.is_thing().then(|| self.back.iter().all(|left| left.step != *step)));
        // One doesn't see detail and shades go, but what one may be reading, and a thing if none is missing yet.
        let sees = |step| matches!(step, Step::Sharp | Step::Thing(_));
        let is_first =
            next == Some(Step::Sharp) || next.is_some_and(sees) && !self.left.iter().any(|left| sees(left.step));
        let (bound, (late, within)) = if is_first { (BOUND + READS, OFTEN) } else { (BOUND, LATE) };
        // The newest too, as the others may be of another world.
        let over = longest.len() == OVER && longest.iter().chain(self.last.back()).all(|&took| took > bound);
        let is_late = apart > Some(APART) && took > Some(LIGHT);
        if is_late {
            self.late.push_back(now);
        }
        while self.late.front().is_some_and(|&first| now.saturating_sub(first) > within) {
            self.late.pop_front();
        }
        let too_much = over || is_late && self.late.len() >= late;
        let mean = longest.iter().sum::<Duration>() / longest.len().max(1) as u32;
        if (too_much || self.last.len() == LAST)
            && let Some(before) = self.before.take()
            && let Some(left) = self.left.last_mut()
        {
            let saved = before.saturating_sub(mean);
            left.saved = Some(left.saved.map_or(saved, |last| last.min(saved)));
        }
        if too_much && let Some(step) = next {
            if step == Step::Sharp {
                let held = self.sharp.is_none_or(|at| now.saturating_sub(at) >= LONGEST[0]);
                self.waits[0] = if held { WAIT } else { (2 * self.waits[0]).min(LONGEST[0]) };
            } else if up && !self.back.is_empty() {
                self.waits[1] = (2 * self.waits[1]).min(LONGEST[1]);
            }
            let last = self.back.iter().find(|left| left.step == step);
            self.left.push(Left { step, at: now, again: last.is_some(), saved: last.and_then(|left| left.saved) });
            self.takes(now, false);
            // Late frames were too much whatever they took: as if that were the bound, so that it goes up only with
            // more room.
            self.before = Some(mean.max(BOUND));
            return Some([mean, bound]);
        }
        let begun = *self.room.since.get_or_insert(now);
        if now.saturating_sub(begun) < WAIT {
            return None;
        }
        let Room { frames, mut took, .. } = mem::take(&mut self.room);
        if 2 * took.len() < frames {
            return None;
        }
        took.sort();
        let most = took[took.len() - 1 - took.len() / 10];
        let mut room = ROOM.checked_sub(most)?;
        // Sharpness is back once the user is done: what comes back until then leaves room for it.
        if self.typed.is_some() && gives.steps.contains(&Step::Sharp) {
            room = room.checked_sub(SHARP)?;
        }
        let sharp = self.left.iter().find(|left| left.step == Step::Sharp).filter(|_| self.typed.is_none());
        // It is tried once without: a load that ended just as it went looks as if sharpness had saved all of that.
        let fits = |left: &&Left| left.saved.map_or(SHARP, |saved| saved.min(SHARP)) <= room + READS;
        let sharp = sharp.filter(|left| !left.again || fits(left));
        // Where nothing is sharp nothing waits for that.
        let sharp_waits = sharp.is_some() && gives.steps.contains(&Step::Sharp);
        let missing = self.left.iter().filter(|left| match left.step {
            Step::Thing(_) => true,
            Step::Sharp => false,
            Step::Detail | Step::Shades => !sharp_waits,
        });
        // What this world doesn't have comes after what one misses in it.
        let (here, gone): (Vec<_>, Vec<_>) = missing.partition(|left| gives.steps.contains(&left.step));
        let mut back = Vec::new();
        if since >= self.waits[1] {
            for left in here.iter().rev().chain(gone.iter().rev()) {
                if let Some(rest) = left.saved.and_then(|saved| room.checked_sub(saved)) {
                    room = rest;
                    back.push(left.step);
                }
            }
            let unknown = |left: &&&Left| {
                left.saved.is_none() || now.saturating_sub(left.at) >= BELIEVED[usize::from(left.again)]
            };
            if back.is_empty() {
                back.extend(here.iter().chain(&gone).find(unknown).map(|left| left.step));
            }
        }
        if back.is_empty() && since >= self.waits[0] && here.is_empty() {
            back.extend(sharp.map(|left| left.step));
        }
        if back.is_empty() {
            return None;
        }
        self.back = self.left.extract_if(.., |left| back.contains(&left.step)).collect();
        if back.contains(&Step::Sharp) {
            self.sharp = Some(now);
        }
        self.takes(now, true);
        Some([most, BOUND])
    }

    /// A step is taken, or some `back`.
    fn takes(&mut self, now: Duration, back: bool) {
        self.taken = Some((now, back));
        self.begins();
    }

    /// What the frames until now took says nothing of those after.
    fn begins(&mut self) {
        self.last.clear();
        self.late.clear();
        self.first = true;
        self.before = None;
        self.room = Room::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const FRAME: Duration = Duration::from_nanos(16_666_667);

    /// A watch, the time, and how the world gives way now.
    struct Row(Watch, Duration, Gives);

    impl Row {
        fn of(steps: Vec<Step>) -> Row {
            Row(Watch::new(), Duration::from_secs(1000), Gives { steps, ..Gives::default() })
        }

        /// Of a world of so many things.
        fn new(things: u64) -> Row {
            Row::of(all(things))
        }

        /// So many seconds of frames, each of which took `took` ms at the step it was drawn at: the steps
        /// taken, and after how many ms.
        fn goes(&mut self, seconds: f32, took: impl Fn(usize, usize) -> Option<f32>) -> Vec<(u128, usize)> {
            let (Row(watch, now, gives), mut steps) = (self, Vec::new());
            let (begun, mut drawn_at) = (*now, watch.left.len());
            for nth in 0..(60.0 * seconds) as usize {
                *now += FRAME;
                let took = took(nth, drawn_at).map(|ms| Duration::from_secs_f32(ms / 1000.0));
                // A frame is drawn before it is known how long the last one took.
                drawn_at = watch.left.len();
                if watch.frame(*now, took, gives).is_some() {
                    steps.push(((*now - begun).as_millis(), watch.left.len()));
                }
            }
            steps
        }
    }

    fn all(things: u64) -> Vec<Step> {
        (0..things).map(Step::Thing).collect()
    }

    /// The steps alone, and the times between them in seconds.
    fn apart(steps: &[(u128, usize)]) -> (Vec<usize>, Vec<u128>) {
        let times = steps.windows(2).map(|two| (two[1].0 - two[0].0) / 1000);
        (steps.iter().map(|step| step.1).collect(), times.collect())
    }

    /// What is too much at each frame goes down until it isn't, at once, and stays there. What comes in time, as at 13
    /// ms, is not too much.
    #[test]
    fn it_goes_down_to_where_the_panels_are_in_time() {
        assert_eq!(Row::new(5).goes(60.0, |_, _| Some(13.0)), []);
        assert_eq!(Row::new(5).goes(1.0, |_, step| Some([14.1, 13.0][step])).len(), 1);
        let mut row = Row::new(5);
        let steps = row.goes(29.0, |_, step| Some([20.0, 17.0, 14.0, 11.0, 9.0, 9.0][step]));
        assert_eq!(steps.iter().map(|step| step.1).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(steps[2].0 < 400, "{steps:?}");
        // Nor below its last step.
        assert_eq!(Row::new(2).goes(60.0, |_, _| Some(20.0)).len(), 2);
    }

    /// Three late frames within a second are too much though the GPU took less than the bound: it goes down until
    /// they are fewer. They don't count if the GPU took little, as then the world has no part in it. Where one sees the
    /// step go, it takes six in 5 s.
    #[test]
    fn late_frames_are_too_much_too() {
        // Of 10 s of frames, one of so many is late, but for a light world: how many steps it goes down, and after
        // how many ms at first.
        let goes = |every: u32, took: [f32; 3], step: Step| {
            let (mut watch, begun, mut first) = (Watch::new(), Duration::from_secs(1000), None);
            let (mut now, gives) = (begun, Gives { steps: vec![step, Step::Thing(1)], ..Gives::default() });
            for nth in 1..600 {
                let took = took[watch.left.len()];
                now += if nth % every == 0 && took > 9.0 { 2 * FRAME } else { FRAME };
                if watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives).is_some() {
                    first = first.or(Some((now - begun).as_millis()));
                }
            }
            (watch.left.len(), first)
        };
        for (step, least) in [(Step::Shades, 900), (Step::Thing(0), 2000)] {
            let (steps, first) = goes(20, [11.7, 10.8, 9.0], step);
            assert!(
                steps == 2 && first.is_some_and(|first| (least..least + 200).contains(&first)),
                "{steps}, {first:?}"
            );
            assert_eq!(goes(20, [9.9; 3], step), (0, None));
        }
        assert_eq!(goes(40, [11.7; 3], Step::Shades), (0, None));
        assert_eq!(goes(60, [11.7; 3], Step::Thing(0)), (0, None));
    }

    /// Short loads, at the seconds of a log of the A733 at which its world gave way: what one reads stays sharp, or the
    /// first thing there where nothing is sharp. How many frames were too long and by how much is assumed. With a step that
    /// makes no room, as the detail of a few plants was, it went and came back each time: nine changes in that log, which
    /// ended before the last came back, and ten here. No second step ever followed in the log, so the loads were short.
    #[test]
    fn short_loads_leave_what_one_reads_sharp() {
        // In one second three frames come late, and in another a third of them take too long.
        let (late, long) = ([5, 133], [15, 30, 90]);
        let changes = |steps: &[Step]| {
            let (mut watch, mut now, mut steps_taken) = (Watch::new(), Duration::from_secs(1000), 0);
            let gives = Gives { steps: steps.to_vec(), ..Gives::default() };
            for nth in 0..140 * 60 {
                let (second, frame) = (nth / 60, nth % 60);
                let is_late = late.contains(&second) && [0, 20, 40].contains(&frame);
                now += if is_late { 2 * FRAME } else { FRAME };
                let took = match long.contains(&second) {
                    true if frame < 20 => 13.9,
                    false if !late.contains(&second) => 11.9 + 0.5 * (nth as f32 / 7.0).sin(),
                    _ => 12.8,
                };
                steps_taken +=
                    usize::from(watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives).is_some());
            }
            steps_taken
        };
        assert_eq!([changes(&[Step::Sharp]), changes(&all(3)), changes(&[Step::Detail, Step::Sharp])], [0, 0, 10]);
    }

    /// A few frames that come late every 3 s, each time fewer than are too much at once, don't go on for long: of 36,000
    /// in 10 minutes some dozens. So it is where a thing is the first step that one sees.
    #[test]
    fn late_frames_again_and_again_are_too_much_too() {
        for (step, few) in [(Step::Sharp, 50), (Step::Thing(0), 70)] {
            for burst in 3..=5 {
                let (mut watch, mut now, mut late) = (Watch::new(), Duration::from_secs(1000), 0);
                let gives = Gives { steps: vec![step], ..Gives::default() };
                for nth in 0..10 * 60 * 60 {
                    let is_late = watch.left.is_empty() && nth % 180 < burst;
                    now += if is_late { 2 * FRAME } else { FRAME };
                    late += usize::from(is_late);
                    let took = if watch.left.is_empty() { 12.8 } else { 11.0 };
                    watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives);
                }
                assert!((1..=few).contains(&late), "{step:?}, {burst}: {late}");
            }
        }
    }

    /// Where frames come late though the GPU takes less than there must be room for, it goes up into that seldom: into
    /// sharpness each 5 minutes in the end, and with a thing each minute.
    #[test]
    fn it_does_not_go_back_to_late_frames() {
        for (step, times) in [(Step::Sharp, 10..=20), (Step::Thing(0), 30..=42)] {
            let (mut watch, mut now, mut steps) = (Watch::new(), Duration::from_secs(1000), 0);
            let gives = Gives { steps: vec![step], ..Gives::default() };
            for nth in 0..20 * 60 * 60 {
                let is_first = watch.left.is_empty();
                let took = if is_first { 10.6 } else { 10.1 };
                now += if is_first && nth % 15 == 0 { 2 * FRAME } else { FRAME };
                steps += usize::from(watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives).is_some());
            }
            assert!(times.contains(&steps), "{step:?}: {steps}");
        }
    }

    /// Single frames that take long change nothing, nor do three of eight.
    #[test]
    fn a_spike_changes_nothing() {
        let mut row = Row::new(5);
        assert_eq!(row.goes(60.0, |nth, _| Some(if nth % 8 < 3 { 40.0 } else { 8.0 })), []);
        assert_eq!(Row::new(5).goes(60.0, |nth, _| Some(if nth % 300 == 7 { 40.0 } else { 13.4 })), []);
    }

    /// What drew in time before a load came is taken back soon after that is gone, also if it is not far under the
    /// bound, and though some frames without it take longer than most: a thing as sharp as the panels, as the A733 draws
    /// it in two worlds.
    #[test]
    fn what_was_in_time_is_taken_back() {
        for (most, longer) in [([10.8, 8.9], [0.25, 0.25]), ([11.5, 9.2], [0.1, 0.7]), ([12.6, 10.3], [0.1, 0.3])] {
            let took = |nth: usize, step: usize, more: f32| {
                let differs = if nth % 500 == 499 {
                    1.0
                } else if nth.is_multiple_of(12) {
                    longer[step]
                } else {
                    0.0
                };
                Some(most[step] + differs + more)
            };
            let mut row = Row::of(vec![Step::Sharp]);
            assert_eq!(row.goes(20.0, |nth, step| took(nth, step, 0.0)), []);
            assert_eq!(row.goes(4.0, |nth, step| took(nth, step, 3.4)).len(), 1);
            let back = row.goes(600.0, |nth, step| took(nth, step, 0.0));
            assert!(back.len() == 1 && back[0].0 < 11_000, "{back:?}");
        }
    }

    /// What swings about the bound goes down, and seldom up again: sharpness once in 5 minutes in the end, and a thing once
    /// in half a minute.
    #[test]
    fn what_swings_about_the_bound_seldom_comes_back() {
        for (step, waits, times) in [(Step::Sharp, 300, 18), (Step::Thing(0), 30, 122)] {
            for about in [12.9, 13.1, 13.3] {
                let took = |nth: usize, step| Some(about + (nth as f32 / 40.0).sin() - [0.0, 1.0][step]);
                let (_, seconds) = apart(&Row::of(vec![step]).goes(3600.0, took));
                let mut stays = seconds.iter().step_by(2);
                assert!(stays.len() <= times, "{step:?}, {about}: {seconds:?}");
                assert!(stays.all(|&seconds| seconds >= 5), "{about}: {seconds:?}");
                let last = seconds.iter().step_by(2).skip(7).all(|&seconds| seconds >= waits);
                assert!(last, "{step:?}, {about}: {seconds:?}");
            }
        }
    }

    /// Sharpness is tried once without room for what it takes, as a load may have ended just as the step was taken. After that
    /// it comes back only with room, also in the next world: else it would be too much again.
    #[test]
    fn sharpness_comes_back_only_with_room_for_it() {
        for load in [0.0, 10.0] {
            let mut row = Row::of(vec![Step::Sharp]);
            assert_eq!(row.goes(6.0 / 60.0, |_, _| Some(14.2 + load)).len(), 1);
            assert_eq!(row.goes(20.0, |_, step| Some([14.2, 11.7][step])).len(), 2, "{load}");
            assert_eq!(row.goes(3600.0, |_, step| Some([14.2, 11.7][step])), [], "{load}");
            assert_eq!(row.goes(60.0, |_, step| Some([12.9, 10.4][step])).len(), 1, "{load}");
        }
    }

    /// What one may be reading is soft only once detail and shades weren't enough; and it is sharp again before those are
    /// back, which leave it the room, but in a world where nothing is sharp.
    #[test]
    fn what_one_reads_is_soft_last() {
        let steps = [Step::Detail, Step::Shades, Step::Sharp];
        for enough in 0..3 {
            let mut row = Row::of(steps.to_vec());
            row.goes(5.0, |_, step| Some(if step > enough { 13.0 } else { 14.2 }));
            assert_eq!(row.0.left(), steps[..=enough]);
        }
        // Without them all it takes 10.6, and with each so much more.
        let takes = |left: &[Step]| {
            let costs = [0.3, 0.6, 1.5];
            10.6 + steps.iter().zip(costs).filter(|(step, _)| !left.contains(step)).map(|(_, cost)| cost).sum::<f32>()
        };
        for (is_sharp, back) in [(true, Step::Sharp), (false, Step::Shades)] {
            let mut row = Row::of(steps.to_vec());
            row.goes(1.0, |_, _| Some(20.0));
            assert_eq!(row.0.left(), steps);
            if !is_sharp {
                row.2.steps.pop();
            }
            let mut first = None;
            for _ in 0..90 * 60 {
                let left = row.0.left();
                row.goes(1.01 / 60.0, |_, _| Some(takes(&left)));
                let now = row.0.left();
                first = first.or(left.into_iter().rfind(|step| !now.contains(step)));
            }
            assert_eq!(first, Some(back), "{is_sharp}");
        }
    }

    /// A card that one reads stays sharp with the menu open too, and is so again after a load, as long as it takes the A733:
    /// 13.2 ms, and 0.65 less if it is soft. That goes for the next card too, and for a load of a few frames.
    #[test]
    fn what_one_reads_is_sharp_again() {
        let mut row = Row::of(vec![Step::Sharp]);
        let takes = |more: f32| move |_, step: usize| Some([13.2, 12.55][step] + more);
        assert_eq!(row.goes(600.0, takes(0.6)), []);
        assert_eq!(row.goes(10.0, takes(1.0)).len(), 1);
        let back = row.goes(600.0, takes(0.0));
        assert!(back.len() == 1 && back[0].0 < 11_000, "{back:?}");
        for long in 5..=12 {
            let mut row = Row::of(vec![Step::Sharp]);
            for card in 0..2 {
                let steps = row.goes(45.0, |nth, step| takes(if nth < long { 3.0 } else { 0.0 })(nth, step));
                assert!(steps.len() == 2 && steps[1].0 < 11_000, "{long}, {card}: {steps:?}");
            }
        }
    }

    /// Detail and shades don't stay away if even that makes no room for sharpness.
    #[test]
    fn nothing_goes_in_vain() {
        let (steps, costs) = ([Step::Detail, Step::Shades, Step::Sharp], [0.3, 0.6, 2.6]);
        let mut row = Row::of(steps.to_vec());
        let mut goes = |seconds: usize| {
            for _ in 0..60 * seconds {
                let left = row.0.left();
                let here = steps.iter().zip(costs).filter(|(step, _)| !left.contains(step));
                let took = 11.8 + here.map(|(_, cost)| cost).sum::<f32>();
                row.goes(1.01 / 60.0, |_, _| Some(took));
            }
            row.0.left()
        };
        assert_eq!(goes(1), steps);
        assert_eq!(goes(30), [Step::Sharp]);
        assert_eq!(goes(1200), [Step::Sharp]);
    }

    /// Once what was too much is gone, all that is missing comes back at once as far as there is room by what it saved, and
    /// then sharpness.
    #[test]
    fn what_there_is_room_for_comes_back() {
        let mut row = Row::of([&[Step::Sharp], &all(3)[..]].concat());
        assert_eq!(row.goes(2.0, |_, step| Some([20.0, 18.0, 16.5, 15.0, 12.0][step])).len(), 4);
        let (steps, seconds) = apart(&row.goes(29.0, |_, step| Some([12.0, 10.0, 8.5, 7.0, 4.0][step])));
        assert_eq!((steps, seconds), (vec![1, 0], vec![5]));
    }

    /// Where it is too much for a second every 20, as one looks there, it doesn't come and go each time:
    /// the wait doubles, for sharpness up to 5 minutes. It is 5 s again once a step up has held for so long.
    #[test]
    fn a_failed_step_up_waits_twice_as_long() {
        let mut row = Row::of(vec![Step::Sharp]);
        let looks = |nth: usize, step: usize| Some([10.0, 7.0][step] + if nth % 1200 < 60 { 6.0 } else { 0.0 });
        let steps = row.goes(1500.0, looks);
        let waits: Vec<_> =
            steps.windows(2).filter(|two| two[1].1 == 0).map(|two| (two[1].0 - two[0].0) / 1000).collect();
        // And until the next 5 s without such a look.
        let least = [5, 10, 20, 40, 80, 160, 300, 300, 300];
        assert!(
            waits.len() == least.len()
                && waits.iter().zip(least).all(|(waits, least)| (least..least + 11).contains(waits)),
            "{waits:?}"
        );
        row.goes(700.0, |_, _| Some(8.0));
        let again = row.goes(30.0, looks);
        assert!(again[1].0 - again[0].0 < 11_000, "{again:?}");
    }

    /// So it is where detail and shades come back after it: a load every 36 s doesn't make it soft and sharp each time.
    #[test]
    fn sharpness_waits_longer_beside_others() {
        let costs = [(Step::Detail, 0.3), (Step::Shades, 0.6), (Step::Sharp, 2.1)];
        let mut row = Row::of(costs.map(|(step, _)| step).to_vec());
        let mut goes = 0;
        for nth in 0..60 * 60 * 60 {
            let left = row.0.left();
            let here = costs.iter().filter(|(step, _)| !left.contains(step)).map(|(_, cost)| cost).sum::<f32>();
            let load = if nth % (36 * 60) < 15 { 3.0 } else { 0.0 };
            row.goes(1.01 / 60.0, |_, _| Some(9.0 + here + load));
            goes += usize::from(row.0.left().contains(&Step::Sharp) && !left.contains(&Step::Sharp));
        }
        assert!((10..=17).contains(&goes), "{goes}");
    }

    /// Frames as the A733 takes for a card that one reads, beside so many panels that are `open` at each, with a `load` more: how
    /// often it gets soft, and in how many frames it is so with the panel closed.
    fn reads(row: &mut Row, frames: usize, open: impl Fn(usize) -> usize, load: impl Fn(usize) -> f32) -> [usize; 2] {
        let Row(watch, now, gives) = row;
        let is_soft = |watch: &Watch| watch.left().contains(&Step::Sharp);
        let (mut took, mut opened, mut counts) = (None, 0, [0; 2]);
        for nth in 0..frames {
            *now += FRAME;
            let (was_soft, count) = (is_soft(watch), open(nth));
            let open = count > 0;
            opened = if open { opened + 1 } else { 0 };
            watch.opens(*now, 1 + count);
            watch.frame(*now, took, gives);
            // While it opens it takes more.
            let panel = [0.0, 2.8, 1.35][usize::from(open) + usize::from(opened > 12)];
            let left = watch.left();
            let here = 0.015 * left.iter().filter(|step| step.is_thing()).count() as f32;
            let soft = if is_soft(watch) { 0.65 } else { 0.0 };
            took = Some(Duration::from_secs_f32((13.05 + panel + load(nth) - here - soft) / 1000.0));
            counts[0] += usize::from(is_soft(watch) && !was_soft);
            counts[1] += usize::from(is_soft(watch) && !open);
        }
        counts
    }

    fn card() -> Row {
        Row::of([vec![Step::Sharp], all(6)].concat())
    }

    /// Whoever opens a menu beside a card each minute, for an hour, finds the card sharp whenever that is closed; also if
    /// something in the menu opened and closed until then, or it opens twice in a row. More often in a row it takes a while,
    /// but no longer each time.
    #[test]
    fn a_menu_leaves_nothing_soft_behind() {
        assert_eq!(reads(&mut card(), 60 * 60 * 60, |nth| (nth / 60 % 60 >= 40).into(), |_| 0.0), [60, 0]);
        let busy = |nth| match nth / 60 % 60 {
            second @ 50.. => 1 + second % 2,
            second => usize::from(second >= 40),
        };
        assert_eq!(reads(&mut card(), 60 * 60 * 60, busy, |_| 0.0), [60, 0]);
        let twice = |nth| usize::from([40, 41, 44, 45].contains(&(nth / 60 % 60)));
        assert_eq!(reads(&mut card(), 60 * 60 * 60, twice, |_| 0.0), [120, 0]);
        let often = |nth| usize::from([32, 35, 38, 41].contains(&(nth / 60 % 60)));
        let [_, soft] = reads(&mut card(), 60 * 60 * 60, often, |_| 0.0);
        assert!(soft < 60 * 60 * 25, "{soft}");
    }

    /// While the user types nothing is sharp from the first frame on, however much room there is, and also between two fields:
    /// it is again a second after the last closed. What takes too long then goes as if nothing was missing yet.
    #[test]
    fn nothing_is_sharp_while_the_user_types() {
        let Row(mut watch, mut now, gives) = card();
        let mut goes = |seconds: f32, types, took: f32| {
            let frames = (0..(60.0 * seconds) as usize).map(|_| {
                now += FRAME;
                watch.types(now, types);
                watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives);
                watch.left()
            });
            let mut steps: Vec<_> = frames.collect();
            steps.dedup();
            steps
        };
        assert_eq!(goes(10.0, false, 13.3), [[]]);
        assert_eq!(goes(60.0, true, 9.0), [[Step::Sharp]]);
        assert_eq!(goes(0.9, false, 9.0), [[Step::Sharp]]);
        assert_eq!(goes(60.0, true, 13.9), [[Step::Sharp]]);
        assert_eq!(goes(10.0, false, 13.3), [vec![Step::Sharp], vec![]]);
    }

    /// A panel that opens just after a field closed leaves nothing soft as it closes, though sharpness went by then.
    #[test]
    fn a_panel_after_a_field_leaves_nothing_soft() {
        let Row(mut watch, mut now, gives) = card();
        let mut goes = |seconds: f32, types, open, took: f32| {
            for _ in 0..(60.0 * seconds) as usize {
                now += FRAME;
                watch.opens(now, open);
                watch.types(now, types);
                watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives);
            }
            watch.left()
        };
        assert_eq!(goes(10.0, true, 2, 13.0), [Step::Sharp]);
        assert_eq!(goes(0.5, false, 1, 13.0), [Step::Sharp]);
        assert_eq!(goes(1.0, false, 2, 13.0), []);
        assert_eq!(goes(0.1, false, 2, 15.0), [Step::Sharp]);
        assert_eq!(goes(0.1, false, 1, 13.0), []);
    }

    /// Detail that went while the user types is back only if there is room for sharpness too, which comes after it: it
    /// doesn't go again then.
    #[test]
    fn what_comes_back_leaves_room_for_sharpness() {
        let steps = [Step::Detail, Step::Sharp];
        let Row(mut watch, mut now, gives) = Row::of(steps.to_vec());
        let mut goes = |seconds: f32, types, takes: f32| {
            let mut times = 0;
            for _ in 0..(60.0 * seconds) as usize {
                now += FRAME;
                watch.types(now, types);
                let left = watch.left();
                let here = [0.8, 2.1].iter().zip(steps).filter(|(_, step)| !left.contains(step));
                let took = takes + here.map(|(cost, _)| cost).sum::<f32>();
                watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0)), &gives);
                times += usize::from(watch.left().contains(&Step::Detail) && !left.contains(&Step::Detail));
            }
            (times, watch.left())
        };
        // A load, and then room for one of both.
        assert_eq!(goes(1.0, true, 14.0), (1, vec![Step::Sharp, Step::Detail]));
        assert_eq!(goes(60.0, true, 11.0), (0, vec![Step::Sharp, Step::Detail]));
        assert_eq!(goes(4.0, false, 11.0), (0, vec![Step::Detail]));
    }

    /// Nor do its menus make it wait longer after a load that has nothing to do with them.
    #[test]
    fn a_menu_is_not_a_step_that_failed() {
        let load = |nth| if (600..607).contains(&(nth % (60 * 250))) { 5.0 } else { 0.0 };
        let soft = |open: fn(usize) -> usize| reads(&mut card(), 60 * 300, open, load)[1];
        assert_eq!(soft(|nth| ((60 * 60..60 * 240).contains(&nth) && nth / 60 % 30 >= 20).into()), soft(|_| 0));
    }

    /// A panel that opens and closes by itself each second makes nothing go back and forth.
    #[test]
    fn a_panel_that_blinks_changes_little() {
        let [goes, _] = reads(&mut card(), 60 * 60 * 10, |nth| (nth % 60 >= 30).into(), |_| 0.0);
        assert!(goes <= 3, "{goes}");
    }

    /// As a panel closes, all is there that was as it opened, and what came back since; what was left out then stays so.
    /// Each has its own, also over one that stays open.
    #[test]
    fn each_panel_has_its_own() {
        let mut watch = Watch::new();
        // What is left out as so many are open from then on, and what is from there until the next.
        let mut opens = |seconds, open, then: &[u64]| {
            watch.opens(Duration::from_secs(seconds), open);
            let steps = watch.left();
            let left = |&node| Left { step: Step::Thing(node), at: Duration::ZERO, again: false, saved: None };
            watch.left = then.iter().map(left).collect();
            steps
        };
        opens(0, 1, &[1, 2]);
        opens(10, 2, &[1, 2, 3]);
        opens(20, 3, &[2, 3, 4]);
        assert_eq!(opens(30, 2, &[2, 3, 5]), [2, 3].map(Step::Thing));
        opens(40, 3, &[2, 3, 5, 6]);
        // Two at once.
        assert_eq!(opens(50, 1, &[]), [Step::Thing(2)]);
    }

    /// What is missing is back within half a minute of room, however often that failed.
    #[test]
    fn a_thing_never_waits_for_long() {
        let mut row = Row::new(1);
        let looks = |nth: usize, step: usize| Some([10.0, 7.0][step] + if nth % 1200 < 60 { 6.0 } else { 0.0 });
        let steps = row.goes(1500.0, looks);
        let waits: Vec<_> =
            steps.windows(2).filter(|two| two[1].1 == 0).map(|two| (two[1].0 - two[0].0) / 1000).collect();
        assert!(waits[..3].iter().zip([5, 10, 20]).all(|(waits, least)| (least..least + 11).contains(waits)));
        assert!(waits[3..].iter().all(|waits| (30..41).contains(waits)), "{waits:?}");
    }

    /// What a step saved is known however the load came, and if the next was taken at once: it isn't
    /// taken back into what is still too much.
    #[test]
    fn it_knows_what_a_step_saved() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(2.0, |_, _| Some(8.0)), []);
        assert_eq!(row.goes(29.0, |_, step| Some([15.0, 11.0][step])).len(), 1);
        // It tries anew once, and then every minute, and fails.
        let times = row.goes(3000.0, |_, step| Some([15.0, 11.0][step])).len();
        assert!((90..=102).contains(&times), "{times}");
        let mut row = Row::new(3);
        assert_eq!(row.goes(2.0, |_, step| Some([22.0, 19.0, 15.0, 12.0][step])).len(), 3);
        // Now 4 ms less: there is room for one step, and the next would take 15.
        let (steps, _) = apart(&row.goes(20.0, |_, step| Some([18.0, 15.0, 11.0, 8.0][step])));
        assert_eq!(steps, [2]);
    }

    /// A load that ends just after a step down makes that step look as if it had saved all of it. So all is
    /// drawn again within a minute, and stays so.
    #[test]
    fn a_short_load_leaves_nothing_out_for_good() {
        for long in 5..=12 {
            let mut row = Row::new(3);
            let took = |nth, step| Some([8.6f32, 8.2, 7.9, 7.0][step] + if nth < long { 10.0 } else { 0.0 });
            let steps = row.goes(60.0, took);
            assert!((2..=4).contains(&steps.len()) && row.0.left.is_empty(), "{long}: {steps:?}");
            assert_eq!(row.goes(3600.0, |_, step| took(long, step)), []);
        }
    }

    /// What went before sharpness doesn't wait for that, which may be no step any more as nothing is sharp, and has none
    /// back while a thing is missing. Nor does it wait for a thing that is no more.
    #[test]
    fn no_step_keeps_another_back() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(0.2, |_, step| Some([15.0, 14.0][step])).len(), 1);
        row.2.steps.insert(0, Step::Sharp);
        assert_eq!(row.goes(1.0, |_, step| Some([15.0, 14.2, 10.4][step])).len(), 1);
        assert_eq!(row.0.left(), [Step::Thing(0), Step::Sharp]);
        assert_eq!(row.goes(29.0, |_, step| Some([15.0, 11.4, 10.4][step]))[0].1, 1);
        assert_eq!(row.0.left(), [Step::Sharp]);
        let mut row = Row::new(2);
        assert_eq!(row.goes(1.0, |_, step| Some([25.0, 24.0, 13.0][step])).len(), 2);
        row.2.steps = all(1);
        let back = row.goes(20.0, |_, _| Some(4.0));
        assert!(back[0].0 < 11_000 && row.0.left() == [Step::Thing(1)], "{back:?}");
        // Nor for many of these, that saved a lot.
        let mut row = Row::new(20);
        assert_eq!(row.goes(6.0, |_, step| Some(93.0 - 4.0 * step as f32)).len(), 20);
        row.2.steps = all(1);
        row.goes(11.0, |_, _| Some(6.0));
        assert!(!row.0.left().contains(&Step::Thing(0)), "{:?}", row.0.left());
    }

    /// However the loads come, each thing is back once there was room for it for a good minute, and none goes more often
    /// than twice in that time.
    #[test]
    fn what_fits_is_back_soon() {
        let steps: Vec<_> = [Step::Sharp].into_iter().chain(all(6)).collect();
        let mut longest = [0; 2];
        for seed in 1..=40u64 {
            let mut state = seed;
            // From 0 to 1.
            let mut any = || {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (state >> 40) as f32 / (1u64 << 24) as f32
            };
            let cost = |step: &Step| if step.is_thing() { 1.5 * any() * any() } else { 1.5 + 0.8 * any() };
            let costs: Vec<f32> = steps.iter().map(cost).collect();
            let (all, bare) = (costs.iter().sum::<f32>(), 6.0 + 4.0 * any());
            let mut row = Row::of(steps.clone());
            let (mut load, mut ends) = (0.0, 0);
            // Since when there is room for each, and how often it went.
            let (mut fits, mut goes) = (vec![0; steps.len()], vec![0; steps.len()]);
            for nth in 0..20 * 60 * 60 {
                if nth == ends {
                    // For frames, or for as long as half a minute; and in between as long nothing.
                    load = if load > 0.0 { 0.0 } else { 12.0 * any() * any() };
                    ends = nth + 1 + if any() < 0.5 { (20.0 * any()) as usize } else { (1800.0 * any()) as usize };
                }
                let before = row.0.left();
                let left: f32 =
                    steps.iter().zip(&costs).filter(|(step, _)| before.contains(step)).map(|(_, cost)| cost).sum();
                let takes = bare + load + all - left;
                let noise = 0.3 * any();
                row.goes(1.01 / 60.0, |_, _| Some(takes + noise));
                let now = row.0.left();
                for (nth, step) in steps.iter().enumerate().filter(|(_, step)| step.is_thing()) {
                    goes[nth] += usize::from(now.contains(step) && !before.contains(step));
                    fits[nth] = if now.contains(step) && takes + costs[nth] < 12.8 { fits[nth] + 1 } else { 0 };
                    longest[0] = longest[0].max(fits[nth]);
                }
            }
            longest[1] = longest[1].max(goes.into_iter().max().unwrap());
        }
        assert!(longest[0] < 75 * 60 && longest[1] <= 40, "{} s, {} times", longest[0] / 60, longest[1]);
    }

    /// Once a step up has held for as long as the longest wait, the next ones wait 5 s again.
    #[test]
    fn a_wait_that_has_grown_is_forgotten() {
        let mut row = Row::new(10);
        let heavy = |_, step: usize| Some(if step < 10 { 14.1 } else { 9.0 });
        row.0.waits = LONGEST;
        assert_eq!(row.goes(5.0, heavy).len(), 10);
        let back = row.goes(100.0, |_, _| Some(6.0));
        assert!(back[0].0 >= 25_000 && back.last().unwrap().1 == 0, "{back:?}");
        assert_eq!(row.goes(5.0, heavy).len(), 10);
        let back = row.goes(100.0, |_, _| Some(6.0));
        assert!(back[0].0 < 11_000, "{back:?}");
    }

    /// As few frames' times are known, as while pictures come, it takes no step up.
    #[test]
    fn it_goes_up_only_as_it_knows() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(1.0, |_, _| Some(20.0)).len(), 1);
        assert_eq!(row.goes(60.0, |nth, _| (nth % 3 == 0).then_some(4.0)), []);
        assert_eq!(row.goes(60.0, |nth, _| (nth % 3 > 0).then_some(4.0)).len(), 1);
    }

    /// While the world flies it takes no step, neither down nor up; and as it lands that begins anew. But one that flies
    /// on and on gives way.
    #[test]
    fn it_takes_no_step_in_a_flight() {
        let mut row = Row::new(3);
        let heavy = |_, step: usize| Some([20.0, 12.0, 12.0, 12.0][step]);
        row.2.flies = true;
        assert_eq!(row.goes(4.9, heavy), []);
        row.2.flies = false;
        let lands = row.goes(1.0, heavy);
        assert!(lands.len() == 1 && lands[0].0 >= 83, "{lands:?}");
        assert_eq!(row.goes(4.0, |_, _| Some(4.0)), []);
        row.2.flies = true;
        assert_eq!(row.goes(3.0, |_, _| Some(4.0)), []);
        row.2.flies = false;
        let lands = row.goes(10.0, |_, _| Some(4.0));
        assert!(lands.len() == 1 && lands[0].0 >= 5000, "{lands:?}");
        row.2.flies = true;
        assert_eq!(row.goes(10.0, heavy).len(), 1);
    }

    /// What must not be missing is there at once, as what one goes near to, and all else stays as it is.
    #[test]
    fn what_is_kept_is_there_at_once() {
        let mut row = Row::new(3);
        assert_eq!(row.goes(1.0, |_, _| Some(20.0)).len(), 3);
        (row.2.steps, row.2.kept) = (vec![Step::Thing(0), Step::Thing(2)], vec![1]);
        assert_eq!(row.goes(1.0 / 60.0, |_, _| Some(12.0)), []);
        assert_eq!(row.0.left(), [Step::Thing(0), Step::Thing(2)]);
    }

    /// A world that changes all the time gives way as one that doesn't, down and up again, and however slow
    /// its frames are. And the changes don't shorten a wait that has grown. But what is new in it is there.
    #[test]
    fn a_world_that_changes_gives_way_too() {
        for often in [1, 3, 6] {
            let mut row = Row::new(3);
            let mut nth = 0;
            // Another thing comes and goes, which is the last to be left out.
            let mut goes = |frames: usize, took: [f32; 5]| -> Vec<_> {
                let changes = (0..frames / often).flat_map(|_| {
                    nth += 1;
                    row.2.steps = all(3 + nth % 2);
                    row.goes(often as f32 / 60.0 + 0.001, |_, step| Some(took[step]))
                });
                changes.map(|(_, step)| step).collect()
            };
            assert_eq!(goes(60, [20.0, 17.0, 12.0, 10.0, 10.0]), [1, 2], "{often}");
            assert_eq!(goes(900, [8.0, 7.0, 6.0, 5.0, 5.0]), [1, 0], "{often}");
            // It fails each time that it goes up: once a minute, not 120 times in 10 minutes.
            let ups = goes(36_000, [16.0, 11.0, 10.0, 9.0, 9.0]).iter().filter(|&&step| step == 0).count();
            assert!((5..12).contains(&ups), "{often}: {ups}");
        }
        let mut row = Row::of(vec![Step::Sharp, Step::Thing(0), Step::Thing(1)]);
        assert_eq!(row.goes(1.0, |_, _| Some(20.0)).len(), 3);
        row.2.steps = vec![Step::Sharp, Step::Thing(1), Step::Thing(2)];
        assert_eq!(row.goes(1.0, |_, _| Some(13.0)), []);
        assert!(!row.0.left().contains(&Step::Thing(2)));
        // The thing that is no more keeps none back.
        let back = row.goes(29.0, |_, _| Some(6.0));
        assert_eq!(row.0.left(), [], "{back:?}");
    }

    /// One that is no longer too much gives way no further for the frames of the last.
    #[test]
    fn the_last_world_is_not_held_against_the_next() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(2.0, |_, _| Some(20.0)).len(), 1);
        row.2.steps = all(4);
        assert_eq!(row.goes(2.0, |_, _| Some(9.0)), []);
    }

    /// Nor does it help a heavy world to come in turn with one that has nothing to leave out.
    #[test]
    fn a_bare_world_does_not_bring_a_heavy_one_back() {
        for often in [1, 2, 6, 60] {
            let (mut row, late) = (Row::new(0), Cell::new(0));
            for _ in 0..36_000 / (2 * often) {
                for (steps, heavy) in [(8, true), (0, false)] {
                    row.2.steps = all(steps);
                    row.goes(often as f32 / 60.0 + 0.001, |_, step| {
                        let took = if heavy { 22.0 - 2.0 * step as f32 } else { 6.0 };
                        late.set(late.get() + usize::from(took > 16.7));
                        Some(took)
                    });
                }
            }
            // Of 36,000 in 10 minutes, half of them heavy.
            assert!(late.get() < 300, "{often}: {late:?}");
        }
    }

    /// A light world after a heavy one has its things back as soon as if it had been too much itself.
    #[test]
    fn a_light_world_waits_for_its_own_steps_only() {
        let mut row = Row::new(10);
        assert_eq!(row.goes(5.0, |_, _| Some(20.0)).len(), 10);
        row.2.steps = all(3);
        let back = row.goes(60.0, |_, _| Some(6.0));
        let (steps, seconds) = apart(&back);
        assert!(back[0].0 < 10_000, "{back:?}");
        assert!(steps.last() == Some(&0) && seconds.iter().sum::<u128>() <= 30, "{back:?}");
    }
}
