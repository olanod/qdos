//! The battery, a PiSugar 3, if the board's device tree has one on an I2C bus: how it is goes to the apps. It is only
//! read: all that is ever sent to it is the number of a register. If the bus is disturbed just as that turns into
//! reading, it could in principle take that for more, but by its documentation it refuses to change a register until
//! its write protection is off, which nothing here does.

use std::{
    cell::Cell,
    fs::{self, File},
    io,
    path::Path,
    thread,
    time::Duration,
};

use pisugar::{Battery, EVERY, State};
use qdos::{Power, battery::Event};
use rustix::ioctl::{Opcode, Updater, ioctl};
use tokio::sync::mpsc::Sender;
use tracing::{debug, info, warn};

use crate::bus::Bus;

/// As the device tree has it, and the kernel after its bus and address: `0-0057`.
const COMPATIBLE: &str = "pisugar,pisugar3";
const DEVICES: &str = "/sys/bus/i2c/devices";

/// How often it is looked at while it doesn't answer, as one that isn't there.
const SILENT: Duration = Duration::from_secs(60);
/// How often once it is low, as the voltage falls ever faster then; and after how many such looks at an empty one the
/// device is switched off: half a minute, as long as none sees a charger.
const LOW: Duration = Duration::from_secs(5);
const GRACE: usize = 6;

/// Looks after the battery on a thread of its own, as a bus that hangs blocks for a second, if the board has a place
/// for one. Asks for the device to be switched off, by `power`, before the battery is empty.
pub fn start(bus: Bus, power: Sender<Power>) {
    let Some(device) = find(Path::new(DEVICES)) else { return };
    let started = Device::open(&device).and_then(|device| {
        let run = move || run(&bus, &power, |register| device.read(register), thread::sleep);
        thread::Builder::new().name("battery".into()).spawn(run)
    });
    if let Err(e) = started {
        warn!("The battery at {device} is not looked after: {e}");
    }
}

/// The name of the kernel's device for it.
fn find(devices: &Path) -> Option<String> {
    let entries = fs::read_dir(devices).ok()?.flatten();
    let is_it = |device: &fs::DirEntry| {
        let compatible = fs::read_to_string(device.path().join("of_node/compatible")).unwrap_or_default();
        compatible.split('\0').any(|name| name == COMPATIBLE)
    };
    entries.filter(is_it).find_map(|device| device.file_name().into_string().ok())
}

fn run(bus: &Bus, power: &Sender<Power>, read: impl Fn(u8) -> io::Result<u8>, sleep: impl Fn(Duration)) {
    let error = Cell::new(None);
    let mut battery = Battery::new(|register| read(register).map_err(|e| error.set(Some(e))).ok());
    let (mut told, mut silent, mut empty) = (None, false, 0);
    loop {
        let state = battery.look();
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
            let _ = power.try_send(Power::Shutdown);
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
        sleep(match state {
            _ if silent => SILENT,
            Some(State::Left { low: true, .. } | State::Empty) => LOW,
            _ => EVERY,
        });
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

/// A device on an I2C bus.
struct Device {
    bus: File,
    address: u16,
}

/// `struct i2c_msg` of `linux/i2c.h`.
#[repr(C)]
struct Message {
    address: u16,
    flags: u16,
    len: u16,
    bytes: *mut u8,
}

/// `struct i2c_rdwr_ioctl_data` of `linux/i2c-dev.h`.
#[repr(C)]
struct Messages {
    messages: *mut Message,
    count: u32,
}

const I2C_RDWR: Opcode = 0x0707;
const I2C_M_RD: u16 = 1;

impl Device {
    /// The one that the kernel names so.
    fn open(name: &str) -> io::Result<Self> {
        let (bus, address) = name.split_once('-').ok_or(io::ErrorKind::InvalidInput)?;
        let address = u16::from_str_radix(address, 16).map_err(io::Error::other)?;
        let bus = File::options().read(true).write(true).open(format!("/dev/i2c-{bus}"))?;
        Ok(Self { bus, address })
    }

    /// Reads one register of a byte: all that is written is its number.
    fn read(&self, mut register: u8) -> io::Result<u8> {
        let mut value = 0;
        let mut messages = [
            Message { address: self.address, flags: 0, len: 1, bytes: &mut register },
            Message { address: self.address, flags: I2C_M_RD, len: 1, bytes: &mut value },
        ];
        let mut all = Messages { messages: messages.as_mut_ptr(), count: messages.len() as u32 };
        // SAFETY: I2C_RDWR takes such a `Messages`, whose two messages of a byte each live on until it returns.
        unsafe { ioctl(&self.bus, Updater::<I2C_RDWR, Messages>::new(&mut all)) }?;
        Ok(value)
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
        let (mut events, (power, mut asked)) = (bus.subscribe(), tokio::sync::mpsc::channel(1));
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
        run(&bus, &power, read, |time| now.set(now.get() + time));
        let told = std::iter::from_fn(|| match events.try_recv().ok()?.1 {
            qdos::Event::Battery(event) => Some(event),
            _ => None,
        });
        let low = Event::Left { percent: 10, low: true };
        assert_eq!(Vec::from_iter(told), [low, Event::Empty, Event::OnCharger, Event::Empty]);
        // It is told after three readings.
        assert_eq!(now.get(), Duration::from_secs(305 + 2 * 15 + 30));
        assert_eq!(asked.try_recv(), Ok(Power::Shutdown));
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
