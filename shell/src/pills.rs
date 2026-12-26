//! Which scrolls across of a view have their pills shown. A pill at a side is over what one may want to read,
//! and is of use only to who is at its scroll ([`panels::Layout::attended`]). So those of the others fade away,
//! but only after a moment, for a look past them to leave them as they are, and come back at once: also
//! for that moment as a key scrolls one that the user is not at.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    time::{Duration, Instant},
};

use panels::{Part, Target};
use s4_conduit::s4_protocol::NodeId;

use crate::scene::FADES;

/// How long the pills of a scroll stay once the user is elsewhere.
const STAYS: Duration = Duration::from_millis(700);

/// The pills of each scroll that has any.
#[derive(Default)]
pub struct Pills(BTreeMap<NodeId, Shows>);

/// Whether those of a scroll show.
#[derive(Default)]
struct Shows {
    gone: bool,
    /// When they are to go, if the user is elsewhere.
    goes: Option<Instant>,
    /// When they are all there, if they came back.
    there: Option<Instant>,
}

impl Pills {
    /// Takes it that by `now` these scrolls have pills, that the user is at those `attended`, and that a
    /// key has just `scrolled` one: whether a pill is to come or to go.
    pub fn watch(
        &mut self,
        scrolls: BTreeSet<NodeId>,
        attended: &BTreeSet<NodeId>,
        scrolled: Option<NodeId>,
        now: Instant,
    ) -> bool {
        self.0.retain(|scroll, _| scrolls.contains(scroll));
        let mut turned = false;
        for scroll in scrolls {
            let pills = self.0.entry(scroll).or_default();
            let here = attended.contains(&scroll);
            if here || scrolled == Some(scroll) {
                pills.goes = None;
                if mem::take(&mut pills.gone) {
                    pills.there = Some(now + FADES);
                    turned = true;
                }
            }
            if !here && !pills.gone && now >= *pills.goes.get_or_insert(now + STAYS) {
                *pills = Shows { gone: true, ..Shows::default() };
                turned = true;
            }
        }
        turned
    }

    /// When the next are to go, if any are.
    pub fn goes(&self) -> Option<Instant> {
        self.0.values().filter_map(|pills| pills.goes).min()
    }

    /// Whether those of `scroll` are to be seen.
    pub fn shows(&self, scroll: NodeId) -> bool {
        self.0.get(&scroll).is_none_or(|pills| !pills.gone)
    }

    /// Whether the select, made `at` a time, was of `target` as far as the user saw: not if that is a
    /// pill that was gone, or only on its way back.
    pub fn takes(&self, target: Target, at: Instant) -> bool {
        let Part::Scroll(_) = target.part else { return true };
        self.0.get(&target.node).is_none_or(|pills| !pills.gone && pills.there.is_none_or(|there| at >= there))
    }
}

#[cfg(test)]
mod tests {
    use panels::Way;

    use super::*;

    /// The pills of the scrolls that the user is not at go after a while, once, and not for a look past
    /// them, whatever the user is at besides; they come back at once, and take a press once they are all
    /// there.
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
            // Those of the one left first go first.
            (8 * stays, &[1, 2], true, [true, true]),
            (9 * stays, &[1], false, [true, true]),
            (10 * stays - 1, &[], false, [true, true]),
            (10 * stays, &[], true, [true, false]),
            (11 * stays - 1, &[], true, [false, false]),
        ] {
            let attended = attended.iter().copied().collect();
            assert_eq!(pills.watch([1, 2].into(), &attended, None, after(ms)), turns, "{ms}");
            assert_eq!([1, 2].map(|scroll| pills.shows(scroll)), shows, "{ms}");
        }
        assert_eq!(pills.goes(), None);
        pills.watch([1, 2].into(), &[2].into(), None, after(12 * stays));
        let there = 12 * stays + FADES.as_millis() as u64;
        let pill = |node| Target { node, part: Part::Scroll(Way::Down) };
        assert_eq!([there - 1, there].map(|ms| pills.takes(pill(2), after(ms))), [false, true]);
        assert!(!pills.takes(pill(1), after(there)));
        // One that is there takes it, whatever else comes back.
        pills.watch([1, 2].into(), &[1, 2].into(), None, after(13 * stays));
        assert_eq!([1, 2].map(|node| pills.takes(pill(node), after(13 * stays))), [false, true]);
        assert!(pills.takes(Target { node: 1, part: Part::Whole }, start));
    }

    /// The pills of a scroll that a key scrolls from elsewhere come back, and go again after a while.
    #[test]
    fn pills_show_as_a_key_scrolls() {
        let start = Instant::now();
        let mut pills = Pills::default();
        for (stays, scrolled, turns, shows) in [
            (0, None, false, true),
            (1, None, true, false),
            (2, Some(1), true, true),
            (3, Some(1), false, true),
            (4, None, true, false),
            (5, None, false, false),
        ] {
            let now = start + stays * STAYS;
            assert_eq!(pills.watch([1].into(), &[].into(), scrolled, now), turns, "{stays}");
            assert_eq!((pills.shows(1), pills.goes().is_some()), (shows, shows), "{stays}");
        }
    }
}
