//! From where a world is seen, as its app says. It goes from one place to the next softly, or a haze comes before
//! all of it, in which it changes place.

use std::{
    array,
    collections::VecDeque,
    f32::consts::{PI, TAU},
    sync::Arc,
    time::Duration,
};

use glasses::Quat;
use models::{Pose, limits};
use s4_conduit::world::{self, REACH, TIMES, WAY};
use spatial::Matrix;

/// From where a world is to be seen: the last place of a way, which has one at least, each with how long it takes
/// there; or that without the way, through a haze.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub way: Arc<[(Pose, Duration)]>,
    pub fades: bool,
}

impl Seen {
    /// As the document has it, or why it can't be seen so.
    pub fn checked(seen: &world::Seen) -> Result<Seen, &'static str> {
        if seen.way.len() > WAY {
            return Err("its way has too many places");
        }
        let way = seen.way.iter().map(|&(pose, time)| Ok((checked(pose)?, time))).collect::<Result<Arc<_>, _>>()?;
        if way.is_empty() { Err("its way has no place") } else { Ok(Seen { way, fades: seen.fades }) }
    }
}

/// How long what is to be read in a world takes to go as that sets out, and to come as it is at rest.
const CALMS: Duration = Duration::from_millis(250);

/// How long a world that follows takes: a few frames, so that it goes softly though its places come one by one.
pub(super) const FOLLOWS: Duration = Duration::from_millis(80);

/// How a world is seen now.
#[derive(Default)]
pub struct Sight {
    /// Where it is to be in the end, as the app said last: only another end is news.
    to: Option<Pose>,
    /// The way to the next place, and those after it.
    way: Option<Way>,
    after: VecDeque<(Pose, Duration)>,
    /// Whether it only follows what the user does, and so is calm on its way.
    follows: bool,
    /// Where the world is to be once the haze hides all of it.
    then: Option<Pose>,
    /// How much of the haze there is, from 0 to 1; and how long it takes to come, or to go.
    haze: f32,
    fades: Duration,
    /// When it was drawn last, if it was on its way then.
    at: Option<Duration>,
    /// How far from calm it is, from 0 to 1.
    stirs: f32,
}

impl Sight {
    /// It is to be seen like this from the next frame on. The first place is there at once; without one the world's
    /// origin is at the eye.
    pub fn becomes(&mut self, seen: Option<&Seen>) {
        let Some((seen, &(to, time))) = seen.and_then(|seen| Some((seen, seen.way.last()?))) else {
            let &mut Sight { at, stirs, .. } = self;
            return *self = Sight { at, stirs, ..Sight::default() };
        };
        if self.to == Some(to) {
            return;
        }
        if !self.goes_on() {
            self.at = None;
        }
        (self.to, self.follows) = (Some(to), time.is_zero() && !seen.fades);
        match &mut self.way {
            None => self.way = Some(Way::at(to)),
            // What it is on goes on, until the haze hides it.
            Some(_) if seen.fades => (self.then, self.fades) = (Some(to), time.max(*TIMES.start()) / 2),
            Some(way) => {
                (self.then, self.after) = (None, seen.way.iter().map(takes).collect());
                way.next(&mut self.after);
            }
        }
    }

    /// Goes on until `time`.
    pub fn goes(&mut self, time: Duration) {
        let past = self.at.replace(time).map_or(Duration::ZERO, |at| time.saturating_sub(at));
        let part = past.div_duration_f32(CALMS);
        let stirs = self.flies();
        self.stirs = (self.stirs + if stirs { part } else { -part }).clamp(0.0, 1.0);
        let Some(way) = &mut self.way else { return };
        way.goes(past, &mut self.after);
        if !self.fades.is_zero() {
            let part = past.div_duration_f32(self.fades);
            self.haze = (self.haze + if self.then.is_some() { part } else { -part }).clamp(0.0, 1.0);
        }
        if self.haze == 1.0
            && let Some(then) = self.then.take()
        {
            (*way, self.after) = (Way::at(then), VecDeque::new());
        }
    }

    /// Whether the next frame has it elsewhere, or in another haze.
    pub fn goes_on(&self) -> bool {
        self.way.as_ref().is_some_and(|way| !way.is_over()) || self.then.is_some() || self.haze > 0.0
    }

    /// Whether it is on its way by itself, and doesn't only follow what the user does.
    pub fn flies(&self) -> bool {
        self.goes_on() && !self.follows
    }

    /// How calm it is, from 0 to 1: that begins as it `rests`, or only follows, and is all a moment later. What is
    /// to be read in it comes and goes by this.
    pub fn calm(&self) -> f32 {
        1.0 - self.stirs
    }

    /// Where it rests, if it does and no haze is before it: where it was to be in the end.
    pub fn rests(&self) -> Option<Pose> {
        self.to.filter(|_| !self.goes_on())
    }

    /// Where the world is from the eye, and where it will be in the end.
    pub fn now(&self) -> [Pose; 2] {
        let now = self.way.as_ref().map_or(Pose::IDENTITY, Way::now);
        [now, self.to.unwrap_or(now)]
    }

    /// How much of a haze is before it: it comes and goes softly.
    pub fn haze(&self) -> f32 {
        self.haze * self.haze * (3.0 - 2.0 * self.haze)
    }
}

/// The way to a place. It goes there turned about the world's origin, and by even parts nearer to it or away from
/// it, so that who is over a round ground stays over it, and larger or smaller likewise.
///
/// Named anew as it is turned nearly half round from the new end, there is no telling which way round is shorter: then
/// it may swing aside for a moment, by a quarter at the most.
struct Way {
    to: Pose,
    /// Where the origin is from the eye there, or was if it is at the eye.
    ahead: [f32; 3],
    /// How far off it was as it began: how it is turned, and in which direction the origin is, each as a turn about an
    /// axis; how `high` it is, and its scale's logarithm.
    off: [f32; 8],
    /// How fast that changes as it begins, in the time of the whole way, and by which part of it that speed is gone.
    begins: [(f32, f32); 8],
    /// How fast it changes as it ends.
    ends: [f32; 8],
    /// The least and the most of how high it is and of its scale, as in `off`, at any end since it last came to rest.
    within: [[f32; 2]; 2],
    /// How long it takes, and has taken.
    time: Duration,
    past: Duration,
}

impl Way {
    /// There already.
    fn at(to: Pose) -> Way {
        let (ahead, off) = (direction(to.at).unwrap_or(AHEAD), [0.0; 8]);
        let within = sized(&to).map(|is| [is; 2]);
        Way { to, ahead, off, begins: [(0.0, 1.0); 8], ends: off, within, time: Duration::MAX, past: Duration::MAX }
    }

    /// Goes on for so long, and by the places `after` it.
    fn goes(&mut self, mut past: Duration, after: &mut VecDeque<(Pose, Duration)>) {
        while !self.is_over() {
            let left = self.time - self.past;
            self.past += past.min(left);
            past = past.saturating_sub(left);
            if self.is_over() {
                self.next(after);
            }
            if past.is_zero() {
                return;
            }
        }
    }

    fn is_over(&self) -> bool {
        self.past >= self.time
    }

    /// Goes on to the first of the places `after` it, from where it is now and as fast, or is at rest if there is none.
    fn next(&mut self, after: &mut VecDeque<(Pose, Duration)>) {
        let Some((to, time)) = after.pop_front() else { return *self = Way::at(self.to) };
        let now = self.now();
        let mut way = Way { time, past: Duration::ZERO, ..Way::at(to) };
        way.ahead = direction(to.at).or(direction(now.at)).unwrap_or(AHEAD);
        way.off = way.off_at(&now);
        for ([least, most], [low, high]) in way.within.iter_mut().zip(self.within) {
            (*least, *most) = (least.min(low), most.max(high));
        }
        // By where it is a little before now and a little after.
        const STEP: f32 = 0.002;
        let [before, after_it] = [-STEP, STEP].map(|by| {
            let [a, b, c, d, e, f, up, larger] = way.off_at(&self.pose(self.past.div_duration_f32(self.time) + by));
            let [u, v, w, x, y, z, ..] = way.off;
            let ([a, b, c], [d, e, f]) = (near([u, v, w], [a, b, c]), near([x, y, z], [d, e, f]));
            [a, b, c, d, e, f, up, larger]
        });
        let as_long = time.div_duration_f32(self.time) / (2.0 * STEP);
        let mut begins: [f32; 8] = array::from_fn(|n| (after_it[n] - before[n]) * as_long);
        // As it comes by the origin that is in no direction.
        if high(&now) < 0.1 {
            begins[3..HIGH].fill(0.0);
        }
        // It brakes in time to stay between the least and the most of any end: what it began with takes it no further than
        // the `room` up to there if it is gone in the time for three times that. Turned, it goes on by a quarter at most.
        let brakes = |speed: f32, room: f32| (3.0 * room / speed.abs().max(1e-6)).clamp(1e-6, 1.0);
        for (n, (is, [least, most])) in (HIGH..).zip(sized(&now).into_iter().zip(way.within)) {
            way.begins[n] = (begins[n], brakes(begins[n], if begins[n] > 0.0 { most - is } else { is - least }));
        }
        for turn in [0..3, 3..HIGH] {
            let by = brakes(length(array::from_fn(|n| begins[turn.start + n])), PI);
            turn.for_each(|n| way.begins[n] = (begins[n], by));
        }
        // It passes a place at the speed between those before and after it, so that it never turns back on the way: at
        // none if it is the last, or as it does turn back there.
        way.ends = after.front().map_or([0.0; 8], |(next, then)| {
            let (off, as_long) = (way.off_at(next), time.div_duration_f32(*then));
            array::from_fn(|n| {
                let [before, after] = [-way.off[n], as_long * off[n]];
                if before * after > 0.0 { 2.0 * before * after / (before + after) } else { 0.0 }
            })
        });
        *self = way;
    }

    fn now(&self) -> Pose {
        if self.is_over() { self.to } else { self.pose(self.past.div_duration_f32(self.time)) }
    }

    /// Where the world is so far through.
    fn pose(&self, through: f32) -> Pose {
        let left = 1.0 - through;
        let [a, b, c, d, e, f, up, larger] = array::from_fn(|n| {
            let (begins, gone) = self.begins[n];
            let still = 1.0 - (through / gone).clamp(0.0, 1.0);
            left * left * (1.0 + 2.0 * through) * self.off[n] + through * still * still * begins
                - through * through * left * self.ends[n]
        });
        let Quat { w, x, y, z } = Quat::from_rotation_vector([a, b, c]) * turn(&self.to);
        let scale = self.to.scale[0] * larger.exp();
        let away = scale * (high(&self.to) + up).max(0.0).sinh();
        let at = Quat::from_rotation_vector([d, e, f]).rotate(self.ahead).map(|c| away * c);
        Pose { at, turn: [x, y, z, w], scale: [scale; 3] }
    }

    /// How far this pose is off the end.
    fn off_at(&self, pose: &Pose) -> [f32; 8] {
        let [a, b, c] = (turn(pose) * turn(&self.to).conjugate()).rotation_vector();
        let from = direction(pose.at).unwrap_or(self.ahead);
        let [d, e, f] = Quat::between(self.ahead, from).rotation_vector();
        let ([up, larger], [high, large]) = (sized(pose), sized(&self.to));
        [a, b, c, d, e, f, up - high, larger - large]
    }
}

/// A place, and how long it takes there.
fn takes(&(to, time): &(Pose, Duration)) -> (Pose, Duration) {
    (to, if time.is_zero() { FOLLOWS } else { time })
}

/// Which of the numbers that a `Way` is off is how `high` it is.
const HIGH: usize = 6;
/// Where the world's origin is from the eye as good as any other, if it is at the eye.
const AHEAD: [f32; 3] = [0.0, 0.0, -1.0];

/// How far the eye is from the world's origin, in the world's own metres: evenly close by, and by its logarithm
/// far away.
fn high(pose: &Pose) -> f32 {
    (length(pose.at) / pose.scale[0]).asinh()
}

/// How high it is, and its scale's logarithm.
fn sized(pose: &Pose) -> [f32; 2] {
    [high(pose), pose.scale[0].ln()]
}

fn turn(&Pose { turn: [x, y, z, w], .. }: &Pose) -> Quat {
    Quat { w, x, y, z }.normalized()
}

fn length(at: [f32; 3]) -> f32 {
    at.iter().map(|c| c * c).sum::<f32>().sqrt()
}

/// None of what is at the eye.
fn direction(at: [f32; 3]) -> Option<[f32; 3]> {
    let length = length(at);
    (length > 1e-3).then(|| at.map(|c| c / length))
}

/// The same `turn` about its axis, the one way or the other round: that which is nearer to the `last`.
fn near(last: [f32; 3], turn: [f32; 3]) -> [f32; 3] {
    let angle = length(turn).max(1e-6);
    let other = turn.map(|c| c * (1.0 - TAU / angle));
    let off = |turn: [f32; 3]| length([0, 1, 2].map(|n| turn[n] - last[n]));
    if off(other) < off(turn) { other } else { turn }
}

/// The pose as a world can be seen, or why it can't.
fn checked(pose: Option<Pose>) -> Result<Pose, &'static str> {
    let pose = pose.ok_or("one of its places is none, or no number")?;
    let Pose { at, turn, scale } = pose;
    if !turn.iter().map(|c| c * c).sum::<f32>().is_normal() {
        return Err("one of its places faces nowhere");
    }
    if !(0.0..=REACH).contains(&length(at)) {
        return Err("one of its places is too far away");
    }
    if !limits::SCALE.contains(&scale[0]) || scale != [scale[0]; 3] {
        return Err("it is too small or too large at one of its places, or not as much so each way");
    }
    Ok(pose)
}

/// Whether what `clip` takes to its clip space shows some of a ball there: by the sides of the view, so that
/// one just beyond a corner of it counts as shown.
pub fn shows(clip: &Matrix, middle: [f32; 3], radius: f32) -> bool {
    let row = |n: usize| clip.map(|column| column[n]);
    let [x, y, w] = [0, 1, 3].map(row);
    let side = |of: [f32; 4], by: f32| std::array::from_fn(|n| w[n] + by * of[n]);
    // The last: not behind the eye.
    [side(x, 1.0), side(x, -1.0), side(y, 1.0), side(y, -1.0), w].iter().all(|&[a, b, c, d]| {
        let [x, y, z] = middle;
        a * x + b * y + c * z + d >= -radius * length([a, b, c])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{PANELS, Scene};

    const FRAME: Duration = Duration::from_millis(10);
    const SECOND: Duration = Duration::from_secs(1);
    /// On a round ground of 25 m, and from where all of it is seen.
    const ON_TOP: Pose = Pose { at: [0.0, -26.5, 0.0], ..Pose::IDENTITY };
    const AFAR: Pose = Pose { at: [0.0, 2.0, -20.0], scale: [0.25; 3], ..Pose::IDENTITY };

    fn turned(pose: Pose, by: [f32; 3]) -> Pose {
        let Quat { w, x, y, z } = Quat::from_rotation_vector(by);
        Pose { turn: [x, y, z, w], ..pose }
    }

    fn moves(to: Pose, time: Duration) -> Seen {
        Seen { way: [(to, time)].into(), fades: false }
    }

    /// A sight that rests at this pose, and the time.
    fn at(pose: Pose) -> (Sight, Duration) {
        let mut sight = Sight::default();
        sight.becomes(Some(&moves(pose, SECOND)));
        sight.goes(10 * SECOND);
        assert!((sight.now(), sight.haze()) == ([pose; 2], 0.0) && !sight.goes_on());
        (sight, 10 * SECOND)
    }

    /// Where it is in each frame of so long.
    fn goes((sight, time): &mut (Sight, Duration), long: Duration) -> Vec<(Pose, f32)> {
        let frames = long.as_millis() / FRAME.as_millis();
        let frame = |_| {
            *time += FRAME;
            sight.goes(*time);
            (sight.now()[0], sight.haze())
        };
        (0..frames).map(frame).collect()
    }

    /// What is to be read goes as the world sets out, and comes once that is there, each within a moment.
    #[test]
    fn it_comes_to_rest_after_its_way() {
        let mut sight = at(ON_TOP);
        assert_eq!(sight.0.calm(), 1.0);
        sight.0.becomes(Some(&moves(AFAR, SECOND)));
        goes(&mut sight, CALMS / 2);
        assert!((0.3..0.7).contains(&sight.0.calm()));
        goes(&mut sight, SECOND / 2);
        assert_eq!(sight.0.calm(), 0.0);
        goes(&mut sight, SECOND * 2 / 5);
        assert!(!sight.0.goes_on() && sight.0.calm() < 0.2);
        goes(&mut sight, CALMS + FRAME);
        assert_eq!(sight.0.calm(), 1.0);
    }

    /// It follows places that come one by one softly, is at the last a moment later, and calm all along; and on a way
    /// from there it is not.
    #[test]
    fn it_follows() {
        let mut sight = at(AFAR);
        let mut way = Vec::new();
        for nth in 1..=50 {
            sight.0.becomes(Some(&moves(turned(AFAR, [0.0, 0.02 * nth as f32, 0.0]), Duration::ZERO)));
            way.extend(goes(&mut sight, 2 * FRAME));
        }
        way.extend(goes(&mut sight, FOLLOWS + FRAME));
        assert_eq!((sight.0.rests(), sight.0.calm()), (Some(turned(AFAR, [0.0, 1.0, 0.0])), 1.0));
        let steps: Vec<_> = way.windows(2).map(|two| between(&two[0].0, &two[1].0)).collect();
        let fast = way.windows(101).map(|way| between(&way[0].0, &way[100].0) / 100.0).fold(0.0, f32::max);
        assert!(steps.iter().all(|&step| step < 1.1 * fast), "{steps:?}");
        assert!(steps.windows(2).all(|two| (two[1] - two[0]).abs() < 0.3 * fast), "{steps:?}");
        sight.0.becomes(Some(&moves(AFAR, SECOND)));
        goes(&mut sight, SECOND / 2);
        assert_eq!(sight.0.calm(), 0.0);
        // Not through a haze: there is no place to be at while that comes.
        sight.0.becomes(Some(&Seen { fades: true, ..moves(ON_TOP, Duration::ZERO) }));
        goes(&mut sight, SECOND);
        assert_eq!(sight.0.rests(), Some(ON_TOP));
    }

    /// How far the eye is from the origin, in the world's own metres.
    fn over(pose: &Pose) -> f32 {
        length(pose.at) / pose.scale[0]
    }

    /// How far these are from each other, in all that a pose has.
    fn between(a: &Pose, b: &Pose) -> f32 {
        let [x, y] = [a, b].map(|pose| [pose.at, [0; 3].map(|_| 20.0 * pose.scale[0])]);
        let off = |n: usize| length([0, 1, 2].map(|c| x[n][c] - y[n][c]));
        off(0) + off(1) + 20.0 * length((turn(a) * turn(b).conjugate()).rotation_vector())
    }

    /// Who goes round a ground stays as high over it all the way, begins and ends slowly, and is half way after half
    /// of the time. As they rise from it and turn as well, both go on as one.
    #[test]
    fn it_goes_round_the_origin() {
        for turn in [[2.0, 0.0, 0.0], [1.0, -1.0, 2.0], [0.0, 0.0, 3.1]] {
            for to in [ON_TOP, AFAR] {
                let mut sight = at(ON_TOP);
                let to = turned(to, turn);
                sight.0.becomes(Some(&moves(to, SECOND)));
                assert!(sight.0.goes_on());
                // Of what is between the two, how much is done: by the turn, by the scale and by how high it is.
                let done = |pose: &Pose| {
                    let turned = length(super::turn(pose).rotation_vector()) / length(turn);
                    let part = |of: fn(&Pose) -> f32| (of(pose) - of(&ON_TOP)) / (of(&to) - of(&ON_TOP));
                    [turned, part(|pose| pose.scale[0].ln()), part(high)]
                        .map(|part| if part.is_nan() { turned } else { part })
                };
                // The first frame shows it as it was.
                let way = goes(&mut sight, SECOND + FRAME);
                assert!(between(&way[0].0, &ON_TOP) < 1e-3 && !sight.0.goes_on());
                let (low, up) = (over(&ON_TOP), over(&to));
                for (nth, (pose, haze)) in way.iter().enumerate() {
                    let through = nth as f32 / 100.0;
                    let is = through * through * (3.0 - 2.0 * through);
                    assert!((low - 1e-3..up + 1e-3).contains(&over(pose)) && *haze == 0.0, "{nth} {pose:?}");
                    if to.at == ON_TOP.at {
                        assert!((over(pose) - low).abs() < 1e-3 && length([pose.at[0], pose.at[2], 0.0]) < 1e-3);
                    }
                    assert!(done(pose).iter().all(|part| (part - is).abs() < 2e-3), "{nth} {:?} {is}", done(pose));
                }
                assert_eq!(way[100].0, to);
            }
        }
    }

    /// By a way of places it rises, goes round and comes down again: it passes each in its time, without a stop, and
    /// never lower than where it begins or ends.
    #[test]
    fn it_passes_the_places_of_its_way() {
        let half = SECOND / 2;
        let round = |pose, part: f32| turned(pose, [0.0, 0.0, 0.9 * part]);
        let up = Pose { at: [0.0, -5.0, -12.0], scale: [0.2; 3], ..Pose::IDENTITY };
        let places = [round(up, 0.3), round(up, 0.7), round(ON_TOP, 1.0)];
        let mut sight = at(ON_TOP);
        sight.0.becomes(Some(&Seen { way: places.map(|place| (place, half)).into(), fades: false }));
        assert_eq!(sight.0.now(), [ON_TOP, places[2]]);
        let way: Vec<_> = goes(&mut sight, 3 * half + FRAME).into_iter().map(|(pose, _)| pose).collect();
        for (nth, place) in places.iter().enumerate() {
            assert!(between(&way[50 * (nth + 1)], place) < 1e-2, "{nth} {:?}", way[50 * (nth + 1)]);
        }
        assert!(way[150] == places[2] && !sight.0.goes_on());
        assert!(way.iter().all(|pose| over(pose) > over(&ON_TOP) - 1e-3 && over(pose) < over(&up) + 1e-3));
        let turned = |pose: &Pose| length(super::turn(pose).rotation_vector());
        let turns: Vec<_> = way.windows(2).map(|two| turned(&two[1]) - turned(&two[0])).collect();
        let fastest = turns.iter().fold(0.0f32, |most, turn| most.max(*turn));
        assert!(turns[20..130].iter().all(|&turn| turn > 0.3 * fastest), "{turns:?}");
        let steps: Vec<_> = way.windows(2).map(|two| between(&two[0], &two[1])).collect();
        let fastest = steps.iter().fold(0.0f32, |most, step| most.max(*step));
        assert!(steps.windows(2).all(|two| (two[1] - two[0]).abs() < 0.12 * fastest), "{steps:?}");
        assert!(steps[0] < 0.1 * fastest && steps[149] < 0.1 * fastest);
        // However long a frame takes, it is where it is to be then.
        let mut sight = at(ON_TOP);
        sight.0.becomes(Some(&Seen { way: places.map(|place| (place, half)).into(), fades: false }));
        goes(&mut sight, FRAME);
        sight.1 += 119 * FRAME;
        assert!(between(&goes(&mut sight, FRAME)[0].0, &way[120]) < 1e-2);
    }

    /// Named anew on the way, it goes on from where it is, as fast as it was, and comes to the end in its time.
    #[test]
    fn it_goes_on_to_another_place_without_a_jump() {
        let others = [turned(ON_TOP, [0.0, 3.0, 1.0]), turned(AFAR, [2.5, 0.0, 0.0]), turned(ON_TOP, [-1.0, 0.0, 0.0])];
        for to in others {
            for after in [30, 50, 70] {
                let mut sight = at(turned(ON_TOP, [0.0, 0.0, 0.5]));
                sight.0.becomes(Some(&moves(turned(AFAR, [1.5, 0.5, 0.0]), SECOND)));
                let mut way = goes(&mut sight, after * FRAME);
                sight.0.becomes(Some(&moves(to, 2 * SECOND)));
                way.extend(goes(&mut sight, 2 * SECOND));
                assert_eq!((way[way.len() - 1].0, sight.0.goes_on()), (to, false));
                let steps: Vec<_> = way.windows(2).map(|two| between(&two[0].0, &two[1].0)).collect();
                let fastest = steps.iter().fold(0.0f32, |most, step| most.max(*step));
                let jump = steps.windows(2).map(|two| (two[1] - two[0]).abs()).fold(0.0, f32::max);
                assert!(jump < 0.12 * fastest, "{after}: {jump} of {fastest}");
            }
        }
    }

    /// However late it is called back as it comes down, it comes no lower than the lowest end.
    #[test]
    fn it_never_comes_into_the_ground() {
        let near = Pose { at: [0.0, -1.0, -40.0], scale: [1.5; 3], ..Pose::IDENTITY };
        for to in [ON_TOP, near] {
            for after in 1..100 {
                let mut sight = at(AFAR);
                sight.0.becomes(Some(&moves(to, SECOND)));
                goes(&mut sight, after * FRAME);
                sight.0.becomes(Some(&moves(turned(AFAR, [1.0, 0.0, 0.0]), 5 * SECOND)));
                let way = goes(&mut sight, 5 * SECOND);
                let least = way.iter().map(|(pose, _)| over(pose)).fold(f32::MAX, f32::min);
                assert!(least > over(&to) - 1e-2, "{after}: {least}");
            }
        }
    }

    /// An app that names another place each frame has it go no faster than it could anyway, and none that is no number;
    /// also with its origin at the eye and in it, where it is in no direction.
    #[test]
    fn it_stays_calm_whatever_is_named() {
        for ends in [[ON_TOP, turned(ON_TOP, [0.0, 0.0, PI])], [ON_TOP, AFAR], [Pose::IDENTITY, AFAR]] {
            let mut sight = at(ends[0]);
            let mut last = ends[0];
            for nth in 0..1000 {
                // By turns of one frame, and of some.
                let to = ends[if nth < 500 { nth % 2 } else { nth / 37 % 2 }];
                sight.0.becomes(Some(&moves(to, 3 * FRAME * 10)));
                let pose = goes(&mut sight, FRAME)[0].0;
                let step = between(&last, &pose);
                assert!(step < 0.1 * between(&ends[0], &ends[1]).max(80.0), "{nth}: {step} {pose:?}");
                last = pose;
            }
            goes(&mut sight, SECOND);
            assert!(!sight.0.goes_on() && ends.contains(&sight.0.now()[0]));
        }
    }

    /// Whatever ways are named and whenever, it is somewhere, no lower or higher, smaller or larger than at the ends
    /// named, and goes no faster than its cubics may; and it comes to the last end.
    #[test]
    fn it_stays_within_what_is_named() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1 << 24) as f32
        };
        for nth in 0..300 {
            let mut place = || {
                // Each third time along an axis or half round one: opposite ends too.
                let mut way = [0; 3].map(|_| random() - 0.5);
                if random() < 0.3 {
                    way = array::from_fn(|n| if n == nth % 3 { way[n].signum() } else { 0.0 });
                }
                let (scale, away) = (0.01 * 1e4f32.powf(random()), 0.03 * 1e4f32.powf(random()));
                let pose = Pose { at: way.map(|c| away * c / length(way)), scale: [scale; 3], ..Pose::IDENTITY };
                turned(pose, way.map(|c| PI * c))
            };
            let begins = place();
            let ways: Vec<Vec<_>> = (0..6).map(|nth| (0..=nth % 3).map(|_| place()).collect()).collect();
            let (mut sight, mut last) = (at(begins), begins);
            let mut within = sized(&begins).map(|is| [is; 2]);
            for way in ways {
                let way: Arc<[_]> =
                    way.into_iter().map(|to| (to, SECOND.mul_f32(0.3 * 16f32.powf(random())))).collect();
                for (to, _) in &*way {
                    within = array::from_fn(|n| [within[n][0].min(sized(to)[n]), within[n][1].max(sized(to)[n])]);
                }
                sight.0.becomes(Some(&Seen { way, fades: false }));
                for (pose, _) in goes(&mut sight, FRAME * (200.0 * random()) as u32) {
                    // The shortest way is of 30 frames.
                    const SHARE: f32 = 3.0 / 30.0;
                    for ((is, was), [least, most]) in sized(&pose).into_iter().zip(sized(&last)).zip(within) {
                        assert!((least - 1e-2..=most + 1e-2).contains(&is), "{nth}: {is} of {least} to {most}");
                        assert!((is - was).abs() <= SHARE * (most - least) + 1e-2, "{nth}: from {was} to {is}");
                    }
                    let turns = length((turn(&pose) * turn(&last).conjugate()).rotation_vector());
                    let round =
                        direction(last.at).zip(direction(pose.at)).filter(|_| high(&last).min(high(&pose)) > 0.2);
                    let round = round.map_or(0.0, |(was, is)| length(Quat::between(was, is).rotation_vector()));
                    assert!(
                        turns.max(round) < SHARE * 8.0 / 3.0 * PI,
                        "{nth}: turned by {turns}, gone round by {round}"
                    );
                    last = pose;
                }
            }
            let to = sight.0.now()[1];
            goes(&mut sight, 15 * SECOND);
            assert!(sight.0.now() == [to; 2] && !sight.0.goes_on(), "{nth}");
        }
    }

    /// The place changes while the haze hides all, half way; one named meanwhile waits for the next such moment.
    #[test]
    fn it_fades_over() {
        // Of frames that are no rounded part of it.
        const LONG: Duration = Duration::from_millis(1280);
        let mut sight = at(ON_TOP);
        sight.0.becomes(Some(&Seen { fades: true, ..moves(AFAR, LONG) }));
        let way = goes(&mut sight, LONG + FRAME);
        assert_eq!((way[0], way[128], sight.0.goes_on()), ((ON_TOP, 0.0), (AFAR, 0.0), false));
        let is_rising = |two: &[(Pose, f32)]| two[0].1 < two[1].1;
        assert!(way[..=64].windows(2).all(is_rising) && way[64] == (AFAR, 1.0) && !way[64..].windows(2).any(is_rising));
        assert!(way[..64].iter().all(|way| way.0 == ON_TOP) && way[64..].iter().all(|way| way.0 == AFAR));
        // Back as it still comes, then as it goes.
        let near = turned(ON_TOP, [1.0, 0.0, 0.0]);
        sight.0.becomes(Some(&Seen { fades: true, ..moves(ON_TOP, LONG) }));
        let mut way = goes(&mut sight, 80 * FRAME);
        sight.0.becomes(Some(&Seen { fades: true, ..moves(near, LONG) }));
        way.extend(goes(&mut sight, 2 * LONG));
        assert_eq!(way[way.len() - 1], (near, 0.0));
        for two in way.windows(2) {
            assert!((two[0].1 - two[1].1).abs() < 0.04 && (two[0].0 == two[1].0 || two[1].1 == 1.0), "{two:?}");
        }
        // One that is to move there meanwhile does, and the haze goes.
        sight.0.becomes(Some(&Seen { fades: true, ..moves(ON_TOP, LONG) }));
        goes(&mut sight, 40 * FRAME);
        sight.0.becomes(Some(&moves(AFAR, SECOND)));
        let way = goes(&mut sight, SECOND + FRAME);
        assert!(way[0].1 > 0.5 && way[60].1 == 0.0 && way.last() == Some(&(AFAR, 0.0)));
    }

    /// However long no frame was drawn, a way begins with the first that is. The same place named again is no news,
    /// and without any the origin is at the eye at once.
    #[test]
    fn it_begins_as_it_shows() {
        let mut sight = at(ON_TOP);
        sight.0.becomes(Some(&moves(AFAR, SECOND)));
        sight.1 += 1000 * SECOND;
        assert!(between(&goes(&mut sight, FRAME)[0].0, &ON_TOP) < 1e-3);
        goes(&mut sight, 50 * FRAME);
        let was = sight.0.now()[0];
        sight.0.becomes(Some(&Seen { fades: true, ..moves(AFAR, SECOND) }));
        assert!(goes(&mut sight, 50 * FRAME).iter().all(|&(pose, haze)| haze == 0.0 && pose != was));
        assert_eq!((sight.0.now(), sight.0.goes_on()), ([AFAR; 2], false));
        sight.0.becomes(Some(&Seen { fades: true, ..moves(ON_TOP, SECOND) }));
        goes(&mut sight, 40 * FRAME);
        sight.0.becomes(None);
        assert!((sight.0.now(), sight.0.haze()) == ([Pose::IDENTITY; 2], 0.0) && !sight.0.goes_on());
    }

    /// It rests where it was to be in the end, once no haze is before it, and nowhere on the way.
    #[test]
    fn it_rests_where_it_was_to_be() {
        let mut sight = at(ON_TOP);
        assert_eq!((sight.0.rests(), Sight::default().rests()), (Some(ON_TOP), None));
        for (to, fades) in [(AFAR, false), (ON_TOP, true)] {
            sight.0.becomes(Some(&Seen { fades, ..moves(to, SECOND) }));
            let went = (0..150).map(|_| (goes(&mut sight, FRAME), sight.0.rests(), sight.0.calm()));
            let (rests, calm): (Vec<_>, Vec<_>) = went.map(|(_, rests, calm)| (rests, calm)).unzip();
            let first = rests.iter().position(Option::is_some).unwrap();
            assert!((99..=102).contains(&first) && rests[first..].iter().all(|rests| *rests == Some(to)), "{first}");
            // What is to be read comes from then on.
            assert!(calm[first] == 0.0 && calm[first + 1] > 0.0, "{calm:?}");
        }
    }

    #[test]
    fn what_is_no_place_is_refused() {
        for pose in [
            None,
            Some(Pose { at: [0.0, f32::NAN, 0.0], ..AFAR }),
            Some(Pose { at: [0.0, 0.0, 1.1 * REACH], ..AFAR }),
            Some(Pose { turn: [0.0; 4], ..AFAR }),
            Some(Pose { scale: [f32::NAN; 3], ..AFAR }),
            Some(Pose { scale: [0.001; 3], ..AFAR }),
            Some(Pose { scale: [0.25, 0.25, 0.5], ..AFAR }),
        ] {
            assert!(checked(pose).is_err(), "{pose:?}");
        }
        assert_eq!(checked(Some(AFAR)), Ok(AFAR));
        let way = |places: &[_]| world::Seen { way: places.iter().map(|&pose| (pose, SECOND)).collect(), fades: true };
        assert_eq!(Seen::checked(&way(&[Some(AFAR)])), Ok(Seen { fades: true, ..moves(AFAR, SECOND) }));
        for refused in [&[][..], &[Some(AFAR); WAY + 1], &[Some(AFAR), None, Some(AFAR)]] {
            assert!(Seen::checked(&way(refused)).is_err(), "{refused:?}");
        }
    }

    /// No ball of which a point is in the view of an eye is left out, and few are drawn that have none.
    #[test]
    fn what_is_out_of_view_is_left_out() {
        let panels = [const { None }; PANELS];
        let numbers = |seed: f32| ((seed * 12.9898).sin() * 43_758.547).fract().abs();
        let size = [3840, 1080];
        let (mut shown, mut in_vain, mut left_out) = (0, 0, 0);
        for nth in 0..4000 {
            let [a, b, c, d, e] = array::from_fn(|n| numbers((5 * nth + n) as f32));
            let head = Quat::from_rotation_vector([a - 0.5, 6.0 * b, 0.5 * c]);
            let scene = Scene::new(Duration::ZERO, head, 0.8, Some(size), &panels);
            let radius = 0.2 + 5.0 * d * d;
            let middle = [30.0 * (numbers(nth as f32 + 0.5) - 0.5), 10.0 * (c - 0.5), 30.0 * (e - 0.5)];
            for eye in scene.eyes(size) {
                let is_in = |at: [f32; 3]| {
                    let [x, y, _, w] = array::from_fn(|n| {
                        (0..3).map(|c| eye.world_behind[c][n] * at[c]).sum::<f32>() + eye.world_behind[3][n]
                    });
                    w > 0.0 && x.abs() <= w && y.abs() <= w
                };
                let mut points = (0..2000).map(|n| {
                    let (up, round) = (1.0 - 2.0 * (n as f32 + 0.5) / 2000.0, 2.399_963 * n as f32);
                    let out = (1.0 - up * up).sqrt();
                    let to = [out * round.cos(), up, out * round.sin()];
                    array::from_fn(|c| middle[c] + radius * to[c])
                });
                match (points.any(is_in), shows(&eye.world_behind, middle, radius)) {
                    (true, shows) => {
                        assert!(shows, "{nth}");
                        shown += 1;
                    }
                    (false, true) => in_vain += 1,
                    (false, false) => left_out += 1,
                }
            }
        }
        assert!(shown > 500 && left_out > 4000 && 5 * in_vain < shown + left_out, "{shown} {in_vain} {left_out}");
    }
}
