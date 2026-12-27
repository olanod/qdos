//! How the battery of a PiSugar 3 is, from what its registers say. Reading one of them, over I2C, is up to the
//! caller, and nothing here can write one.
//!
//! What it says isn't to be relied on. One register in eight or so is not read while the board works, now and then one
//! is read wrongly, and what it measures jumps by up to 180 mV from one time to the next. So only the middle one of
//! several voltages counts, and what most readings say of the charger. Its own percentage goes by the same voltage, and
//! is no use: at 60 % the battery was nearly empty.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{collections::VecDeque, thread::sleep, time::Duration};

// How long a charge lasts, by the voltage in mV. All of this comes from one run of one battery on an A7Z in ordinary
// use, 59 minutes from full to 3482 mV, after which it had some 5 more with nothing running: a second run can correct
// it here. A lighter load keeps the voltage higher.

/// Below each, a tenth less of the time is left than above it: 90 % below the first, and 10 % below the last.
const TENTHS: [u16; 9] = [4160, 4080, 3980, 3900, 3840, 3800, 3770, 3740, 3700];
/// It is low from here on, 7 minutes before the end of that run, until it is at `NOT_LOW` or on the charger.
const LOW: u16 = 3650;
const NOT_LOW: u16 = 3750;
/// It is empty from here on, until it is above `NOT_EMPTY` or on the charger: with nothing running, that battery had
/// some 3 minutes left. How long it has under load wasn't tried.
const EMPTY: u16 = 3450;
const NOT_EMPTY: u16 = 3500;
/// As the load gets lighter the voltage rises: only by more than this is more left.
const RISES: u16 = 50;

/// What a battery can have.
const POSSIBLE: std::ops::RangeInclusive<u16> = 2500..=4500;

/// The registers: whether power comes in, in bit 7, and goes out to the board, in bit 5; and the voltage's high and low
/// byte.
const CONTROL: u8 = 0x02;
const CHARGER: u8 = 1 << 7;
const OUTPUT: u8 = 1 << 5;
const VOLTAGE: [u8; 2] = [0x22, 0x23];

/// How often a register is asked for until it is read, with a pause after each failure.
const TRIES: usize = 10;
const PAUSE: Duration = Duration::from_millis(10);

/// How often it is to be looked at while it isn't low. Not more often, as the kernel writes each error of the bus to the
/// console.
pub const EVERY: Duration = Duration::from_secs(15);
/// How many of the last readings say whether it is low or on the charger; before that nothing is said.
const FEW: usize = 5;
/// And how many say how much is left, and that it isn't low any more: `EVERY` so often 4 minutes of them, or that would
/// go up and down with the load.
const MANY: usize = 16;
/// After so many looks in a row without a reading there is no battery.
const SILENT: usize = 4;

/// How it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Power comes in. How full it is can't be told then, as the voltage is higher.
    OnCharger,
    /// About so many percent of the time that a full one lasts are left, in tens, never 0; and whether that is `low`.
    Left { percent: u8, low: bool },
    /// It is nearly empty.
    Empty,
}

/// One reading.
struct Reading {
    millivolts: u16,
    on_charger: bool,
    /// Whether the board is on it. If not, it is on other power, and nothing that the battery says matters.
    feeds: bool,
}

/// The battery, whose registers `ask` reads: none if that failed.
pub struct Battery<Ask> {
    ask: Ask,
    last: VecDeque<Reading>,
    /// How many looks in a row gave no reading.
    silent: usize,
    state: Option<State>,
}

impl<Ask: FnMut(u8) -> Option<u8>> Battery<Ask> {
    pub fn new(ask: Ask) -> Self {
        Self { ask, last: VecDeque::new(), silent: 0, state: None }
    }

    /// Reads it, and says how it is; none before the first readings, or as it doesn't answer any more, or doesn't feed
    /// the board.
    pub fn look(&mut self) -> Option<State> {
        if let Some(reading) = self.read() {
            self.silent = 0;
            // Those on the charger don't count for long after it.
            self.last.truncate(if self.state == Some(State::OnCharger) { FEW - 1 } else { MANY - 1 });
            self.last.push_front(reading);
        } else {
            self.silent = self.silent.saturating_add(1);
            if self.is_silent() {
                self.last.clear();
            }
        }
        self.state = self.judge();
        self.state
    }

    fn judge(&self) -> Option<State> {
        let most = |is: fn(&&Reading) -> bool| self.last.iter().take(FEW).filter(is).count() > FEW / 2;
        if self.last.len() < FEW || !most(|reading| reading.feeds) {
            return None;
        }
        if most(|reading| reading.on_charger) {
            return Some(State::OnCharger);
        }
        let (now, lately) = (self.middle(FEW)?, self.middle(MANY)?);
        if now <= EMPTY || self.state == Some(State::Empty) && now <= NOT_EMPTY {
            return Some(State::Empty);
        }
        let (percent, low) = match self.state {
            Some(State::Left { percent, low }) => {
                let risen = left(lately.saturating_sub(RISES));
                (percent.max(risen).min(left(lately)), low && now.min(lately) < NOT_LOW)
            }
            _ => (left(lately), false),
        };
        Some(State::Left { percent, low: low || now <= LOW })
    }

    /// The middle one of the last voltages, of so many at most.
    fn middle(&self, of: usize) -> Option<u16> {
        let mut voltages = Vec::from_iter(self.last.iter().take(of).map(|reading| reading.millivolts));
        voltages.sort_unstable();
        voltages.get(voltages.len() / 2).copied()
    }

    /// Whether the last reading has it on the charger. It alone may be wrong.
    pub fn may_charge(&self) -> bool {
        self.last.front().is_some_and(|reading| reading.on_charger)
    }

    /// Whether the last look gave no reading.
    pub fn failed(&self) -> bool {
        self.silent > 0
    }

    /// Whether it has given no answer for so long that there may be none: it can be asked less often.
    pub fn is_silent(&self) -> bool {
        self.silent >= SILENT
    }

    fn read(&mut self) -> Option<Reading> {
        let control = self.register(CONTROL)?;
        let (on_charger, feeds) = (control & CHARGER != 0, control & OUTPUT != 0);
        let [high, low] = VOLTAGE;
        let millivolts = u16::from_be_bytes([self.register(high)?, self.register(low)?]);
        POSSIBLE.contains(&millivolts).then_some(Reading { millivolts, on_charger, feeds })
    }

    fn register(&mut self, register: u8) -> Option<u8> {
        (0..TRIES).find_map(|_| {
            let value = (self.ask)(register);
            if value.is_none() {
                sleep(PAUSE);
            }
            value
        })
    }
}

/// How many percent are left at that voltage.
fn left(millivolts: u16) -> u8 {
    TENTHS.iter().filter(|&&tenth| millivolts < tenth).fold(100, |left, _| left - 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(percent: u8, low: bool) -> Option<State> {
        Some(State::Left { percent, low })
    }

    /// What a PiSugar says with these voltages in turn, one a look, on the charger or not.
    fn looks(readings: impl IntoIterator<Item = (u16, bool)>) -> Vec<Option<State>> {
        let now = std::cell::Cell::new((0, false));
        let mut battery = Battery::new(|register| answer(register, now.get()));
        let mut look = |reading| {
            now.set(reading);
            battery.look()
        };
        readings.into_iter().map(&mut look).collect()
    }

    fn answer(register: u8, (millivolts, on_charger): (u16, bool)) -> Option<u8> {
        let [high, low] = millivolts.to_be_bytes();
        match register {
            0x02 => Some(0x7c | u8::from(on_charger) << 7),
            0x22 => Some(high),
            0x23 => Some(low),
            _ => panic!("it asks for register {register:02x}"),
        }
    }

    /// The states that came one after the other.
    fn changes(mut states: Vec<Option<State>>) -> Vec<Option<State>> {
        states.dedup();
        states
    }

    #[test]
    fn it_empties_tenth_by_tenth_and_is_low_before_its_end() {
        let states = looks((0..=72).flat_map(|step| [(4200 - 10 * step, false); MANY]));
        assert!(states[..FEW - 1].iter().all(Option::is_none), "it speaks too early");
        let mut expected = vec![None];
        expected.extend((1..=10).rev().map(|tenth| at(10 * tenth, false)));
        expected.push(at(10, true));
        assert_eq!(changes(states), expected);
    }

    #[test]
    fn no_single_reading_counts() {
        let jumps = [0, 180, -180, 10, -10];
        let readings = (0..50).map(|i| ((3820 + jumps[i % FEW]) as u16, i % FEW == 4));
        assert_eq!(changes(looks(readings)), [None, at(50, false)]);
    }

    #[test]
    fn a_lighter_load_gives_nothing_back_at_once() {
        let steps = [3705, 3690, 3710, 3755, 3640, 3745, 3750];
        let states = looks(steps.into_iter().flat_map(|step| [(step, false); MANY]));
        let after = Vec::from_iter(states.into_iter().skip(MANY - 1).step_by(MANY));
        let [low, more] = [at(10, true), at(20, false)];
        assert_eq!(after, [more, at(10, false), at(10, false), more, low, low, more]);
    }

    /// The voltage falls fast at the end: that it is low is told before the number follows.
    #[test]
    fn low_comes_after_three_readings() {
        let states = looks([(3780, false); MANY].into_iter().chain([(3640, false); FEW]));
        assert_eq!(states[MANY + 1..MANY + 3], [at(40, false), at(40, true)]);
        // Nor does the next one that isn't so low end that.
        let states = looks([(3780, false); MANY].into_iter().chain([(3640, false); 3]).chain([(3700, false)]));
        assert_eq!(states.last(), Some(&at(40, true)));
    }

    #[test]
    fn it_is_empty_until_it_is_clearly_higher_or_on_the_charger() {
        let empty = Some(State::Empty);
        for (step, after) in [((3501, false), at(10, true)), ((3400, true), Some(State::OnCharger))] {
            let steps = [(3600, false), (3450, false), (3500, false), step];
            let states = looks(steps.into_iter().flat_map(|step| [step; FEW]));
            assert_eq!(changes(states), [None, at(10, true), empty, after]);
        }
    }

    /// The board is on other power, with a drained battery that is switched off beside it.
    #[test]
    fn one_that_does_not_feed_the_board_says_nothing() {
        let feeds = std::cell::Cell::new(false);
        let mut battery = Battery::new(|register| {
            answer(register, (3300, false)).map(|value| if register == CONTROL && !feeds.get() { 0x5c } else { value })
        });
        assert!((0..2 * MANY).all(|_| battery.look().is_none()) && !battery.is_silent());
        feeds.set(true);
        assert_eq!((0..FEW).map(|_| battery.look()).last(), Some(Some(State::Empty)));
    }

    #[test]
    fn on_the_charger_it_has_no_number_and_is_not_low() {
        let steps = [(3600, false), (3700, true), (3700, false)];
        let states = looks(steps.into_iter().flat_map(|step| [step; FEW]));
        assert_eq!(changes(states), [None, at(10, true), Some(State::OnCharger), at(20, false)]);
    }

    /// It answers one time in three, and says something wrong now and then.
    #[test]
    fn failures_and_wrong_bits_are_borne() {
        let mut asked = 0;
        let mut battery = Battery::new(|register| {
            asked += 1;
            let wrong = u8::from(asked % 51 == 0) << 7;
            answer(register, (3850, false)).filter(|_| asked % 3 == 0).map(|value| value ^ wrong)
        });
        let states = Vec::from_iter((0..4 * FEW).map(|_| battery.look()));
        assert_eq!(changes(states), [None, at(60, false)]);
    }

    #[test]
    fn it_is_gone_after_a_while_without_an_answer_and_comes_back() {
        let answers = std::cell::Cell::new(true);
        let asked = std::cell::Cell::new(0);
        let mut battery = Battery::new(|register| {
            asked.set(asked.get() + 1);
            answer(register, (3850, false)).filter(|_| answers.get())
        });
        let mut look = |times| Vec::from_iter((0..times).map(|_| (battery.look(), battery.is_silent())));
        assert_eq!(look(FEW).last(), Some(&(at(60, false), false)));
        answers.set(false);
        asked.set(0);
        let silent = look(SILENT);
        assert_eq!(asked.get(), SILENT * TRIES, "it asks for more though the first is not read");
        assert!(silent[..SILENT - 1].iter().all(|&look| look == (at(60, false), false)));
        assert_eq!(silent.last(), Some(&(None, true)));
        answers.set(true);
        let back = look(FEW);
        assert!(back[..FEW - 1].iter().all(|&look| look == (None, false)));
        assert_eq!(back.last(), Some(&(at(60, false), false)));
    }

    #[test]
    fn what_no_battery_has_is_no_reading() {
        for millivolts in [0, 2499, 4501, u16::MAX] {
            assert!(looks([(millivolts, false); 2 * FEW]).iter().all(Option::is_none), "{millivolts} mV");
        }
    }
}
