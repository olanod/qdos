//! What the updater remembers on `/qdos`, and what it does with a boot or a bundle
//! given that and the boot state (`docs/how-it-works.md`, "Updates").

use bootstate::{Slot, State};
use serde::{Deserialize, Serialize};

/// How many trials a bundle gets before it is marked failed.
pub const ATTEMPTS: u8 = 3;
/// How many failed bundles are remembered; the oldest is dropped.
const FAILED_MAX: usize = 8;

/// A bundle: the hash of its signed message, and its version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub id: [u8; 32],
    pub version: u64,
}

/// A bundle written, or being written, to a slot that has not committed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub bundle: Bundle,
    pub image_len: u64,
    pub image_sha256: [u8; 32],
    #[serde(with = "slot")]
    pub target: Slot,
    pub phase: Phase,
    /// Trials that ran and did not commit.
    pub attempts: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// The slot is being written: until it is armed, it may have no first block.
    Writing,
    /// The slot holds the image, and the arm was planned with this `seq`.
    Armed { seq: u32 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The bundle slots A and B hold, where known.
    pub holds: [Option<Bundle>; 2],
    pub pending: Option<Pending>,
    /// Bundles whose image does not fit the slot, or whose trials failed, oldest
    /// first: no copy of one of these can install.
    pub failed: Vec<[u8; 32]>,
}

impl Record {
    pub fn holds(&self, slot: Slot) -> Option<Bundle> {
        self.holds[at(slot)]
    }

    pub fn set_holds(&mut self, slot: Slot, bundle: Option<Bundle>) {
        self.holds[at(slot)] = bundle;
    }

    /// `slot` does not hold what this says it does.
    pub fn forget(&mut self, slot: Slot) {
        self.set_holds(slot, None);
        self.pending.take_if(|pending| pending.target == slot);
    }

    /// Puts `id` on the failed list, dropping the oldest beyond its bound.
    pub fn fail(&mut self, id: [u8; 32]) {
        self.failed.retain(|failed| *failed != id);
        self.failed.push(id);
        let over = self.failed.len().saturating_sub(FAILED_MAX);
        self.failed.drain(..over);
    }
}

/// The boot, as the updater sees it.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// The slot the boot script booted.
    pub running: Slot,
    /// The current state copy; `None` when both are lost.
    pub state: Option<State>,
    /// Booted with `qd.trial` or `qd.state=lost`, and not committed since.
    pub uncommitted: bool,
    /// Booted a slot that was not the committed one without either, a fallback, and
    /// committed it since: the slot fallen back from did not load.
    pub fell_back: bool,
}

impl Now {
    /// A trial, in the widest sense: the other slot is the fallback, and is not written.
    fn trial(&self) -> bool {
        self.uncommitted || self.state.is_none_or(|state| state.slot != self.running)
    }
}

/// What to do about the pending install once the root is mounted, and again once
/// this boot committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boot {
    Nothing,
    /// The pending write was cut short, so the slot has no first block: forget it.
    Drop,
    /// The pending slot was committed: it holds the bundle.
    Landed,
    /// Check the pending slot against the image's hash and arm it again, with this
    /// many trials used.
    Rearm { attempts: u8 },
    /// The pending bundle used its last trial: it is marked failed.
    GiveUp,
}

/// What to do about a bundle whose header verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Write the bundle to this slot and arm it.
    Install(Slot),
    /// Ignored: a trial is running.
    Trial,
    /// Ignored: it failed before.
    Failed,
    /// Ignored: the slot holds the bundle already, or it is pending there.
    In(Slot),
}

/// The pending install in `record` against the boot `now`.
pub fn reconcile(record: &Record, now: &Now) -> Boot {
    let (Some(pending), Some(state)) = (&record.pending, now.state) else {
        // Nothing pending; or the state is lost, and the commit writes it afresh first.
        return Boot::Nothing;
    };
    // Also in a trial: a committed slot that did not load is no news of the bundle.
    if state.slot == pending.target {
        return Boot::Landed;
    }
    if now.trial() {
        return Boot::Nothing;
    }
    let Phase::Armed { seq } = pending.phase else {
        return Boot::Drop;
    };
    if state.seq.get() < seq {
        // The arm never reached the state, or lost state was written afresh since:
        // no trial is known to have run.
        Boot::Rearm { attempts: pending.attempts }
    } else if state.next == pending.target {
        // U-Boot has not consumed it yet.
        Boot::Nothing
    } else if pending.attempts.saturating_add(1) < ATTEMPTS {
        // Consumed, or overwritten, and not committed: a trial was used.
        Boot::Rearm { attempts: pending.attempts + 1 }
    } else {
        Boot::GiveUp
    }
}

/// The slot this boot fell back from and committed over, and the bundle the `record`
/// says it holds, if any: it did not load, so that is not known any more. Without
/// this, the bundle would be refused as already there, for ever.
pub fn fell_back_from(record: &Record, now: &Now) -> Option<(Slot, Bundle)> {
    let other = other(now.running);
    record.holds(other).filter(|_| now.fell_back).map(|held| (other, held))
}

/// What to do about `bundle`, given the `record` and the boot `now`.
pub fn offer(record: &Record, now: &Now, bundle: Bundle) -> Offer {
    let other = other(now.running);
    let pending_there = record.pending.as_ref().is_some_and(|p| p.bundle.id == bundle.id && p.target == other);
    let holds = |slot| record.holds(slot).is_some_and(|held| held.id == bundle.id);
    if now.trial() {
        Offer::Trial
    } else if record.failed.contains(&bundle.id) {
        Offer::Failed
    } else if pending_there || holds(other) {
        Offer::In(other)
    } else if holds(now.running) {
        Offer::In(now.running)
    } else {
        Offer::Install(other)
    }
}

pub fn other(slot: Slot) -> Slot {
    match slot {
        Slot::A => Slot::B,
        Slot::B => Slot::A,
    }
}

fn at(slot: Slot) -> usize {
    match slot {
        Slot::A => 0,
        Slot::B => 1,
    }
}

/// A slot in the record: one byte, 0 for A and 1 for B.
mod slot {
    use bootstate::Slot;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(slot: &Slot, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(super::at(*slot) as u8)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Slot, D::Error> {
        match u8::deserialize(d)? {
            0 => Ok(Slot::A),
            1 => Ok(Slot::B),
            n => Err(D::Error::custom(format_args!("slot {n}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::storage::{decode, encode};
    use bootstate::Seq;
    use Boot::*;
    use Slot::{A, B};

    const X: Bundle = Bundle { id: [1; 32], version: 7 };
    const Y: Bundle = Bundle { id: [2; 32], version: 3 };

    fn state(seq: u32, slot: Slot, next: Slot) -> Option<State> {
        Some(State { seq: Seq::new(seq).unwrap(), slot, next })
    }

    fn pending(target: Slot, phase: Phase, attempts: u8) -> Record {
        let pending = Pending { bundle: X, image_len: 4096, image_sha256: [9; 32], target, phase, attempts };
        Record { pending: Some(pending), ..Record::default() }
    }

    fn now(running: Slot, state: Option<State>, uncommitted: bool) -> Now {
        Now { running, state, uncommitted, fell_back: false }
    }

    /// B armed at seq 5 from A, committed at 4.
    const ARMED: Phase = Phase::Armed { seq: 5 };

    #[test]
    fn a_boot_reconciles_the_pending_install() {
        let rows: &[(&str, Record, Now, Boot)] = &[
            ("nothing pending", Record::default(), now(A, state(4, A, A), false), Nothing),
            ("cut while writing", pending(B, Phase::Writing, 0), now(A, state(4, A, A), false), Drop),
            ("the arm was lost", pending(B, ARMED, 0), now(A, state(4, A, A), false), Rearm { attempts: 0 }),
            ("lost again, attempts kept", pending(B, ARMED, 1), now(A, state(4, A, A), false), Rearm { attempts: 1 }),
            ("armed, not consumed", pending(B, ARMED, 0), now(A, state(5, A, B), false), Nothing),
            ("armed, U-Boot could not consume", pending(B, ARMED, 1), now(A, state(5, A, B), false), Nothing),
            ("the trial ran, did not commit", pending(B, ARMED, 0), now(A, state(6, A, A), false), Rearm { attempts: 1 }),
            ("the second trial too", pending(B, ARMED, 1), now(A, state(8, A, A), false), Rearm { attempts: 2 }),
            ("the third trial too", pending(B, ARMED, 2), now(A, state(10, A, A), false), GiveUp),
            ("the arm overwritten at its seq", pending(B, ARMED, 0), now(A, state(5, A, A), false), Rearm { attempts: 1 }),
            ("in the trial, before its commit", pending(B, ARMED, 0), now(B, state(6, A, A), true), Nothing),
            ("in the trial, after its commit", pending(B, ARMED, 0), now(B, state(7, B, B), false), Landed),
            ("committed, the record not yet told", pending(B, ARMED, 0), now(B, state(7, B, B), false), Landed),
            ("committed, then fallen back from", pending(B, ARMED, 0), now(A, state(7, B, B), false), Landed),
            ("state lost", pending(B, ARMED, 0), now(A, None, true), Nothing),
            ("state lost and committed afresh", pending(B, ARMED, 0), now(A, state(1, A, A), false), Rearm { attempts: 0 }),
            ("cut while writing, in a trial", pending(B, Phase::Writing, 0), now(A, state(6, A, A), true), Nothing),
            ("cut while writing, then committed", pending(B, Phase::Writing, 0), now(B, state(6, B, B), false), Landed),
            ("running the uncommitted slot, no qd.trial", pending(B, ARMED, 0), now(B, state(6, A, A), false), Nothing),
            ("a qd.trial boot", pending(A, Phase::Armed { seq: 5 }, 0), now(B, state(6, B, B), true), Nothing),
        ];
        for (name, record, now, expected) in rows {
            assert_eq!(reconcile(record, now), *expected, "{name}");
        }
    }

    #[test]
    fn a_bundle_is_installed_once_and_never_during_a_trial() {
        let failed = Record { failed: vec![[0; 32], X.id], ..Record::default() };
        let in_b = Record { holds: [Some(Y), Some(X)], ..Record::default() };
        let in_a = Record { holds: [Some(X), Some(Y)], ..Record::default() };
        let other_pending = Record { pending: Some(Pending { bundle: Y, ..pending(B, ARMED, 0).pending.unwrap() }), ..Record::default() };
        let committed_a = now(A, state(4, A, A), false);
        let rows: &[(&str, Record, Now, Offer)] = &[
            ("a new bundle", Record::default(), committed_a, Offer::Install(B)),
            ("running B", Record::default(), now(B, state(4, B, B), false), Offer::Install(A)),
            ("in a trial", Record::default(), now(B, state(6, A, A), true), Offer::Trial),
            ("in a trial without qd.trial", Record::default(), now(A, state(6, B, B), false), Offer::Trial),
            ("in a trial, committed already", Record::default(), now(B, state(7, B, B), true), Offer::Trial),
            ("state lost", Record::default(), now(A, None, true), Offer::Trial),
            ("failed before", failed, committed_a, Offer::Failed),
            ("failed, in a trial", Record { failed: vec![X.id], ..Record::default() }, now(B, state(6, A, A), true), Offer::Trial),
            ("the other slot holds it", in_b.clone(), committed_a, Offer::In(B)),
            ("pending in the other slot", pending(B, ARMED, 0), committed_a, Offer::In(B)),
            ("being written there", pending(B, Phase::Writing, 0), committed_a, Offer::In(B)),
            ("the running slot holds it", in_b, now(B, state(7, B, B), false), Offer::In(B)),
            ("the running slot holds it, A", in_a, committed_a, Offer::In(A)),
            ("another bundle is pending", other_pending, committed_a, Offer::Install(B)),
        ];
        for (name, record, now, expected) in rows {
            assert_eq!(offer(record, now, X), *expected, "{name}");
        }
    }

    /// Committed B, which held X, did not load: A ran without `qd.trial` and committed.
    #[test]
    fn a_fallback_forgets_what_the_slot_fallen_back_from_holds() {
        let in_b = Record { holds: [Some(Y), Some(X)], ..Record::default() };
        let fell_back = Now { fell_back: true, ..now(A, state(8, A, A), false) };
        let rows: &[(&str, Record, Now, Option<(Slot, Bundle)>)] = &[
            ("fallen back from B", in_b.clone(), fell_back, Some((B, X))),
            ("fallen back, B's bundle not known", Record { holds: [Some(Y), None], ..Record::default() }, fell_back, None),
            ("a trial of A committed: B still holds X", in_b.clone(), now(A, state(8, A, A), false), None),
            ("lost state committed afresh", in_b.clone(), now(A, state(1, A, A), false), None),
            ("not committed yet", in_b, now(A, state(7, B, B), false), None),
        ];
        for (name, record, now, expected) in rows {
            assert_eq!(fell_back_from(record, now), *expected, "{name}");
        }
        // The bundle is then offered afresh, not refused as in B.
        let mut record = Record { holds: [Some(Y), Some(X)], ..Record::default() };
        let (slot, _) = fell_back_from(&record, &fell_back).unwrap();
        record.set_holds(slot, None);
        assert_eq!(offer(&record, &fell_back, X), Offer::Install(B));
    }

    /// Anything else decodes to none: the bytes are storage's format, a byte, and
    /// the record in postcard, which the system's other records share.
    #[test]
    fn a_record_round_trips_and_nothing_else_decodes() {
        let mut record = pending(B, ARMED, 2);
        record.holds = [Some(Y), None];
        record.fail([3; 32]);
        let bytes = encode(&record);
        assert_eq!(bytes[0], 1, "the format");
        assert_eq!(decode::<Record>(&bytes), Some(record));
        assert_eq!(decode::<Record>(&encode(&Record::default())), Some(Record::default()));

        let bytes = encode(&pending(B, Phase::Writing, 0));
        assert_eq!(decode::<Record>(&[]), None);
        assert_eq!(decode::<Record>(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode::<Record>(&[&bytes[..], &[0]].concat()), None, "a byte after it");
        assert_eq!(decode::<Record>(&[&[2], &bytes[1..]].concat()), None, "another format");
        // Slot 2 does not exist. The target follows the format, two empty holds, the
        // option's tag, the id, the version, the length (two bytes of varint) and the hash.
        let target = 1 + 2 + 1 + 32 + 1 + 2 + 32;
        let mut bad = bytes.clone();
        assert_eq!(bad[target], 1);
        bad[target] = 2;
        assert_eq!(decode::<Record>(&bad), None);
        bad[target] = 1;
        assert_eq!(decode::<Record>(&bad).unwrap().pending.unwrap().target, B);
        assert_eq!(decode::<Record>(&[1, 0xff, 0xff, 0xff]), None);
    }

    /// A bundle that both slots had is offered until neither is said to hold it.
    #[test]
    fn a_bundle_the_slots_lost_is_installed_again() {
        let now = now(A, state(1, A, A), false);
        let mut record = Record { holds: [Some(X), None], ..pending(B, ARMED, 0) };
        assert_eq!(offer(&record, &now, X), Offer::In(B));
        record.forget(B);
        assert_eq!(offer(&record, &now, X), Offer::In(A));
        record.forget(A);
        assert_eq!((offer(&record, &now, X), record), (Offer::Install(B), Record::default()));
    }

    #[test]
    fn the_failed_list_is_bounded_oldest_out() {
        let mut record = Record::default();
        for n in 0..FAILED_MAX as u8 + 3 {
            record.fail([n; 32]);
        }
        record.fail([5; 32]);
        let expected: Vec<_> = (3..FAILED_MAX as u8 + 3).filter(|&n| n != 5).chain([5]).map(|n| [n; 32]).collect();
        assert_eq!(record.failed, expected);
    }
}
