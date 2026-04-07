//! Blocking-poll dump of all /dev/input/event* devices.
//!
//! Run as root (or with access to /dev/input/*) and press keys to see raw
//! evdev events as they come in. Useful for verifying that input is flowing
//! at all on a given system (e.g. inside QEMU).
//!
//! Usage:
//!     cargo run -p rusty-input --example dump

use std::thread;
use std::time::Duration;

use rusty_input::{
    Device, DeviceKind, InputEvent, codes, enumerate_input_devices,
};

fn main() -> rusty_input::Result<()> {
    let ids = enumerate_input_devices()?;
    if ids.is_empty() {
        eprintln!("no input devices found under /dev/input/");
        return Ok(());
    }

    let mut devices = Vec::new();
    for id in ids {
        match Device::open(id) {
            Ok(d) => {
                let info = d.info();
                println!(
                    "opened {} — {:?} — {}",
                    id, info.kind, info.name
                );
                devices.push(d);
            }
            Err(e) => eprintln!("skip {id}: {e}"),
        }
    }

    println!("\npolling. press ^C to quit.\n");

    let mut buf = [InputEvent::default(); 64];
    loop {
        let mut any = false;
        for device in &devices {
            match device.read_pending(&mut buf) {
                Ok(n) if n > 0 => {
                    any = true;
                    for ev in &buf[..n] {
                        if ev.kind == codes::EV_SYN {
                            continue;
                        }
                        let kind_s = match ev.kind {
                            codes::EV_KEY => "KEY",
                            codes::EV_REL => "REL",
                            codes::EV_ABS => "ABS",
                            _ => "???",
                        };
                        let state = match ev.value {
                            0 => "release",
                            1 => "press",
                            2 => "repeat",
                            v => return dump_other(device, kind_s, ev, v),
                        };
                        println!(
                            "[{}] {} code={} {}",
                            device.info().id,
                            kind_s,
                            ev.code,
                            state
                        );
                    }
                }
                Ok(_) => {}
                Err(rusty_input::Error::WouldBlock) => {}
                Err(e) => eprintln!("{}: {e}", device.info().id),
            }
        }
        if !any {
            thread::sleep(Duration::from_millis(8));
        }
    }
}

fn dump_other(device: &Device, kind: &str, ev: &InputEvent, v: i32) -> rusty_input::Result<()> {
    println!(
        "[{}] {} code={} value={}",
        device.info().id,
        kind,
        ev.code,
        v
    );
    let _ = (device, kind, ev);
    Ok(())
}
