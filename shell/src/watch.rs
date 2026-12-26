//! The world gives way to the panels: by how long the GPU took for the frames, and which came late, the
//! watch says how much of the world the next ones leave out.

use std::{collections::VecDeque, mem, time::Duration};

/// How long the GPU may take for a frame that comes in time: a sixtieth of a second, less the 3 to 5 ms
/// from a vblank until the frame after it is submitted.
pub const BOUND: Duration = Duration::from_millis(12);
/// The most that nine in ten may take, a step taken back, for it to be taken back. As close to the bound as a sharp
/// thing's 11.5 ms on the A733's GPU need, of whose coarse frames some take 0.7 ms more than most. If that fails, the
/// wait that doubles keeps it seldom.
const ROOM: Duration = Duration::from_micros(11_700);
/// It is too much if so many of the last frames are over the bound, of this many. One alone isn't.
const OVER: usize = 4;
const LAST: usize = 8;
/// It is too much too if so many frames came late within this time: the GPU has less than the bound if the
/// frames take their thread longer.
const LATE: usize = 3;
const WITHIN: Duration = Duration::from_secs(1);
/// A frame is late if it shows so long after the last: a sixtieth of a second, and half of one.
const APART: Duration = Duration::from_millis(25);
/// It isn't the world that made it late if the GPU took no longer than this for it.
const LIGHT: Duration = Duration::from_millis(10);
/// How long there must be room; and at first, how long after a step it can be taken back.
const WAIT: Duration = Duration::from_secs(5);
/// The longest that this wait becomes: it doubles each time that a step taken back has to be taken again
/// before it held for so long.
const LONGEST: Duration = Duration::from_secs(300);

/// How many steps the world gives way by, from 0, where all of it is drawn: down as soon as it is too
/// much, and up only once there is room for longer, so that one doesn't see it go back and forth.
pub struct Watch {
    step: usize,
    /// How many steps there are, and what each that was taken saved, if known: held to be so for `LONGEST`.
    saved: Vec<Duration>,
    /// How long the last frames since the step took, but for the first, which may be from before it.
    last: VecDeque<Duration>,
    first: bool,
    /// When the last frame was shown, and those since the step that came late as the GPU took long.
    shown: Option<Duration>,
    late: VecDeque<Duration>,
    /// How long the longest of those before a step down took, until it is known of those after it.
    before: Option<Duration>,
    /// When the last step was taken, and whether up; and how long the next up has to wait.
    taken: Option<(Duration, bool)>,
    wait: Duration,
    room: Room,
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
    /// The watch over a world that can give way by so many `steps`.
    pub fn new(steps: usize) -> Watch {
        Watch {
            step: 0,
            saved: vec![Duration::ZERO; steps],
            last: VecDeque::with_capacity(LAST),
            first: true,
            shown: None,
            late: VecDeque::with_capacity(LATE),
            before: None,
            taken: None,
            wait: WAIT,
            room: Room::default(),
        }
    }

    /// The step that the next frame is drawn at. Past the last that the world has, all that a step leaves out
    /// is gone.
    pub fn step(&self) -> usize {
        self.step
    }

    /// Told that the world is another now, that can give way by so many `steps`. All goes on, as a world
    /// may change ten times a second: the last frames, the wait, and the step, though this one may have fewer:
    /// else one of none, in turn with a heavy one, would have that begin in full each time. Only what a step
    /// saved is not known of this one.
    pub fn changed(&mut self, steps: usize) {
        self.saved = vec![Duration::ZERO; steps];
        self.before = None;
    }

    /// Told, at `now`, as the last frame shows, how long the GPU `took` for it, if that is known. If it takes a
    /// step then, it says how long they took: for one down the longest `OVER` of the last on average, for one up nine in
    /// ten of those of the last `WAIT` at the most.
    pub fn frame(&mut self, now: Duration, took: Option<Duration>) -> Option<Duration> {
        let apart = self.shown.replace(now).map(|last| now.saturating_sub(last));
        if mem::take(&mut self.first) {
            return None;
        }
        let up = self.taken.is_some_and(|(_, up)| up);
        // A step that held for so long proves nothing any more: neither that the next one up will fail, nor
        // that what it saved is still right, as a load may have ended just after it.
        let held = self.taken.is_some_and(|(at, _)| now.saturating_sub(at) >= LONGEST);
        if up && held {
            self.wait = WAIT;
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
        // The newest too, as the others may be of another world.
        let over = longest.len() == OVER && longest.iter().chain(self.last.back()).all(|&took| took > BOUND);
        let is_late = apart > Some(APART) && took > Some(LIGHT);
        if is_late {
            self.late.push_back(now);
        }
        while self.late.front().is_some_and(|&first| now.saturating_sub(first) > WITHIN) {
            self.late.pop_front();
        }
        let too_much = over || is_late && self.late.len() >= LATE;
        let mean = longest.iter().sum::<Duration>() / longest.len().max(1) as u32;
        if (too_much || self.last.len() == LAST)
            && let Some(before) = self.before.take()
        {
            self.saved[self.step - 1] = before.saturating_sub(mean);
        }
        if too_much && self.step < self.saved.len() {
            if up && !held {
                self.wait = (2 * self.wait).min(LONGEST);
            }
            self.goes(now, self.step + 1);
            // Late frames were too much whatever they took: as if that were the bound, so that it goes up only with
            // more room.
            self.before = Some(mean.max(BOUND));
            return Some(mean);
        }
        let since = *self.room.since.get_or_insert(now);
        if now.saturating_sub(since) < WAIT {
            return None;
        }
        let Room { frames, mut took, .. } = mem::take(&mut self.room);
        let waited = self.taken.is_none_or(|(at, _)| now.saturating_sub(at) >= self.wait);
        if self.step == 0 || !waited || 2 * took.len() < frames {
            return None;
        }
        took.sort();
        let most = took[took.len() - 1 - took.len() / 10];
        let saved = self.saved.get(self.step - 1).filter(|_| !held).copied().unwrap_or_default();
        if most + saved > ROOM {
            return None;
        }
        // Steps that this world doesn't have are not waited for.
        self.goes(now, self.step.min(self.saved.len()).max(1) - 1);
        Some(most)
    }

    /// Takes the step to `step`: what the frames before it took says nothing of those after.
    fn goes(&mut self, now: Duration, step: usize) {
        self.taken = Some((now, step < self.step));
        self.step = step;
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

    /// A watch, and the time.
    struct Row(Watch, Duration);

    impl Row {
        fn new(steps: usize) -> Row {
            Row(Watch::new(steps), Duration::from_secs(1000))
        }

        /// So many seconds of frames, each of which took `took` ms at the step it was drawn at: the steps
        /// taken, and after how many ms.
        fn goes(&mut self, seconds: f32, took: impl Fn(usize, usize) -> Option<f32>) -> Vec<(u128, usize)> {
            let (Row(watch, now), mut steps) = (self, Vec::new());
            let (begun, mut drawn_at) = (*now, watch.step());
            for nth in 0..(60.0 * seconds) as usize {
                *now += FRAME;
                let took = took(nth, drawn_at).map(|ms| Duration::from_secs_f32(ms / 1000.0));
                // A frame is drawn before it is known how long the last one took.
                drawn_at = watch.step();
                if watch.frame(*now, took).is_some() {
                    steps.push(((*now - begun).as_millis(), watch.step()));
                }
            }
            steps
        }
    }

    /// The steps alone, and the times between them in seconds.
    fn apart(steps: &[(u128, usize)]) -> (Vec<usize>, Vec<u128>) {
        let times = steps.windows(2).map(|two| (two[1].0 - two[0].0) / 1000);
        (steps.iter().map(|step| step.1).collect(), times.collect())
    }

    /// What is too much at each frame goes down until it isn't, at once, and stays there.
    #[test]
    fn it_goes_down_to_where_the_panels_are_in_time() {
        let mut row = Row::new(5);
        let steps = row.goes(290.0, |_, step| Some([17.0, 15.0, 12.5, 9.0, 8.0, 8.0][step]));
        assert_eq!(steps.iter().map(|step| step.1).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(steps[2].0 < 400, "{steps:?}");
        // Nor below its last step.
        assert_eq!(Row::new(2).goes(60.0, |_, _| Some(20.0)).len(), 2);
    }

    /// Three late frames within a second are too much though the GPU took less than the bound: it goes down until
    /// they are fewer. They don't count if the GPU took little, as then the world has no part in it.
    #[test]
    fn late_frames_are_too_much_too() {
        // Of 10 s of frames, one of so many is late, but for a light world: how many steps it goes down, and after
        // how many ms at first.
        let goes = |every: u32, took: [f32; 3]| {
            let (mut watch, begun, mut first) = (Watch::new(2), Duration::from_secs(1000), None);
            let mut now = begun;
            for nth in 1..600 {
                let took = took[watch.step()];
                now += if nth % every == 0 && took > 9.0 { 2 * FRAME } else { FRAME };
                if watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0))).is_some() {
                    first = first.or(Some((now - begun).as_millis()));
                }
            }
            (watch.step(), first)
        };
        let (steps, first) = goes(20, [11.7, 10.8, 9.0]);
        assert!(steps == 2 && first.is_some_and(|first| (900..1100).contains(&first)), "{steps}, {first:?}");
        assert_eq!(goes(20, [9.9; 3]), (0, None));
        assert_eq!(goes(40, [11.7; 3]), (0, None));
    }

    /// Where frames come late though the GPU takes less than there must be room for, it doesn't go up into that again,
    /// but as after any step each 5 minutes.
    #[test]
    fn it_does_not_go_back_to_late_frames() {
        let (mut watch, mut now, mut steps) = (Watch::new(1), Duration::from_secs(1000), Vec::new());
        for nth in 0..20 * 60 * 60 {
            let took = [10.6, 10.1][watch.step()];
            now += if watch.step() == 0 && nth % 15 == 0 { 2 * FRAME } else { FRAME };
            if watch.frame(now, Some(Duration::from_secs_f32(took / 1000.0))).is_some() {
                steps.push(watch.step());
            }
        }
        assert!((7..=9).contains(&steps.len()), "{steps:?}");
    }

    /// Single frames that take long change nothing, nor do three of eight.
    #[test]
    fn a_spike_changes_nothing() {
        let mut row = Row::new(5);
        assert_eq!(row.goes(60.0, |nth, _| Some(if nth % 8 < 3 { 40.0 } else { 8.0 })), []);
        assert_eq!(Row::new(5).goes(60.0, |nth, _| Some(if nth % 300 == 7 { 40.0 } else { 11.9 })), []);
    }

    /// What drew in time before a load came is taken back soon after that is gone, also if it is not far under the
    /// bound, and though some frames without it take longer than most: a thing as sharp as the panels, as the A733 draws
    /// it in two worlds.
    #[test]
    fn what_was_in_time_is_taken_back() {
        for (most, longer) in [([10.8, 8.9], [0.25, 0.25]), ([11.5, 9.2], [0.1, 0.7])] {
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
            let mut row = Row::new(1);
            assert_eq!(row.goes(20.0, |nth, step| took(nth, step, 0.0)), []);
            assert_eq!(row.goes(4.0, |nth, step| took(nth, step, 1.6)).len(), 1);
            let back = row.goes(600.0, |nth, step| took(nth, step, 0.0));
            assert!(back.len() == 1 && back[0].0 < 11_000, "{back:?}");
        }
    }

    /// What swings about the bound goes down, and up again once in 5 minutes at the most.
    #[test]
    fn what_swings_about_the_bound_seldom_comes_back() {
        for about in [11.4, 11.6, 11.8] {
            let took = |nth: usize, step| Some(about + (nth as f32 / 40.0).sin() - [0.0, 1.0][step]);
            let (_, seconds) = apart(&Row::new(1).goes(3600.0, took));
            let stays = seconds.iter().step_by(2);
            assert!(
                stays.clone().count() <= 12 && stays.clone().all(|&seconds| seconds >= 290),
                "{about}: {seconds:?}"
            );
        }
    }

    /// Once what was too much is gone, it goes up a step each 5 s, to where all is drawn.
    #[test]
    fn it_goes_up_slowly() {
        let mut row = Row::new(3);
        assert_eq!(row.goes(2.0, |_, step| Some([20.0, 19.0, 18.0, 11.9][step])).len(), 3);
        let (steps, seconds) = apart(&row.goes(60.0, |_, step| Some([4.5, 4.3, 4.2, 4.0][step])));
        assert_eq!((steps, seconds), (vec![2, 1, 0], vec![5, 5]));
    }

    /// Where it is too much for a second every 20, as one looks there, it doesn't come and go each time:
    /// the wait doubles, up to 5 minutes. It is 5 s again once a step up has held for so long.
    #[test]
    fn a_failed_step_up_waits_twice_as_long() {
        let mut row = Row::new(1);
        let looks = |nth: usize, step: usize| Some([8.0, 5.0][step] + if nth % 1200 < 60 { 6.0 } else { 0.0 });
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

    /// What a step saved is known however the load came, and if the next was taken at once: it isn't
    /// taken back into what is still too much.
    #[test]
    fn it_knows_what_a_step_saved() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(2.0, |_, _| Some(8.0)), []);
        assert_eq!(row.goes(290.0, |_, step| Some([14.0, 10.0][step])).len(), 1);
        // Every 5 minutes it tries anew, and fails.
        assert_eq!(row.goes(3000.0, |_, step| Some([14.0, 10.0][step])).len(), 2 * 10);
        let mut row = Row::new(3);
        assert_eq!(row.goes(2.0, |_, step| Some([20.0, 17.0, 13.0, 10.0][step])).len(), 3);
        // Now 4 ms less: there is room for one step, and the next would take 13.
        let (steps, _) = apart(&row.goes(290.0, |_, step| Some([16.0, 13.0, 9.0, 6.0][step])));
        assert_eq!(steps, [2]);
    }

    /// A load that ends just after a step down makes that step look as if it had saved all of it. So all is
    /// drawn again within some 5 minutes, and stays so.
    #[test]
    fn a_short_load_leaves_nothing_out_for_good() {
        for long in 5..=12 {
            let mut row = Row::new(3);
            let took = |nth, step| Some([8.6f32, 8.2, 7.9, 7.0][step] + if nth < long { 10.0 } else { 0.0 });
            let steps = row.goes(330.0, took);
            assert!((2..=4).contains(&steps.len()) && row.0.step() == 0, "{long}: {steps:?}");
            assert_eq!(row.goes(3600.0, |_, step| took(long, step)), []);
        }
    }

    /// Once a step up has held for 5 minutes, the next ones wait 5 s again.
    #[test]
    fn a_wait_that_has_grown_is_forgotten() {
        let mut row = Row::new(10);
        let heavy = |_, step: usize| Some(if step < 10 { 14.0 } else { 9.0 });
        row.0.wait = LONGEST;
        assert_eq!(row.goes(5.0, heavy).len(), 10);
        let (steps, seconds) = apart(&row.goes(1000.0, |_, _| Some(6.0)));
        assert_eq!(steps, (0..10).rev().collect::<Vec<_>>());
        assert!(seconds[0] <= 305 && seconds[1..].iter().all(|&seconds| seconds == 5), "{seconds:?}");
    }

    /// As few frames' times are known, as while pictures come, it takes no step up.
    #[test]
    fn it_goes_up_only_as_it_knows() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(1.0, |_, _| Some(20.0)).len(), 1);
        assert_eq!(row.goes(60.0, |nth, _| (nth % 3 == 0).then_some(4.0)), []);
        assert_eq!(row.goes(60.0, |nth, _| (nth % 3 > 0).then_some(4.0)).len(), 1);
    }

    /// A world that changes all the time gives way as one that doesn't, down and up again, and however slow
    /// its frames are. And the changes don't shorten a wait that has grown.
    #[test]
    fn a_world_that_changes_gives_way_too() {
        for often in [1, 3, 6] {
            let mut row = Row::new(3);
            let mut goes = |frames: usize, took: [f32; 4]| -> Vec<_> {
                let changes = (0..frames / often).flat_map(|_| {
                    row.0.changed(3);
                    row.goes(often as f32 / 60.0 + 0.001, |_, step| Some(took[step]))
                });
                changes.map(|(_, step)| step).collect()
            };
            assert_eq!(goes(60, [20.0, 17.0, 11.0, 9.0]), [1, 2], "{often}");
            assert_eq!(goes(900, [8.0, 7.0, 6.0, 5.0]), [1, 0], "{often}");
            // It fails each time that it goes up: after 5 s, 10, 20 and so on, not 120 times in 10 minutes.
            let ups = goes(36_000, [14.0, 10.0, 9.0, 8.0]).iter().filter(|&&step| step == 0).count();
            assert!((3..9).contains(&ups), "{often}: {ups}");
        }
    }

    /// One that is no longer too much gives way no further for the frames of the last.
    #[test]
    fn the_last_world_is_not_held_against_the_next() {
        let mut row = Row::new(1);
        assert_eq!(row.goes(2.0, |_, _| Some(20.0)).len(), 1);
        row.0.changed(4);
        assert_eq!(row.goes(2.0, |_, _| Some(9.0)), []);
    }

    /// Nor does it help a heavy world to come in turn with one that has nothing to leave out.
    #[test]
    fn a_bare_world_does_not_bring_a_heavy_one_back() {
        for often in [1, 2, 6, 60] {
            let (mut row, late) = (Row::new(0), Cell::new(0));
            for _ in 0..36_000 / (2 * often) {
                for (steps, heavy) in [(8, true), (0, false)] {
                    row.0.changed(steps);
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
        row.0.changed(3);
        let back = row.goes(60.0, |_, _| Some(6.0));
        let (steps, seconds) = apart(&back);
        assert!(back[0].0 < 10_000, "{back:?}");
        assert_eq!((steps, seconds), (vec![2, 1, 0], vec![5, 5]));
    }

    /// Another world goes on at the step of the last, also if it has fewer, and goes up within 10 s.
    #[test]
    fn a_change_keeps_the_step() {
        let mut row = Row::new(4);
        assert_eq!(row.goes(1.0, |_, _| Some(20.0)).len(), 4);
        row.0.changed(6);
        assert_eq!(row.0.step(), 4);
        row.0.changed(2);
        assert_eq!(row.0.step(), 4);
        assert_eq!(row.goes(2.0, |_, _| Some(20.0)), []);
        assert_eq!(row.goes(10.0, |_, _| Some(6.0)).len(), 1);
    }
}
