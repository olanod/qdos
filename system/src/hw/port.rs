//! The USB-C port that feeds the glasses. The device tree has it as one that can also be fed, as only then the kernel
//! lets it be told to stop feeding them. But it can take no power: a charger's 5 V would only heat its switch. So it is
//! told to feed always, as soon as its driver is there, but for a sleep.
//!
//! In a sleep it doesn't feed, and notices a plug all the same: the kernel's driver makes a sink of it, which cuts the
//! 5 V, and rests then. A sink pulls the port's CC wires down, as the glasses do, so it can't notice them, and a
//! charger would turn its power on. So the port's chip is told at once, beside the driver, to pull them up as a source
//! does.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use tracing::{info, warn};

use super::i2c::{Device, is_compatible};

const PORTS: &str = "/sys/class/typec";
/// The port's chip as the device tree has it. The ports of other boards may be what feeds the board, and other chips
/// may not bear to be told something beside their driver.
const CHIP: &str = "etekmicro,et7304";

/// Registers that all such chips have. What the port pulls its CC wires to, two bits for each:
const ROLE: u8 = 0x1a;
/// up, as a source of the default current does,
const UP: u8 = 0b0101;
/// or down, as a sink.
const DOWN: u8 = 0b1010;
/// And what it finds there, two bits for each wire: as it pulls up, this is something that pulls down.
const CC: u8 = 0x1d;
const PULLED_DOWN: u8 = 0b10;

/// Tells the port so, if it is there and can be both, and returns whether it is there. In the first tenth of a second
/// after its driver started, it shows nothing yet to what is plugged in, and loses no time by this. Later it would
/// start over, unless it feeds already.
pub fn only_feeds() -> bool {
    let Some(role) = find(Path::new(PORTS)) else { return false };
    match feed(&role, true) {
        Ok(()) => info!("The glasses' port only feeds"),
        Err(e) => warn!("The glasses' port may take a charger's power: {e}"),
    }
    true
}

pub struct Port {
    role: PathBuf,
    chip: Device,
}

impl Port {
    pub fn find() -> io::Result<Self> {
        let role = find(Path::new(PORTS)).ok_or_else(|| io::Error::other("no USB-C port can stop feeding"))?;
        let chip = fs::canonicalize(role.with_file_name("device"))?;
        let chip = Device::open(&chip.file_name().unwrap_or_default().to_string_lossy())?;
        Ok(Self { role, chip })
    }

    /// Has it feed what is plugged in, or stop that: the driver does so within a second.
    pub fn feed(&self, on: bool) -> io::Result<()> {
        feed(&self.role, on)
    }

    /// Whether the driver is done making a sink of it. What the chip is told before that is lost.
    pub fn is_sink(&self) -> io::Result<bool> {
        Ok(self.chip.read(ROLE)? == DOWN)
    }

    /// Has a sink notice what is plugged in or pulled out, until it is to feed again. Fails if the chip
    /// doesn't keep it, as nothing would wake the board then.
    pub fn notice(&self) -> io::Result<()> {
        self.chip.write(ROLE, UP)?;
        if self.notices()? { Ok(()) } else { Err(io::Error::other("the port doesn't notice a plug")) }
    }

    /// Whether it still does.
    pub fn notices(&self) -> io::Result<bool> {
        Ok(self.chip.read(ROLE)? == UP)
    }

    /// Whether something is plugged in, as the port feeds or notices.
    pub fn is_plugged(&self) -> io::Result<bool> {
        self.chip.read(CC).map(has_plug)
    }
}

/// The file by which the port is told which it is.
fn find(ports: &Path) -> Option<PathBuf> {
    let mut ports = fs::read_dir(ports).ok()?.flatten().map(|port| port.path());
    let role = ports.find(|port| is_compatible(&port.join("device"), CHIP))?.join("port_type");
    // Of one that can be only one of them, it has just that.
    fs::read_to_string(&role).is_ok_and(|role| role.contains("dual")).then_some(role)
}

fn feed(role: &Path, on: bool) -> io::Result<()> {
    fs::write(role, if on { "source" } else { "sink" })
}

fn has_plug(cc: u8) -> bool {
    [cc & 0b11, cc >> 2 & 0b11].contains(&PULLED_DOWN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// Not one that is what it is, nor another chip's, which may be what feeds the board.
    #[test]
    fn only_the_glasses_port_is_told() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-port");
        let _ = fs::remove_dir_all(&dir);
        let found = |compatible, role| {
            let (port, chip) = (dir.join("typec/port0"), dir.join("2-004e"));
            fs::create_dir_all(chip.join("of_node")).unwrap();
            fs::create_dir_all(&port).unwrap();
            fs::write(chip.join("of_node/compatible"), compatible).unwrap();
            let _ = symlink(chip, port.join("device"));
            fs::write(port.join("port_type"), role).unwrap();
            find(&dir.join("typec"))
        };
        assert_eq!(find(&dir.join("typec")), None);
        assert_eq!(found("etekmicro,et7304\0richtek,rt1715\0", "[source]\n"), None);
        assert_eq!(found("willsemi,wusb3801\0", "[dual] source sink\n"), None);
        let role = dir.join("typec/port0/port_type");
        assert_eq!(found("etekmicro,et7304\0richtek,rt1715\0", "[dual] source sink\n"), Some(role));
    }

    /// As the chip said on the A7Z with the glasses plugged in, and with nothing.
    #[test]
    fn a_plug_is_what_pulls_either_wire_down() {
        assert!(has_plug(0x08) && has_plug(0x02));
        assert!(!has_plug(0x00) && !has_plug(0x04) && !has_plug(0x10));
    }
}
