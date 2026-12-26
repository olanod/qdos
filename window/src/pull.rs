//! How far and how fast the user pulls at the world, by whatever they do it with.

use std::{
    array, mem,
    time::{Duration, Instant},
};

use s4_conduit::world::Pull;

/// How fast it goes as they let go is by the last so long of it, and no less, as a window may be told of all of a pull
/// at once.
const LAST: Duration = Duration::from_millis(100);
const LEAST: Duration = Duration::from_millis(50);

/// A pull that goes on.
pub struct Pulling {
    /// How far it went by when: since `LAST`, and once before.
    went: Vec<(Instant, [f32; 3])>,
    /// Whether that is more than was told.
    is_news: bool,
    /// When it is over, unless it goes on; none if the user will let go.
    pub until: Option<Instant>,
}

impl Pulling {
    pub fn new(now: Instant) -> Pulling {
        Pulling { went: vec![(now, [0.0; 3])], is_news: false, until: None }
    }

    pub fn by(&self) -> [f32; 3] {
        self.went.last().map_or([0.0; 3], |&(_, by)| by)
    }

    /// It went so much further.
    pub fn goes(&mut self, further: [f32; 3], now: Instant) {
        let by = self.by();
        self.went.push((now, array::from_fn(|n| by[n] + further[n])));
        self.forgets(now);
        self.is_news = true;
    }

    /// Forgets what is not of the last of it.
    fn forgets(&mut self, now: Instant) {
        let old = self.went.iter().skip(1).take_while(|&&(at, _)| at + LAST <= now).count();
        self.went.drain(..old);
    }

    /// What there is to tell of it, if it went on since.
    pub fn news(&mut self) -> Option<Pull> {
        mem::take(&mut self.is_news).then(|| Pull { by: self.by().into(), speed: None })
    }

    /// All of it, which ends as fast as it was, or else at rest.
    pub fn ends(mut self, goes_on: bool, now: Instant) -> Pull {
        self.forgets(now);
        let by = self.by();
        let lately = self.went.first().filter(|_| goes_on).map(|&(at, was)| {
            let seconds = (now - at).clamp(LEAST, LAST).as_secs_f32();
            array::from_fn(|n| (by[n] - was[n]) / seconds)
        });
        Pull { by: by.into(), speed: Some(lately.unwrap_or([0.0; 3]).into()) }
    }
}

#[cfg(test)]
mod tests {
    use s4_conduit::world::Move;

    use super::*;

    /// It ends as fast as it went at last, however much of it is told at once, and at rest if it was held there.
    #[test]
    fn it_ends_as_fast_as_it_went() {
        let slower = [vec![(20, 0.5); 3], vec![(20, 0.1); 5]].concat();
        for (steps, held, fast) in [
            (vec![(10, 0.1); 30], 0, 10.0),
            (slower, 0, 5.0),
            (vec![(0, 1.0)], 0, 20.0),
            (vec![(400, 1.0)], 0, 10.0),
            (vec![(10, 0.1); 30], 100, 0.0),
        ] {
            let mut now = Instant::now();
            let (mut pull, all) = (Pulling::new(now), steps.iter().map(|&(_, by)| by).sum::<f32>());
            for (after, by) in steps {
                now += Duration::from_millis(after);
                pull.goes([by, 0.0, -by], now);
                assert!(pull.news().is_some_and(|pull| pull.speed.is_none()) && pull.news().is_none());
            }
            let Pull { by, speed } = pull.ends(true, now + Duration::from_millis(held));
            for (is, of) in [(by, all), (speed.unwrap(), fast)] {
                let off = [is.right - of, is.up, is.nearer + of];
                assert!(off.iter().all(|off| off.abs() < 1e-3), "{is:?} {of}");
            }
        }
        let mut pull = Pulling::new(Instant::now());
        pull.goes([1.0; 3], Instant::now());
        assert_eq!(pull.ends(false, Instant::now()), Pull { by: [1.0; 3].into(), speed: Some(Move::default()) });
    }
}
