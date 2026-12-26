//! A world sways a little about a screen in it that shows a view, as if who looks into a window moved their head: that
//! has one picture for both eyes, in which what is behind an opening looks deep only as it goes past the edge of that.

use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

use glasses::Quat;
use models::Pose;
use s4_conduit::s4_protocol::NodeId;

use super::moves::Place;
use crate::scene::Leans;

/// How far round the screen the eye seems to go at the most.
const MOST: f32 = 2.7_f32.to_radians();
/// How long the swing takes with that a screen opens, to one side, to the other and back: as slow as someone who looks
/// around.
const SWINGS: Duration = Duration::from_secs(3);
/// How fast it goes where it is to be, as a power of e in a second: it is there in some 0.7 s.
const FAST: f32 = 8.0;
/// How near that it is there, and how slow it is then: less than any pixel shows.
const THERE: f32 = 1e-3;
/// How much of a view shows for its screen to open, and to stay so: one that hovers about either doesn't swing again.
const OPENS: [f32; 2] = [0.6, 0.3];
/// The longest between two frames in which it goes on, as it may have been at rest.
const LONGEST: Duration = Duration::from_millis(50);

#[derive(Default)]
pub struct Sway {
    /// How far right and up the eye is, to how far it goes at the `MOST`, and how fast it goes.
    at: [f32; 2],
    speed: [f32; 2],
    /// How much of its swing it had, from 0 to 1, since a screen opened, if one did.
    swung: Option<f32>,
    /// The screen that it sways about, if that is still there: its thing, and which of the screens of that it is; and
    /// where its middle is from the eye, or was last.
    on: Option<(NodeId, u8)>,
    about: [f32; 3],
    goes_on: bool,
    /// When it was drawn last.
    drawn: Duration,
}

impl Sway {
    /// Goes on until `time`, as who looks at it `leans`: about the middle of the screen that has a view, `on` which it
    /// is, if there is one. So much of it `shows` to them, of 1. If that is another screen than before, it first comes
    /// to rest about the last.
    pub fn goes(&mut self, time: Duration, leans: Option<Leans>, on: Option<((NodeId, u8), [f32; 3])>, shows: f32) {
        let past = time.saturating_sub(self.drawn).min(LONGEST);
        self.drawn = time;
        let rests = self.at == [0.0; 2] && self.swing() == 0.0;
        let on = on.filter(|(screen, _)| rests || self.on.as_ref() == Some(screen));
        if on.is_some_and(|(screen, _)| self.on != Some(screen)) {
            // That one opens now, also if the last did just before.
            self.swung = None;
        }
        self.on = on.map(|(screen, _)| screen);
        self.about = on.map_or(self.about, |(_, middle)| middle);
        if leans == Some(Leans::Holds) {
            (self.speed, self.goes_on) = ([0.0; 2], false);
            return;
        }
        let is_open = shows > OPENS[usize::from(self.swung.is_some())];
        let leans = leans.filter(|_| on.is_some() && is_open);
        if leans.is_none() {
            // From where the swing has it.
            self.at[0] += self.swing();
        }
        self.swung = leans.map(|_| self.swung.unwrap_or(0.0));
        let swings = self.swung.as_mut().is_some_and(|swung| {
            *swung = (*swung + past.div_duration_f32(SWINGS)).min(1.0);
            *swung < 1.0
        });
        let to = match leans {
            Some(Leans::To(to)) if !swings => to,
            _ => [0.0; 2],
        };
        // As a spring that is damped just so that it doesn't go too far.
        let (past, left) = (past.as_secs_f32(), (-FAST * past.as_secs_f32()).exp());
        let mut is_there = true;
        for ((at, speed), to) in self.at.iter_mut().zip(&mut self.speed).zip(to) {
            let off = *at - to;
            let pull = *speed + FAST * off;
            (*at, *speed) = (to + (off + pull * past) * left, (*speed - FAST * pull * past) * left);
            if (*at - to).abs().max(speed.abs()) < THERE {
                (*at, *speed) = (to, 0.0);
            }
            is_there &= *at == to;
        }
        self.goes_on = swings || !is_there;
    }

    /// Whether the next frame has it elsewhere.
    pub fn goes_on(&self) -> bool {
        self.goes_on
    }

    /// How far right the swing has it: it sets out and comes back softly, and goes as far as 1 at the most.
    fn swing(&self) -> f32 {
        let swung = self.swung.filter(|&swung| swung < 1.0).unwrap_or(0.0);
        1.3 * (TAU * swung).sin() * (PI * swung).sin()
    }

    /// Where it takes what is anywhere in the world, if anywhere else, so that the screen's middle stays.
    pub fn takes(&self) -> Option<Place> {
        let ([right, up], about) = ([self.at[0] + self.swing(), self.at[1]], self.about);
        // Across the way to it, level.
        let [x, _, z] = about;
        let level = x.hypot(z);
        if [right, up] == [0.0; 2] || level < THERE {
            return None;
        }
        let Quat { w, x, y, z } =
            Quat::from_rotation_vector([-z / level * up, -right, x / level * up].map(|c| MOST * c));
        let turned = Quat { w, x, y, z }.rotate(about);
        let at = [0, 1, 2].map(|n| about[n] - turned[n]);
        Some(Place::new(&Pose { at, turn: [x, y, z, w], ..Pose::IDENTITY }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(10);
    const ABOUT: [f32; 3] = [0.3, -0.2, -2.0];
    const SCREEN: (NodeId, u8) = (7, 0);
    const MIDDLE: Option<Leans> = Some(Leans::To([0.0; 2]));

    /// So many frames on, how far right the eye went round the screen, and up, in each, to the `MOST`.
    fn goes(sway: &mut Sway, frames: usize, leans: Option<Leans>, is_open: bool) -> Vec<[f32; 2]> {
        let frame = |_| {
            sway.goes(sway.drawn + FRAME, leans, is_open.then_some((SCREEN, ABOUT)), 1.0);
            // What is nearer than the screen goes the other way.
            let near = ABOUT.map(|c| c / 2.0);
            let goes = sway.takes().map_or([0.0; 3], |place| {
                let middle = place.at(ABOUT);
                assert!((0..3).all(|n| (middle[n] - ABOUT[n]).abs() < 1e-5), "its middle stays: {middle:?}");
                let to = place.at(near);
                [0, 1, 2].map(|n| to[n] - near[n])
            });
            [0, 1].map(|n| -goes[n] / (MOST * (ABOUT[0].hypot(ABOUT[2]) / 2.0)))
        };
        (0..frames).map(frame).collect()
    }

    fn ends(is: &[[f32; 2]], [right, up]: [f32; 2]) {
        let last = is.last().unwrap();
        assert!((last[0] - right).abs() < 0.05 && (last[1] - up).abs() < 0.05, "{last:?}, not {right} {up}");
    }

    /// As a screen opens it swings once, to either side as far, softly, and rests; and again only with the next.
    #[test]
    fn it_swings_as_a_screen_opens() {
        let mut sway = Sway::default();
        goes(&mut sway, 10, MIDDLE, false);
        assert!(!sway.goes_on());
        for _ in 0..2 {
            let swing = goes(&mut sway, 310, MIDDLE, true);
            let rights = || swing.iter().map(|[right, _]| *right);
            let (least, most) = (rights().fold(0.0, f32::min), rights().fold(0.0, f32::max));
            assert!((0.9..1.05).contains(&most) && (-1.05..-0.9).contains(&least), "{least} to {most}");
            assert!(swing.windows(2).all(|two| (two[1][0] - two[0][0]).abs() < 0.04), "{swing:?}");
            assert!(!sway.goes_on() && sway.takes().is_none());
            assert!(goes(&mut sway, 100, MIDDLE, true).iter().all(|at| *at == [0.0; 2]));
            goes(&mut sway, 1, MIDDLE, false);
        }
    }

    /// It goes to where they lean, softly, and rests there; and back as the screen closes, or motion is off.
    #[test]
    fn it_leans() {
        let mut sway = Sway::default();
        goes(&mut sway, 310, MIDDLE, true);
        for (leans, is_open, to) in [
            (Some(Leans::To([1.0, 0.0])), true, [1.0, 0.0]),
            (Some(Leans::To([-0.5, 1.0])), true, [-0.5, 1.0]),
            (Some(Leans::To([-0.5, 1.0])), false, [0.0; 2]),
        ] {
            let way = goes(&mut sway, 150, leans, is_open);
            ends(&way, to);
            assert!(way.windows(2).all(|two| (0..2).all(|n| (two[1][n] - two[0][n]).abs() < 0.07)), "{way:?}");
            assert!(!sway.goes_on());
        }
        goes(&mut sway, 400, Some(Leans::To([1.0; 2])), true);
        ends(&goes(&mut sway, 150, None, true), [0.0; 2]);
        assert!(!sway.goes_on() && sway.takes().is_none());
    }

    /// Under a finger nothing moves, in the midst of a swing too, which goes on once that is lifted.
    #[test]
    fn it_holds_still() {
        let mut sway = Sway::default();
        let at = *goes(&mut sway, 60, MIDDLE, true).last().unwrap();
        assert!(at[0] > 0.5);
        assert!(goes(&mut sway, 500, Some(Leans::Holds), true).iter().all(|held| *held == at));
        assert!(!sway.goes_on());
        let on = goes(&mut sway, 250, MIDDLE, true);
        assert!((on[0][0] - at[0]).abs() < 0.04 && on.iter().any(|at| at[0] < -0.9), "{on:?}");
        ends(&on, [0.0; 2]);
    }

    /// As the view goes to another screen while they lean, or comes back elsewhere after a while without one, the world
    /// comes to rest where it was before it sways about that: nothing in it jumps. The same screen is followed.
    #[test]
    fn it_goes_to_another_screen_softly() {
        const THERE: [f32; 3] = [2.0, 0.0, -3.0];
        let right = Some(Leans::To([1.0, 0.0]));
        for (screen, without) in [((8, 0), 0), ((7, 1), 0), ((8, 0), 2), (SCREEN, 2)] {
            for shows in [1.0, 0.0] {
                let mut sway = Sway::default();
                goes(&mut sway, 500, right, true);
                goes(&mut sway, without, right, false);
                let far = [0.0, 0.0, -4.0];
                let at = |sway: &Sway| sway.takes().map_or(far, |place| place.at(far));
                let mut last = at(&sway);
                for _ in 0..600 {
                    sway.goes(sway.drawn + FRAME, right, Some((screen, THERE)), shows);
                    let now = at(&sway);
                    let went = (0..3).map(|n| (now[n] - last[n]).powi(2)).sum::<f32>().sqrt();
                    assert!(went < 0.01, "{screen:?} {without} {shows}: {went}");
                    last = now;
                }
                assert_eq!((sway.about, sway.takes().is_some()), (THERE, shows == 1.0));
            }
        }
        // At rest it swings about the next at once, as about the first.
        let mut sway = Sway::default();
        goes(&mut sway, 500, MIDDLE, true);
        assert!(!sway.goes_on());
        sway.goes(sway.drawn + FRAME, MIDDLE, Some(((8, 0), THERE)), 1.0);
        assert!(sway.goes_on() && sway.about == THERE);
        let far = (0..600).filter_map(|_| {
            sway.goes(sway.drawn + FRAME, MIDDLE, Some(((8, 0), THERE)), 1.0);
            sway.goes_on().then(|| sway.swing().abs())
        });
        assert!((0.9..1.01).contains(&far.fold(0.0, f32::max)));
        let mut sway = Sway::default();
        goes(&mut sway, 500, right, true);
        sway.goes(sway.drawn + FRAME, right, Some((SCREEN, THERE)), 1.0);
        assert_eq!((sway.about, sway.at), (THERE, [1.0, 0.0]));
    }

    /// A view that is hardly to be read, now more and now less, swings once.
    #[test]
    fn a_view_that_hovers_swings_once() {
        let mut sway = Sway::default();
        let swings = |sway: &mut Sway, shows: f32| {
            // For somewhat longer than it takes.
            (0..310).fold(false, |swings, _| {
                sway.goes(sway.drawn + FRAME, MIDDLE, Some((SCREEN, ABOUT)), shows);
                sway.goes_on() || swings
            })
        };
        assert_eq!([0.5, 0.7, 0.4, 0.5, 0.7].map(|shows| swings(&mut sway, shows)), [false, true, false, false, false]);
        assert_eq!([0.2, 0.7].map(|shows| swings(&mut sway, shows)), [false, true]);
    }

    /// Nothing jumps as the view goes in the midst of a swing, or the user wants no motion by then.
    #[test]
    fn a_swing_ends_softly() {
        for (leans, is_open) in [(None, true), (MIDDLE, false)] {
            let mut sway = Sway::default();
            let at = *goes(&mut sway, 60, MIDDLE, true).last().unwrap();
            let back = goes(&mut sway, 150, leans, is_open);
            assert!(at[0] - back[0][0] < 0.07 && back.windows(2).all(|two| two[0][0] - two[1][0] < 0.07), "{back:?}");
            ends(&back, [0.0; 2]);
            assert!(!sway.goes_on());
        }
    }
}
