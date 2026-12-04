//! What the system remembers on `/qdos` of the MCU's firmware, and what it does
//! about what the companion reports, given that and the boot
//! (`docs/companion-firmware.md`, "Updates").

use serde::{Deserialize, Serialize};

/// The flashes an image gets until it is seen up: one more than one, so that a flash
/// cut short (a cable, a kill, a reset in the middle) is tried again, and few, so
/// that a board that never comes up costs two writes per image, not one every
/// respawn of the companion.
pub const BUDGET: u8 = 2;
/// How many images' counts are kept; the oldest is dropped. The carried image and
/// the last good one are all that count at a time.
const IMAGES_MAX: usize = 8;
/// The first byte of the record's file, before the postcard.
const FORMAT: u8 = 1;

pub type Identity = [u8; 32];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Flashes begun of each image since it was last seen up, oldest first.
    tries: Vec<(Identity, u8)>,
}

impl Record {
    /// The record in a file's bytes, or `None` if they are not one.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [FORMAT, rest @ ..] => match postcard::take_from_bytes(rest) {
                Ok((record, [])) => Some(record),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![FORMAT];
        bytes.extend(postcard::to_allocvec(self).expect("a record serialises"));
        bytes
    }

    /// Flashes begun of `image` since it was last seen up.
    pub fn tries(&self, image: Identity) -> u8 {
        self.tries.iter().find_map(|&(id, n)| (id == image).then_some(n)).unwrap_or(0)
    }

    /// One flash more of `image`; it becomes the newest, and the oldest beyond the
    /// bound is dropped.
    pub fn count(&mut self, image: Identity) {
        let n = self.tries(image).saturating_add(1);
        self.forget(image);
        self.tries.push((image, n));
        let over = self.tries.len().saturating_sub(IMAGES_MAX);
        self.tries.drain(..over);
    }

    /// `image` came up: its flashes are forgotten.
    pub fn forget(&mut self, image: Identity) {
        self.tries.retain(|&(id, _)| id != image);
    }
}

/// An image the system can have flashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Image {
    /// The one this system image carries.
    Carried,
    /// The copy on `/qdos` of the last one seen up.
    Good,
}

/// What the companion reported, or that it did not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The MCU's firmware said hello with this identity.
    Hello(Identity),
    /// No hello within the bound since the companion started, or since a flash
    /// failed.
    Quiet,
    /// The companion began a flash of the image it was given.
    Flashing(Image),
    /// It wrote and checked the image, and reset the chip into it.
    Flashed(Image),
    /// The flash failed.
    FlashFailed(Image),
    /// No hello within the bound since the image was flashed.
    Late(Image),
}

/// The boot, as far as the MCU's firmware goes.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// The identity of the firmware the image carries, if it carries one.
    pub carried: Option<Identity>,
    /// The identity of the last good copy on `/qdos`, if there is one.
    pub good: Option<Identity>,
    /// The SBC's slot has committed: no rollback can take this system image away.
    pub committed: bool,
    /// `/qdos/companion/manual` is there: firmware flashed by hand is left alone.
    pub manual: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing to do: it runs the carried firmware, or the outcome of a flash is
    /// awaited.
    Nothing,
    Flash(Image),
    /// A flash of the image began: one more, saved before anything else.
    Count(Image),
    /// The carried firmware is up: copied as the last good one, its flashes forgotten.
    Good,
    /// The last good firmware is up again after a flash: its flashes forgotten. The
    /// carried one failed.
    Up,
    /// The MCU does not run the carried firmware, and is left as it is.
    Leave(Left),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    NoFirmware,
    /// Not before the slot commits: a rollback would bring back another firmware.
    Uncommitted,
    Manual,
    /// The carried firmware used its flashes and never came up; there is no last
    /// good one that differs from it, it used its flashes too, or the MCU runs it.
    Failed,
}

/// What to do about `event`, given the `record` and the boot `now`.
pub fn decide(record: &Record, now: &Now, event: Event) -> Action {
    let running = match event {
        Event::Flashing(image) => return Action::Count(image),
        // The new firmware's hello, or its silence, decides.
        Event::Flashed(_) | Event::FlashFailed(_) => return Action::Nothing,
        Event::Hello(id) => Some(id),
        Event::Quiet | Event::Late(_) => None,
    };
    let Some(carried) = now.carried else { return Action::Leave(Left::NoFirmware) };
    if !now.committed {
        return Action::Leave(Left::Uncommitted);
    }
    if running == Some(carried) {
        let known = now.good == Some(carried) && record.tries(carried) == 0;
        return if known { Action::Nothing } else { Action::Good };
    }
    if now.manual {
        return Action::Leave(Left::Manual);
    }
    if record.tries(carried) < BUDGET {
        return Action::Flash(Image::Carried);
    }
    match now.good.filter(|&good| good != carried) {
        Some(good) if running == Some(good) && record.tries(good) > 0 => Action::Up,
        Some(good) if running != Some(good) && record.tries(good) < BUDGET => Action::Flash(Image::Good),
        _ => Action::Leave(Left::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Event::*;
    use Image::{Carried, Good as Kept};

    /// The carried image, the last good one, and another.
    const C: Identity = [1; 32];
    const G: Identity = [2; 32];
    const X: Identity = [3; 32];

    fn now(good: Option<Identity>) -> Now {
        Now { carried: Some(C), good, committed: true, manual: false }
    }

    fn tried(counts: &[(Identity, u8)]) -> Record {
        let mut record = Record::default();
        for &(id, n) in counts {
            (0..n).for_each(|_| record.count(id));
        }
        record
    }

    #[test]
    fn every_row() {
        let none = Record::default();
        let carried_spent = tried(&[(C, BUDGET)]);
        let both_spent = tried(&[(C, BUDGET), (G, BUDGET)]);
        let fell_back = tried(&[(C, BUDGET), (G, 1)]);
        let rows: &[(&str, Record, Now, Event, Action)] = &[
            // What the companion does: a flash is counted when it begins; its outcome
            // is told by the hello that follows, or the silence.
            ("a flash begins", none.clone(), now(None), Flashing(Carried), Count(Carried)),
            ("the last good one's flash begins", none.clone(), now(Some(G)), Flashing(Kept), Count(Kept)),
            ("flashed", none.clone(), now(None), Flashed(Carried), Nothing),
            ("the flash failed", none.clone(), now(None), FlashFailed(Carried), Nothing),
            // Nothing carried, nothing to do.
            ("no firmware carried", none.clone(), Now { carried: None, ..now(None) }, Hello(X), Leave(Left::NoFirmware)),
            ("no firmware carried, silent", none.clone(), Now { carried: None, ..now(None) }, Quiet, Leave(Left::NoFirmware)),
            // Before the commit, nothing at all.
            ("uncommitted", none.clone(), Now { committed: false, ..now(None) }, Hello(X), Leave(Left::Uncommitted)),
            ("uncommitted, silent", none.clone(), Now { committed: false, ..now(None) }, Quiet, Leave(Left::Uncommitted)),
            ("uncommitted, it runs the carried one", none.clone(), Now { committed: false, ..now(None) }, Hello(C), Leave(Left::Uncommitted)),
            // It runs the carried firmware.
            ("it runs the carried one, kept", none.clone(), now(Some(C)), Hello(C), Nothing),
            ("it runs the carried one, none kept", none.clone(), now(None), Hello(C), Good),
            ("it runs the carried one, another kept", none.clone(), now(Some(G)), Hello(C), Good),
            ("the carried one up after a flash", tried(&[(C, 1)]), now(Some(C)), Hello(C), Good),
            ("the carried one up after its last flash", carried_spent.clone(), now(Some(G)), Hello(C), Good),
            ("manual, it runs the carried one", none.clone(), Now { manual: true, ..now(None) }, Hello(C), Good),
            // Manual: nothing flashed.
            ("manual", none.clone(), Now { manual: true, ..now(None) }, Hello(X), Leave(Left::Manual)),
            ("manual, silent", none.clone(), Now { manual: true, ..now(None) }, Quiet, Leave(Left::Manual)),
            // Another firmware, or none: the carried one, within its budget.
            ("another", none.clone(), now(None), Hello(X), Flash(Carried)),
            ("silent", none.clone(), now(None), Quiet, Flash(Carried)),
            ("the last good one, an update", none.clone(), now(Some(G)), Hello(G), Flash(Carried)),
            ("the last good one, an update, a stale count", tried(&[(G, 1)]), now(Some(G)), Hello(G), Flash(Carried)),
            ("still another after a flash", tried(&[(C, 1)]), now(None), Hello(X), Flash(Carried)),
            ("silent after a flash", tried(&[(C, 1)]), now(None), Late(Carried), Flash(Carried)),
            ("silent after a failed flash", tried(&[(C, 1)]), now(None), Quiet, Flash(Carried)),
            // Its budget used: the last good one, if it differs, within its own.
            ("spent, none kept", carried_spent.clone(), now(None), Hello(X), Leave(Left::Failed)),
            ("spent, none kept, silent", carried_spent.clone(), now(None), Late(Carried), Leave(Left::Failed)),
            ("spent, the carried one kept", carried_spent.clone(), now(Some(C)), Quiet, Leave(Left::Failed)),
            ("spent, another kept", carried_spent.clone(), now(Some(G)), Hello(X), Flash(Kept)),
            ("spent, another kept, silent", carried_spent.clone(), now(Some(G)), Late(Carried), Flash(Kept)),
            ("the last good one silent after its flash", fell_back.clone(), now(Some(G)), Late(Kept), Flash(Kept)),
            ("the last good one up after its flash", fell_back.clone(), now(Some(G)), Hello(G), Up),
            ("the last good one runs", carried_spent.clone(), now(Some(G)), Hello(G), Leave(Left::Failed)),
            ("both spent", both_spent.clone(), now(Some(G)), Hello(X), Leave(Left::Failed)),
            ("both spent, silent", both_spent.clone(), now(Some(G)), Late(Kept), Leave(Left::Failed)),
            ("both spent, the last good one up late", both_spent, now(Some(G)), Hello(G), Up),
        ];
        for (name, record, now, event, expected) in rows {
            assert_eq!(decide(record, now, *event), *expected, "{name}");
        }
    }

    #[test]
    fn counts_are_kept_per_image_and_bounded_oldest_out() {
        let mut record = Record::default();
        for n in 0..IMAGES_MAX as u8 + 2 {
            record.count([n; 32]);
        }
        assert_eq!(record.tries([0; 32]), 0, "the oldest was dropped");
        assert_eq!(record.tries([1; 32]), 0);
        assert_eq!(record.tries([2; 32]), 1);
        // A count makes it the newest.
        record.count([2; 32]);
        record.count([20; 32]);
        assert_eq!(record.tries([2; 32]), 2);
        assert_eq!(record.tries([3; 32]), 0);
        record.forget([2; 32]);
        assert_eq!(record.tries([2; 32]), 0);
        for _ in 0..300 {
            record.count([4; 32]);
        }
        assert_eq!(record.tries([4; 32]), u8::MAX);
    }

    #[test]
    fn a_record_round_trips() {
        let record = tried(&[(C, 2), (G, 1)]);
        let bytes = record.encode();
        assert_eq!(bytes[0], FORMAT);
        assert_eq!(Record::decode(&bytes), Some(record));
        assert_eq!(Record::decode(&Record::default().encode()), Some(Record::default()));
    }

    #[test]
    fn a_record_that_does_not_decode_is_none() {
        let bytes = tried(&[(C, 2)]).encode();
        assert_eq!(Record::decode(&[]), None);
        assert_eq!(Record::decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Record::decode(&[&bytes[..], &[0]].concat()), None, "a byte after it");
        assert_eq!(Record::decode(&[&[2], &bytes[1..]].concat()), None, "another format");
        assert_eq!(Record::decode(&[FORMAT, 0xff, 0xff, 0xff]), None);
    }
}
