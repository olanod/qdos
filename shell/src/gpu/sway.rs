//! A world sways a little about a screen in it that shows a view, as if who looks into a window moved their head: that
//! has one picture for both eyes, in which what is behind an opening looks deep only as it goes past the edge of that.

use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

use glasses::Quat;
use models::Pose;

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
/// The longest between two frames in which it goes on, as it may have been at rest.
const LONGEST: Duration = Duration::from_millis(50);

#[derive(Default)]
pub struct Sway {
    /// How far right and up the eye is, to how far it goes at the `MOST`, and how fast it goes.
    at: [f32; 2],
    speed: [f32; 2],
    /// How much of its swing it had, from 0 to 1, since a screen opened, if one did.
    swung: Option<f32>,
    /// Where the middle of the screen is from the eye, or was as there was one last.
    about: [f32; 3],
    goes_on: bool,
    /// When it was drawn last.
    drawn: Duration,
}

impl Sway {
    /// Goes on until `time`, as who looks at it `leans`: about the middle of a screen that shows a view, if there is one,
    /// and that `is_open` if they can read it.
    pub fn goes(&mut self, time: Duration, leans: Option<Leans>, about: Option<[f32; 3]>, is_open: bool) {
        let past = time.saturating_sub(self.drawn).min(LONGEST);
        self.drawn = time;
        self.about = about.unwrap_or(self.about);
        if leans == Some(Leans::Holds) {
            (self.speed, self.goes_on) = ([0.0; 2], false);
            return;
        }
        let leans = leans.filter(|_| is_open);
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
    const MIDDLE: Option<Leans> = Some(Leans::To([0.0; 2]));

    /// So many frames on, how far right the eye went round the screen, and up, in each, to the `MOST`.
    fn goes(sway: &mut Sway, frames: usize, leans: Option<Leans>, is_open: bool) -> Vec<[f32; 2]> {
        let frame = |_| {
            sway.goes(sway.drawn + FRAME, leans, is_open.then_some(ABOUT), is_open);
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
