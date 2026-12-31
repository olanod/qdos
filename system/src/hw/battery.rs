//! The battery, a PiSugar 3, if the board's device tree has one on an I2C bus: how it is goes to the apps. It is only
//! read: all that is ever sent to it is the number of a register. If the bus is disturbed just as that turns into
//! reading, it could in principle take that for more, but by its documentation it refuses to change a register until
//! its write protection is off, which nothing here does.

use std::{
    cell::Cell,
    fs, io,
    path::Path,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use pisugar::{Battery, EVERY, State};
use qdos::battery::Event;
use tokio::sync::{mpsc::Sender, oneshot};
use tracing::{debug, info, warn};

use super::i2c::{Device, is_compatible};
use crate::{bus::Bus, system::Outcome};

/// As the device tree has it, and the kernel after its bus and address: `0-0057`.
const COMPATIBLE: &str = "pisugar,pisugar3";
const DEVICES: &str = "/sys/bus/i2c/devices";

/// How often it is looked at while it doesn't answer, as one that isn't there.
const SILENT: Duration = Duration::from_secs(60);
/// How often once it is low, as the voltage falls ever faster then; and after how many such looks at an empty one the
/// device is switched off: half a minute, as long as none sees a charger.
const LOW: Duration = Duration::from_secs(5);
const GRACE: usize = 6;
/// How many looks at once say how it is after a sleep: most of those that count for whether it is empty.
const AFRESH: usize = 3;

/// Asks for looks at once, as the time between them stands still in a sleep.
#[derive(Clone)]
pub struct Looks(mpsc::Sender<oneshot::Sender<bool>>);

impl Looks {
    /// Whether it is empty now, so that the device is about to be switched off.
    pub async fn is_empty(&self) -> bool {
        let (answer, answered) = oneshot::channel();
        // Dropped if nobody looks after it any more.
        let _ = self.0.send(answer);
        answered.await.unwrap_or(false)
    }
}

/// Looks after the battery on a thread of its own, as a bus that hangs blocks for a second, if the board has a place
/// for one. Asks for the device to be switched off, by `stop`, before the battery is empty.
pub fn start(bus: Bus, stop: Sender<Outcome>) -> Option<Looks> {
    let device = find(Path::new(DEVICES))?;
    let (looks, asked) = mpsc::channel();
    let started = Device::open(&device).and_then(|device| {
        let wait = move |time| {
            asked.recv_timeout(time).inspect_err(|e| match e {
                RecvTimeoutError::Timeout => {}
                // The system is stopping, and nobody can ask any more.
                RecvTimeoutError::Disconnected => thread::sleep(time),
            })
        };
        let run = move || run(&bus, &stop, |register| device.read(register), |time| wait(time).ok());
        thread::Builder::new().name("battery".into()).spawn(run)
    });
    started.inspect_err(|e| warn!("The battery at {device} is not looked after: {e}")).ok()?;
    Some(Looks(looks))
}

/// The name of the kernel's device for it.
fn find(devices: &Path) -> Option<String> {
    let entries = fs::read_dir(devices).ok()?.flatten();
    let mut is_it = entries.filter(|device| is_compatible(&device.path(), COMPATIBLE));
    is_it.find_map(|device| device.file_name().into_string().ok())
}

/// `wait` takes so long, or until somebody asks whether it is empty, and gives where that is to be answered.
fn run(
    bus: &Bus,
    stop: &Sender<Outcome>,
    read: impl Fn(u8) -> io::Result<u8>,
    wait: impl Fn(Duration) -> Option<oneshot::Sender<bool>>,
) {
    let error = Cell::new(None);
    let mut battery = Battery::new(|register| read(register).map_err(|e| error.set(Some(e))).ok());
    let (mut told, mut silent, mut empty) = (None, false, 0);
    let mut asked: Option<oneshot::Sender<bool>> = None;
    loop {
        let state = battery.look();
        if let Some(answer) = asked.take() {
            let _ = answer.send(state == Some(State::Empty));
        }
        if state != told {
            tell(bus, state);
            told = state;
        }
        empty = match state {
            // Until it is sure that the charger is there.
            Some(State::Empty) if battery.may_charge() => empty,
            Some(State::Empty) => empty + 1,
            _ => 0,
        };
        if empty > GRACE {
            warn!("The battery is empty: the device is switched off");
            // Full only if a stop was asked for already.
            let _ = stop.try_send(Outcome::Stop);
            return;
        }
        // One line for each look that failed, and one for all once there may be none.
        let is_new = battery.failed() && !silent;
        silent = battery.is_silent();
        let why = error.take().map_or("it says what no battery has".into(), |e| e.to_string());
        match is_new {
            true if silent => info!("The battery doesn't answer, if there is one: {why}"),
            true => debug!("The battery is not read: {why}"),
            false => {}
        }
        asked = wait(match state {
            _ if silent => SILENT,
            Some(State::Left { low: true, .. } | State::Empty) => LOW,
            _ => EVERY,
        });
        if asked.is_some() {
            // The last of them is that at the top.
            (1..AFRESH).for_each(|_| _ = battery.look());
        }
    }
}

fn tell(bus: &Bus, state: Option<State>) {
    const KEY: &str = "battery";
    match state {
        None => bus.lock().forget(KEY, Event::Gone),
        Some(State::OnCharger) => {
            info!("The battery is on its charger");
            bus.lock().retain(KEY, Event::OnCharger);
        }
        Some(State::Left { percent, low }) => {
            info!("The battery has about {percent} % left{}", if low { ", which is low" } else { "" });
            bus.lock().retain(KEY, Event::Left { percent, low });
        }
        Some(State::Empty) => {
            warn!("The battery is nearly empty");
            bus.lock().retain(KEY, Event::Empty);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_battery_is_the_device_that_the_tree_names_so() {
        let devices = std::env::temp_dir().join(format!("qdos-battery-{}", std::process::id()));
        for (name, compatible) in [("0-0036", "x-powers,axp318w\0"), ("1-0057", "pisugar,pisugar3\0")] {
            fs::create_dir_all(devices.join(name).join("of_node")).unwrap();
            fs::write(devices.join(name).join("of_node/compatible"), compatible).unwrap();
        }
        // A bus, which has no such file in its node.
        fs::create_dir(devices.join("i2c-0")).unwrap();
        assert_eq!(find(&devices).as_deref(), Some("1-0057"));
        fs::remove_dir_all(devices.join("1-0057")).unwrap();
        assert_eq!(find(&devices), None);
        fs::remove_dir_all(devices).unwrap();
    }

    /// Once it is empty, which shows soon as it was low, the device is switched off half a minute later, but not if the
    /// charger comes within it.
    #[test]
    fn an_empty_battery_switches_off_unless_it_is_charged() {
        let (bus, now) = (Bus::new(8), Cell::new(Duration::ZERO));
        let (mut events, (stop, mut asked)) = (bus.subscribe(), tokio::sync::mpsc::channel(1));
        let read = |register| {
            let (millivolts, control) = match now.get().as_secs() {
                0..150 => (3600_u16, 1 << 5),
                // As the stop would come.
                190..300 => (3600, 1 << 7 | 1 << 5),
                _ => (3390, 1 << 5),
            };
            let [high, low] = millivolts.to_be_bytes();
            Ok(match register {
                0x22 => high,
                0x23 => low,
                _ => control,
            })
        };
        let wait = |time| {
            now.set(now.get() + time);
            None
        };
        run(&bus, &stop, read, wait);
        let told = std::iter::from_fn(|| match events.try_recv().ok()?.1 {
            qdos::Event::Battery(event) => Some(event),
            _ => None,
        });
        let low = Event::Left { percent: 10, low: true };
        assert_eq!(Vec::from_iter(told), [low, Event::Empty, Event::OnCharger, Event::Empty]);
        // It is told after three readings.
        assert_eq!(now.get(), Duration::from_secs(305 + 2 * 15 + 30));
        assert_eq!(asked.try_recv(), Ok(Outcome::Stop));
    }

    /// After a sleep it is asked for: what it has then counts at once, not only minutes later.
    #[test]
    fn who_asks_is_told_how_it_is_now() {
        for (after, is_empty) in [(3600_u16, false), (3390, true)] {
            let (now, (stop, mut asked)) = (Cell::new(0), tokio::sync::mpsc::channel(1));
            let (answer, mut answered) = oneshot::channel();
            let answer = Cell::new(Some(answer));
            let read = |register| {
                let [high, low] = if now.get() < 10 { 3600 } else { after.min(3600 - now.get()) }.to_be_bytes();
                Ok(match register {
                    0x22 => high,
                    0x23 => low,
                    _ => 1 << 5,
                })
            };
            let wait = |_| {
                now.set(now.get() + 1);
                if now.get() == 10 { answer.take() } else { None }
            };
            run(&Bus::new(64), &stop, read, wait);
            assert_eq!(answered.try_recv(), Ok(is_empty));
            assert_eq!(asked.try_recv(), Ok(Outcome::Stop));
        }
    }

    /// Each is told once, and the state goes with it.
    #[test]
    fn what_is_told_is_the_state_too() {
        let bus = Bus::new(8);
        let mut events = bus.subscribe();
        let left = Event::Left { percent: 10, low: true };
        for (state, event) in [
            (Some(State::OnCharger), Event::OnCharger),
            (Some(State::Left { percent: 10, low: true }), left),
            (Some(State::Empty), Event::Empty),
            (None, Event::Gone),
        ] {
            tell(&bus, state);
            let is_it = |sent: &qdos::Event| matches!(sent, qdos::Event::Battery(sent) if *sent == event);
            assert!(is_it(&events.try_recv().unwrap().1));
            assert_eq!(bus.lock().snapshot().1.iter().any(is_it), state.is_some());
        }
    }
}
