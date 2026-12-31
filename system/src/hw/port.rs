//! The USB-C port that feeds the glasses. The device tree has it as one that can also be fed, as only then the kernel
//! lets it be told to stop feeding them. But it can take no power: a charger's 5 V would only heat its switch. So it is
//! told to feed always, as soon as its driver is there.

use std::{
    fs,
    path::{Path, PathBuf},
};

use tracing::{info, warn};

use super::i2c::is_compatible;

const PORTS: &str = "/sys/class/typec";
/// The port's chip as the device tree has it. The ports of other boards may be what feeds the board.
const CHIP: &str = "etekmicro,et7304";

/// Tells the port so, if it is there and can be both, and returns whether it is there. In the first tenth of a second
/// after its driver started, it shows nothing yet to what is plugged in, and loses no time by this. Later it would
/// start over, unless it feeds already.
pub fn only_feeds() -> bool {
    let Some(role) = find(Path::new(PORTS)) else { return false };
    match fs::write(&role, "source") {
        Ok(()) => info!("The glasses' port only feeds"),
        Err(e) => warn!("The glasses' port may take a charger's power: {e}"),
    }
    true
}

/// The file by which the port is told which it is.
fn find(ports: &Path) -> Option<PathBuf> {
    let mut ports = fs::read_dir(ports).ok()?.flatten().map(|port| port.path());
    let role = ports.find(|port| is_compatible(&port.join("device"), CHIP))?.join("port_type");
    // Of one that can be only one of them, it has just that.
    fs::read_to_string(&role).is_ok_and(|role| role.contains("dual")).then_some(role)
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
}
