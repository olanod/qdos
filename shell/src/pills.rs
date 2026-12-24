//! Which scrolls of a view have their pills shown. A pill is over what one may want to read, and is of
//! use only to who is at its scroll ([`panels::Layout::attended`]). So those of the others fade away,
//! but only after a moment, for a look past them to leave them as they are, and come back at once.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use panels::{Part, Target};
use s4_conduit::s4_protocol::NodeId;

use crate::scene::FADES;

/// How long the pills stay once the user is elsewhere.
const STAYS: Duration = Duration::from_millis(700);

/// The pills gone, by their scroll, and those that are to go.
#[derive(Default)]
pub struct Pills {
    gone: BTreeSet<NodeId>,
    /// The scrolls with pills that the user is not at, and when those not gone go.
    left: BTreeSet<NodeId>,
    goes: Option<Instant>,
    /// When what came back last is all there.
    there: Option<Instant>,
}

impl Pills {
    /// Takes it that by `now` these scrolls have pills, and that the user is at those `attended`: whether
    /// a pill is to come or to go.
    pub fn watch(&mut self, scrolls: BTreeSet<NodeId>, attended: &BTreeSet<NodeId>, now: Instant) -> bool {
        self.gone.retain(|node| scrolls.contains(node));
        let gone = self.gone.len();
        self.gone.retain(|node| !attended.contains(node));
        let comes = self.gone.len() < gone;
        if comes {
            self.there = Some(now + FADES);
        }
        let left = &scrolls - attended;
        if left != self.left {
            self.goes = (!left.is_subset(&self.gone)).then(|| now + STAYS);
            self.left = left;
        }
        let goes = self.goes.take_if(|at| now >= *at).is_some();
        if goes {
            self.gone.clone_from(&self.left);
        }
        comes || goes
    }

    /// When the next are to go, if any are.
    pub fn goes(&self) -> Option<Instant> {
        self.goes
    }

    /// Whether those of `scroll` are to be seen.
    pub fn shows(&self, scroll: NodeId) -> bool {
        !self.gone.contains(&scroll)
    }

    /// Whether the select, made `at` a time, was of `target` as far as the user saw: not if that is a
    /// pill that was gone, or only on its way back. It has that come.
    pub fn takes(&self, target: Target, at: Instant) -> bool {
        !matches!(target.part, Part::Scroll(_)) || self.shows(target.node) && self.there.is_none_or(|there| at >= there)
    }
}

#[cfg(test)]
mod tests {
    use panels::Way;

    use super::*;

    /// The pills of the scrolls that the user is not at go after a while, once, and not for a look past
    /// them; they come back at once, and take a press once they are all there.
    #[test]
    fn pills_go_after_a_while_and_come_at_once() {
        let (start, stays) = (Instant::now(), STAYS.as_millis() as u64);
        let after = |ms| start + Duration::from_millis(ms);
        let mut pills = Pills::default();
        for (ms, attended, turns, shows) in [
            (0, &[1][..], false, [true, true]),
            (stays - 1, &[1], false, [true, true]),
            (stays, &[1], true, [true, false]),
            (3 * stays, &[1], false, [true, false]),
            (4 * stays, &[], false, [true, false]),
            (5 * stays - 1, &[1], false, [true, false]),
            (6 * stays, &[2], true, [true, true]),
            (7 * stays - 1, &[2], false, [true, true]),
            (7 * stays, &[2], true, [false, true]),
        ] {
            let attended = attended.iter().copied().collect();
            assert_eq!(pills.watch([1, 2].into(), &attended, after(ms)), turns, "{ms}");
            assert_eq!([1, 2].map(|scroll| pills.shows(scroll)), shows, "{ms}");
        }
        assert_eq!(pills.goes(), None);
        let there = 6 * stays + FADES.as_millis() as u64;
        let pill = |node| Target { node, part: Part::Scroll(Way::Down) };
        assert_eq!([there - 1, there].map(|ms| pills.takes(pill(2), after(ms))), [false, true]);
        assert!(!pills.takes(pill(1), after(there)));
        assert!(pills.takes(Target { node: 1, part: Part::Whole }, start));
    }
}
