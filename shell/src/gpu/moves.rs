//! How the things of a world move: each plays clips of its model, one going over into the next softly, or goes to a
//! place in one. What it plays goes by the clips' names, and how far it is in each by their length, so that it
//! goes on in another model.

use std::{f64::consts::PI, mem, time::Duration};

use ash::vk;
use glasses::Quat;
use models::{Clip, Key, Model, Part, Pose, TICKS};
use s4_conduit::{s4_protocol::NodeId, world::Plays};

use super::{Binding, sight::FOLLOWS};

/// How long one clip takes to go over into the next.
const SOFT: Duration = Duration::from_millis(300);
/// How many clips a thing is in at once at the most, as each has the thread of the frames reckon all its parts. An
/// app can name others faster than they go over: the next then waits until the last has.
const MOST: usize = 2;

/// What a thing plays, and how far it is in that.
#[derive(Default)]
pub struct Moves {
    /// As the app said it last, as far as it is begun.
    plays: Plays,
    /// Whether that has come to what is after its clip.
    after: bool,
    /// When it was drawn last.
    at: Duration,
    /// The clips that it is in, each going over the ones before it.
    layers: Vec<Layer>,
}

/// A clip that is played, or without a name the model at rest, as with a name that it doesn't have.
struct Layer {
    clip: Option<String>,
    /// How far in it, by its length: past 1 it is over, unless it repeats.
    through: f64,
    /// Where it goes to in place of playing. One that repeats is then as many rounds on as it went.
    held: Option<Held>,
    /// How much of it shows, but for the first, of which nothing is before.
    shows: f32,
}

/// The way to a place in a clip, all by the length of that and in seconds.
struct Held {
    /// The place, and the time to come there, as the app named them.
    at: (f64, Duration),
    from: f64,
    /// How fast it was there.
    speed: f64,
    /// How long it takes, and has taken.
    time: f64,
    past: f64,
}

impl Held {
    fn new(at: (f64, Duration), from: f64, speed: f64) -> Held {
        let (way, time) = (at.0 - from, at.1.max(FOLLOWS).as_secs_f64());
        // Any faster, or for any longer, it would go past the place and come back.
        let time = if way * speed > 0.0 { time.min(3.0 * way / speed) } else { time };
        Held { at, from, speed, time, past: 0.0 }
    }

    /// There already.
    fn there(at: (f64, Duration)) -> Held {
        Held { at, from: at.0, speed: 0.0, time: 0.0, past: 0.0 }
    }

    fn is_there(&self) -> bool {
        self.past >= self.time
    }

    /// Where it is, and how fast it goes: as fast as it was at first, and at rest in the end.
    fn now(&self) -> (f64, f64) {
        if self.is_there() {
            return (self.at.0, 0.0);
        }
        let (part, way) = (self.past / self.time, self.at.0 - self.from);
        let left = 1.0 - part;
        let through = self.from + way * part * part * (3.0 - 2.0 * part) + self.speed * self.past * left * left;
        (through, 6.0 * way * part * left / self.time + self.speed * left * (1.0 - 3.0 * part))
    }
}

impl Layer {
    fn of<'a>(&self, model: &'a Model) -> Option<&'a Clip> {
        model.clip(self.clip.as_deref()?)
    }

    /// The poses of the model's parts in it.
    fn poses(&self, model: &Model) -> Vec<Pose> {
        let mut poses: Vec<_> = model.parts.iter().map(|part| part.rest).collect();
        if let Some(clip) = self.of(model) {
            let through = if clip.repeats { self.through.rem_euclid(1.0) } else { self.through };
            let tick = through * f64::from(clip.length);
            for track in &clip.tracks {
                poses[usize::from(track.part)] = pose(&track.keys, clip, tick);
            }
        }
        poses
    }

    /// Goes on for so long.
    fn goes(&mut self, model: &Model, past: Duration) {
        if let Some(held) = &mut self.held {
            held.past += past.as_secs_f64();
            (self.through, _) = held.now();
        } else if let Some(clip) = self.of(model) {
            let through = self.through + past.div_duration_f64(length(clip));
            self.through = if clip.repeats { through % 1.0 } else { through };
        }
        self.shows += past.div_duration_f32(SOFT);
    }

    /// Goes to this place from now on, or without one plays on.
    fn holds(&mut self, model: &Model, at: Option<(f64, Duration)>) {
        if self.held.as_ref().map(|held| held.at) == at {
            return;
        }
        let Some(at) = at else {
            // What was before its start is there.
            let repeats = self.of(model).is_some_and(|clip| clip.repeats);
            self.through = if repeats { self.through.rem_euclid(1.0) } else { self.through.max(0.0) };
            return self.held = None;
        };
        let (from, speed) = match (&self.held, self.of(model)) {
            (Some(held), _) => held.now(),
            (None, Some(clip)) if clip.repeats || self.through < 1.0 => {
                let rounds = if clip.repeats { (at.0 - self.through).round() } else { 0.0 };
                (self.through + rounds, length(clip).as_secs_f64().recip())
            }
            (None, _) => (1.0, 0.0),
        };
        self.held = Some(Held::new(at, from, speed));
    }
}

impl Moves {
    /// The poses of the `model`'s parts at `time`, as the thing of this `node` `plays`: what it has begun goes
    /// on from when it was drawn last, and what is new to it begins now.
    pub fn poses(&mut self, node: NodeId, model: &Model, plays: &Plays, time: Duration) -> Vec<Pose> {
        let past = time.saturating_sub(mem::replace(&mut self.at, time));
        for layer in &mut self.layers {
            layer.goes(model, past);
        }
        // What is all gone over is over.
        let gone = self.layers.iter().rposition(|layer| layer.shows >= 1.0).unwrap_or_default();
        self.layers.drain(..gone);
        if self.layers.len() < MOST {
            self.begins(node, model, plays, past);
        }
        if let Some(last) = self.layers.last_mut().filter(|last| last.clip == plays.clip) {
            last.holds(model, plays.at);
        }
        let mut layers = self.layers.iter();
        let first = layers.next().map_or_else(Vec::new, |layer| layer.poses(model));
        layers.fold(first, |before, layer| {
            let shows = f64::from(layer.shows.min(1.0));
            // It begins and ends slowly.
            let part = 0.5 - 0.5 * (PI * shows).cos();
            before.iter().zip(layer.poses(model)).map(|(from, to)| between(from, &to, part as f32)).collect()
        })
    }

    /// Begins with what is next, if something is, `past` the last frame.
    fn begins(&mut self, node: NodeId, model: &Model, plays: &Plays, past: Duration) {
        let last = self.layers.last();
        let is_last = |clip: &Option<String>| last.is_some_and(|last| last.clip == *clip);
        let anew = last.is_none() || plays.again != self.plays.again;
        // How long the last is over, as far as it is.
        let over = last.and_then(|last| match last.of(model) {
            Some(clip) if clip.repeats || last.through < 1.0 => None,
            // Let go past its end it is over only now.
            Some(_) if last.held.is_some() => Some(Duration::ZERO),
            Some(clip) => Some(length(clip).mul_f64(last.through - 1.0)),
            None => Some(Duration::ZERO),
        });
        let then = plays.then.as_ref().filter(|_| plays.at.is_none());
        let back = self.after && plays.at.is_some();
        let (next, late) = if anew || back || plays.clip != self.plays.clip {
            self.after = false;
            ((anew || !is_last(&plays.clip)).then_some(&plays.clip), Duration::ZERO)
        } else if self.after {
            ((then.is_some() && !is_last(&plays.then)).then_some(&plays.then), Duration::ZERO)
        } else {
            self.after = over.is_some() && then.is_some();
            (self.after.then_some(&plays.then), over.unwrap_or_default().min(past))
        };
        if let Some(clip) = next.cloned() {
            // What repeats begins at another place in it for each thing, however alike their numbers are.
            let own = node.wrapping_mul(0x9e37_79b9_7f4a_7c15) as f64 / u64::MAX as f64;
            let held = plays.at.map(Held::there);
            let through = match (plays.at, clip.as_deref().and_then(|clip| model.clip(clip))) {
                (Some((place, _)), _) => place,
                (None, Some(clip)) if clip.repeats => (own + late.div_duration_f64(length(clip))) % 1.0,
                (None, Some(clip)) => late.div_duration_f64(length(clip)),
                (None, None) => 0.0,
            };
            self.layers.push(Layer { clip, through, held, shows: late.div_duration_f32(SOFT) });
        }
        if self.plays != *plays {
            self.plays = plays.clone();
        }
    }

    /// Whether another moment has other poses of the `model`, unless the app says something else.
    pub fn goes_on(&self, model: &Model) -> bool {
        let goes_on = |last: &Layer| match (&last.held, last.of(model)) {
            (Some(held), Some(_)) => !held.is_there(),
            (None, Some(clip)) => clip.repeats || last.through < 1.0,
            (_, None) => false,
        };
        self.layers.len() > 1 || self.layers.last().is_some_and(goes_on)
    }
}

fn length(clip: &Clip) -> Duration {
    Duration::from_secs(clip.length.into()) / TICKS.into()
}

/// The pose that these `keys` of a `clip` have at a `tick` of it, as `Clip` and `Track` say. There is one at least.
fn pose(keys: &[Key], clip: &Clip, tick: f64) -> Pose {
    let (first, last, length) = (&keys[0], &keys[keys.len() - 1], f64::from(clip.length));
    let at = |key: &Key| f64::from(key.tick);
    let next = keys.partition_point(|key| at(key) <= tick);
    let ((from, begins), (to, ends)) = match (keys[..next].last(), keys.get(next)) {
        (Some(from), Some(to)) => ((from, at(from)), (to, at(to))),
        (Some(from), None) if clip.repeats => ((from, at(from)), (first, at(first) + length)),
        (None, Some(to)) if clip.repeats => ((last, at(last) - length), (to, at(to))),
        (Some(key), None) | (None, Some(key)) => return key.pose,
        (None, None) => unreachable!("a part without a key"),
    };
    // Where there is no time between the two they are the same.
    between(&from.pose, &to.pose, ((tick - begins) / (ends - begins).max(1.0)) as f32)
}

/// So far, from 0 to 1, `from` the one `to` the other: it turns the shorter way.
fn between(from: &Pose, to: &Pose, part: f32) -> Pose {
    let mix = |from: f32, to: f32| from + part * (to - from);
    let three = |from: [f32; 3], to: [f32; 3]| [0, 1, 2].map(|n| mix(from[n], to[n]));
    // Opposite quaternions turn alike.
    let alike = from.turn.iter().zip(to.turn).map(|(from, to)| from * to).sum::<f32>();
    let [x, y, z, w] = [0, 1, 2, 3].map(|n| mix(from.turn[n], if alike < 0.0 { -to.turn[n] } else { to.turn[n] }));
    let Quat { w, x, y, z } = Quat { w, x, y, z }.normalized();
    Pose { at: three(from.at, to.at), turn: [x, y, z, w], scale: three(from.scale, to.scale) }
}

/// Where poses, each in the next, have what is in the first: the origin, and the axes from there.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Place {
    origin: [f32; 3],
    axes: [[f32; 3]; 3],
}

impl Place {
    /// For each instance, after three attributes of each corner.
    pub const BINDING: Binding<'static> = Binding {
        stride: size_of::<Place>(),
        rate: vk::VertexInputRate::INSTANCE,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Place, origin)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Place, axes)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Place, axes) + size_of::<[f32; 3]>()),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Place, axes) + size_of::<[[f32; 3]; 2]>()),
        ],
    };

    /// That of what has this pose in the first frame.
    pub fn new(pose: &Pose) -> Place {
        Place { origin: [0.0; 3], axes: Quat::IDENTITY.columns() }.of(pose)
    }

    /// Those of a model's `parts` in these `poses`, as it stands at `pose` here.
    pub fn all(&self, pose: &Pose, parts: &[Part], poses: impl IntoIterator<Item = Pose>) -> Vec<Place> {
        let stands = self.of(pose);
        let mut places: Vec<Place> = Vec::with_capacity(parts.len());
        for (part, pose) in parts.iter().zip(poses) {
            let under = part.parent.map_or(stands, |parent| places[usize::from(parent)]);
            places.push(under.of(&pose));
        }
        places
    }

    /// What has this place here.
    pub fn takes(&self, place: &Place) -> Place {
        Place { origin: self.at(place.origin), axes: place.axes.map(|axis| self.along(axis)) }
    }

    /// The place of what has this pose here.
    pub fn of(&self, pose: &Pose) -> Place {
        let ([x, y, z, w], mut axes) = (pose.turn, [[0.0; 3]; 3]);
        for ((axis, turned), scale) in axes.iter_mut().zip(Quat { w, x, y, z }.normalized().columns()).zip(pose.scale) {
            *axis = self.along(turned.map(|c| scale * c));
        }
        Place { origin: self.at(pose.at), axes }
    }

    pub fn at(&self, at: [f32; 3]) -> [f32; 3] {
        let from = self.along(at);
        [0, 1, 2].map(|n| self.origin[n] + from[n])
    }

    /// A plane of the frame that this is in, by what each axis and the origin have of it, as what is in this has it.
    pub fn plane(&self, [a, b, c, d]: [f32; 4]) -> [f32; 4] {
        let of = |[x, y, z]: [f32; 3]| a * x + b * y + c * z;
        let [x, y, z] = self.axes.map(of);
        [x, y, z, of(self.origin) + d]
    }

    pub fn along(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|n| x * self.axes[0][n] + y * self.axes[1][n] + z * self.axes[2][n])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use models::Track;

    use super::*;

    /// A clip that has part 1 so far to the right at these ticks.
    pub fn clip(name: &str, repeats: bool, length: u16, right: &[(u16, f32)]) -> Clip {
        let key = |&(tick, right)| Key { tick, pose: Pose { at: [right, 1.0, 0.0], ..Pose::IDENTITY } };
        let tracks = vec![Track { part: 1, keys: right.iter().map(key).collect() }];
        Clip { name: name.into(), length, repeats, tracks }
    }

    /// Of a part, and one that is 1 m above it and moves in clips of a second: over that `sway` never rests,
    /// `bow` holds its last pose from half of it on, and `point` has one.
    fn model() -> Model {
        let part = |parent, up| Part { parent, rest: Pose { at: [0.0, up, 0.0], ..Pose::IDENTITY }, role: None };
        let clips = vec![
            clip("sway", true, TICKS, &[(30, 0.0), (90, 1.0)]),
            clip("bow", false, TICKS, &[(0, 0.0), (60, 2.0)]),
            clip("point", false, TICKS, &[(40, 3.0)]),
        ];
        Model { parts: vec![part(None, 0.0), part(Some(0), 1.0)], groups: vec![], screens: vec![], clips }
    }

    fn plays(clip: &str, then: &str, again: u64) -> Plays {
        let [clip, then] = [clip, then].map(|name| (!name.is_empty()).then(|| name.to_owned()));
        Plays { clip, then, again, at: None }
    }

    /// Held so far through a clip, there after so many milliseconds.
    fn held(clip: &str, place: f64, millis: u64) -> Plays {
        Plays { at: Some((place, Duration::from_millis(millis))), ..plays(clip, "", 0) }
    }

    /// How far to the right part 1 is after so many `seconds`.
    fn right(moves: &mut Moves, model: &Model, plays: &Plays, seconds: f64) -> f32 {
        moves.poses(1, model, plays, Duration::from_secs_f64(seconds))[1].at[0]
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// Between two keys a part is as far as the time is, and before the first and after the last it stays; but
    /// what repeats goes on from its last to its first.
    #[test]
    fn a_clip_has_a_pose_at_each_moment() {
        let model = model();
        let at = |nth: usize, tick| pose(&model.clips[nth].tracks[0].keys, &model.clips[nth], tick).at[0];
        for (nth, tick, right) in [
            (0, 0.0, 0.5),
            (0, 30.0, 0.0),
            (0, 45.0, 0.25),
            (0, 105.0, 0.75),
            (1, 15.0, 0.5),
            (1, 60.0, 2.0),
            (1, 500.0, 2.0),
            (2, 0.0, 3.0),
            (2, 120.0, 3.0),
        ] {
            assert!(near(at(nth, tick), right), "{nth} {tick}: {}", at(nth, tick));
        }
        // One that has a key at its end and at its start has no time between the two.
        let whole = clip("", true, TICKS, &[(0, 1.0), (60, 2.0), (TICKS, 1.0)]);
        let at = |tick| pose(&whole.tracks[0].keys, &whole, tick).at[0];
        assert!(near(at(0.0), 1.0) && near(at(119.0), 1.0 + 1.0 / 60.0) && near(at(120.0), 1.0));
    }

    /// Between two poses a part turns the shorter way, whichever sign its quaternions have.
    #[test]
    fn a_part_turns_the_shorter_way() {
        let turned = |turn: f32, sign: f32| {
            let (sin, cos) = (turn / 2.0).sin_cos();
            Pose { turn: [0.0, sign * sin, 0.0, sign * cos], ..Pose::IDENTITY }
        };
        for sign in [1.0, -1.0] {
            let [_, y, _, w] = between(&turned(0.2, 1.0), &turned(1.0, sign), 0.5).turn;
            assert!(near(2.0 * y.atan2(w), 0.6));
        }
    }

    /// A clip plays from when it first shows, whatever its number; then comes the one after it, and that goes
    /// on. It is the same however long no frame was drawn.
    #[test]
    fn a_clip_plays_and_then_the_next() {
        let (model, plays) = (model(), plays("bow", "sway", 7));
        let [mut often, mut seldom] = [(); 2].map(|()| Moves::default());
        let began = 1000.0;
        assert!([&mut often, &mut seldom].map(|moves| right(moves, &model, &plays, began)) == [0.0; 2]);
        let at = |seconds: f64| began + seconds;
        for frame in 1..=600 {
            let (seconds, was) =
                (f64::from(frame) / 100.0, right(&mut often, &model, &plays, at(f64::from(frame) / 100.0)));
            if seconds <= 1.0 {
                assert!(near(was, (4.0 * seconds as f32).min(2.0)), "{seconds}: {was}");
            }
            assert!(often.goes_on(&model));
            // One that was hidden as it bowed, as it went over, or for long after.
            if [70, 120, 600].contains(&frame) {
                let was_not = right(&mut seldom, &model, &plays, at(seconds));
                assert!((was - was_not).abs() < 1e-3, "{seconds}: {was} {was_not}");
            }
        }
        assert!(often.layers.len() == 1 && often.layers[0].clip.as_deref() == Some("sway"));
    }

    /// One that ends holds its last pose, and doesn't move then. It plays again for another number, and for no
    /// other reason.
    #[test]
    fn a_clip_plays_again_for_another_number() {
        let (model, mut moves) = (model(), Moves::default());
        let mut right = |again, seconds| {
            let right = right(&mut moves, &model, &plays("bow", "", again), seconds);
            (right, moves.goes_on(&model))
        };
        right(3, 0.0);
        assert_eq!(right(3, 1.0), (2.0, false));
        assert_eq!(right(3, 9.0), (2.0, false));
        // It goes over into its own beginning.
        assert_eq!(right(4, 10.0), (2.0, true));
        assert!(near(right(4, 10.25).0, 1.0 + 0.0669873), "{:?}", right(4, 10.25));
        assert!(near(right(4, 10.4).0, 1.6));
        assert_eq!(right(4, 12.0), (2.0, false));
    }

    /// Whatever is named, and however fast, there is no jump, and only so much of it is in work.
    #[test]
    fn it_never_jumps() {
        let (model, mut moves) = (model(), Moves::default());
        let names = ["bow", "sway", "", "point", "none such"];
        let (mut last, mut state) = (0.0, 1u64);
        right(&mut moves, &model, &plays("", "", 0), 0.0);
        for frame in 1..20_000u64 {
            // At first another at each frame, and then more and more seldom.
            if frame % (1 + frame / 200) == 0 {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            }
            let name = |at: u32| names[(state >> at) as usize % names.len()];
            let at = (state >> 20 & 1 == 0).then(|| (((state >> 21) % 8) as f64 / 4.0 - 0.5, SOFT * 2));
            let plays = Plays { at, ..plays(name(33), name(45), state >> 60) };
            let now = right(&mut moves, &model, &plays, frame as f64 / 200.0);
            assert!((now - last).abs() < 0.13, "{frame}: {last} {now}");
            assert!(moves.layers.len() <= MOST);
            last = now;
        }
    }

    /// In another body it goes on from as far as it is, also where the clip is longer there; and where there is
    /// no such clip it rests.
    #[test]
    fn it_goes_on_in_another_body() {
        let (one, plays) = (model(), plays("sway", "", 0));
        let mut calm = one.clone();
        calm.clips[0] = clip("sway", true, 2 * TICKS, &[(60, 0.0), (180, 1.0)]);
        let mut moves = Moves::default();
        for nth in 0..100 {
            right(&mut moves, &one, &plays, f64::from(nth) / 60.0);
        }
        let before = right(&mut moves, &one, &plays, 2.0);
        assert!(near(right(&mut moves, &calm, &plays, 2.0), before));
        assert!((right(&mut moves, &calm, &plays, 2.02) - before).abs() < 0.021);
        assert!(moves.layers.len() == 1);
        calm.clips.clear();
        assert_eq!(right(&mut moves, &calm, &plays, 2.03), 0.0);
        assert!(!moves.goes_on(&calm));
    }

    /// As an app names the clip that plays already after its first, that goes on.
    #[test]
    fn what_plays_already_goes_on() {
        let (model, mut moves) = (model(), Moves::default());
        for frame in 0..=100 {
            right(&mut moves, &model, &plays("bow", "sway", 0), f64::from(frame) / 50.0);
        }
        right(&mut moves, &model, &plays("sway", "", 0), 2.02);
        assert_eq!(moves.layers.len(), 1);
        right(&mut moves, &model, &plays("sway", "bow", 1), 2.04);
        assert_eq!(moves.layers.len(), 2);
    }

    /// Held at a place it is there from the first, at rest. It goes to the next softly in its time, forwards or back,
    /// and what is before the start of a clip or after its end is at that.
    #[test]
    fn it_goes_to_a_place_in_its_clip() {
        let (model, mut moves) = (model(), Moves::default());
        let mut at = |place, millis, seconds| {
            let right = right(&mut moves, &model, &held("sway", place, millis), seconds);
            (right, moves.goes_on(&model))
        };
        assert_eq!(at(0.25, 400, 5.0), (0.0, false));
        for (place, begins, [from, to]) in [(0.75, 6.0, [0.0, 1.0]), (0.25, 7.0, [1.0, 0.0])] {
            for (past, part) in [(0.0, 0.0), (0.1, 0.15625), (0.2, 0.5), (0.3, 0.84375)] {
                let (right, goes_on) = at(place, 400, begins + past);
                assert!(near(right, from + part * (to - from)) && goes_on, "{place} {past}: {right}");
            }
            assert_eq!(at(place, 400, begins + 0.4), (to, false));
        }
        let mut moves = Moves::default();
        for (place, seconds, all) in [(1e6, 0.0, 2.0), (-1e6, 1.0, 2.0), (-1e6, 2.0, 0.0)] {
            assert_eq!(right(&mut moves, &model, &held("bow", place, 0), seconds), all);
        }
    }

    /// How far through its clip it is after so many `seconds`, if it is in one.
    fn through(moves: &mut Moves, plays: &Plays, seconds: f64) -> f64 {
        right(moves, &model(), plays, seconds);
        assert_eq!(moves.layers.len(), 1);
        moves.layers[0].through
    }

    /// Whole rounds of a ring are gone too. Named another place on its way, it goes on as fast as it was; and one that
    /// is too fast for a near place is there sooner, and never past it.
    #[test]
    fn it_goes_on_as_fast_to_the_next_place() {
        const FRAME: f64 = 1.0 / 60.0;
        let mut moves = Moves::default();
        through(&mut moves, &held("sway", 0.0, 0), 0.0);
        let (mut was, mut speed, mut back) = (0.0, 0.0, 0.0f64);
        for frame in 1..=240 {
            let (place, millis) = match frame {
                ..=20 => (3.5, 600),
                21..=40 => (5.0, 600),
                41..=60 => (5.02, 600),
                _ => (2.0, 900),
            };
            let now = through(&mut moves, &held("sway", place, millis), f64::from(frame) * FRAME);
            let next = (now - was) / FRAME;
            assert!((next - speed).abs() < 2.5, "{frame}: {speed} {next}");
            assert!(now < 5.02 + 1e-9);
            back = back.min(next);
            (was, speed) = (now, next);
        }
        assert!(was == 2.0 && back < -3.0);
        // A finger that comes to rest goes past nothing either, and what follows it is close behind.
        for frame in 1..=60 {
            let finger = 2.0 + 0.02 * f64::from(frame.min(40));
            let now = through(&mut moves, &held("sway", finger, 0), 4.0 + f64::from(frame) * FRAME);
            assert!(now >= was && now <= finger && finger - now < 0.08, "{frame}: {finger} {now}");
            was = now;
        }
        assert_eq!(was, 2.8);
    }

    /// Out of what it plays it goes the shorter way round, without a jump, and plays on from where it is held.
    #[test]
    fn what_plays_is_held_and_plays_on() {
        let mut moves = Moves::default();
        let began = through(&mut moves, &plays("sway", "", 0), 0.0);
        let place = (began + 0.7) % 1.0 + 40.0;
        let mut was = through(&mut moves, &held("sway", place, 500), 0.0);
        for frame in 1..=60 {
            let now = through(&mut moves, &held("sway", place, 500), f64::from(frame) / 100.0);
            // Whole rounds are none to see.
            let by = (now - was + 0.5).rem_euclid(1.0) - 0.5;
            assert!(by.abs() < 0.02, "{frame}: {was} {now}");
            was = now;
        }
        assert_eq!(was, place);
        assert!((through(&mut moves, &plays("sway", "", 0), 0.6) - place % 1.0).abs() < 1e-6);
        assert!((through(&mut moves, &plays("sway", "", 0), 0.7) - (place + 0.1) % 1.0).abs() < 1e-6);
        // What is after a clip waits as long as that is held, and also goes back to it.
        let (model, mut moves) = (model(), Moves::default());
        let both = |at| Plays { at, ..plays("bow", "sway", 0) };
        let held = both(Some((1.0, Duration::ZERO)));
        for seconds in 0..5 {
            assert_eq!(right(&mut moves, &model, &held, f64::from(seconds)), 2.0);
        }
        for (plays, clip) in [(&both(None), "sway"), (&held, "bow")] {
            for nth in 1..=2 {
                right(&mut moves, &model, plays, if clip == "sway" { 5.0 } else { 7.0 } + f64::from(nth));
            }
            assert!(moves.layers.len() == 1 && moves.layers[0].clip.as_deref() == Some(clip));
        }
        assert!(!moves.goes_on(&model));
    }

    /// Let go before its start a clip plays from there, and past its end what is after it begins, both without a jump
    /// however long it was held.
    #[test]
    fn what_is_held_past_an_end_is_let_go_at_that() {
        for (place, then, rights) in [(-3.0, "", [0.0, 0.2, 0.4]), (1.2, "none such", [2.0, 1.8660254, 1.5])] {
            let (model, mut moves) = (model(), Moves::default());
            let both = |at| Plays { at, ..plays("bow", then, 0) };
            for seconds in [0.0, 1.0] {
                right(&mut moves, &model, &both(Some((place, Duration::ZERO))), seconds);
            }
            assert!(!moves.goes_on(&model));
            for (after, expected) in [0.0, 0.05, 0.1].into_iter().zip(rights) {
                let right = right(&mut moves, &model, &both(None), 60.0 + after);
                assert!(near(right, expected), "{place} {after}: {right}");
            }
        }
    }

    /// Things that play the same are not all at the same moment of it.
    #[test]
    fn things_do_not_move_as_one() {
        let (model, plays) = (model(), plays("sway", "", 0));
        let mut through: Vec<_> = (1..=5)
            .map(|node| {
                let mut moves = Moves::default();
                moves.poses(node, &model, &plays, Duration::ZERO);
                moves.layers[0].through
            })
            .collect();
        through.sort_by(f64::total_cmp);
        let next = through.iter().skip(1).copied().chain([1.0 + through[0]]);
        assert!(through.iter().zip(next).all(|(one, next)| next - one > 0.1), "{through:?}");
    }

    /// A part is in the pose of the part that it moves with, and that in the thing's: scaled, turned, moved.
    #[test]
    fn a_part_moves_with_its_parent() {
        // A quarter turn to the left, and twice as large.
        let turn = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
        let stands = Pose { at: [3.0, 0.0, -5.0], turn, scale: [2.0; 3] };
        let model = model();
        let own = Pose { at: [0.0, 1.0, 0.0], scale: [1.0, 3.0, 1.0], ..Pose::IDENTITY };
        let places = Place::new(&Pose::IDENTITY).all(
            &stands,
            &model.parts,
            [Pose { at: [1.0, 0.0, 0.0], ..Pose::IDENTITY }, own],
        );
        for (place, at) in places.iter().zip([[3.2, 0.2, -7.2], [3.2, 2.6, -7.2]]) {
            assert!(place.at([0.1; 3]).iter().zip(at).all(|(a, b)| near(*a, b)), "{:?}", place.at([0.1; 3]));
        }
    }
}
