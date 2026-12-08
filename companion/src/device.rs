//! The MCU's serial device, as a board profile names it.

use std::{fmt, fs, path::Path, str::FromStr};

/// A tty by its name, such as a virtio console's `hvc0`, or the tty of a USB device by
/// its vendor and product, four hex digits each, such as the ESP32-S3's
/// USB-Serial-JTAG, `303a:1001`, which `cdc_acm` serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    Tty(String),
    Usb { vendor: u16, product: u16 },
}

impl Device {
    /// Whether the tty `name`, whose directory is in `class` (`/sys/class/tty`), is
    /// this device.
    pub fn matches(&self, class: &Path, name: &str) -> bool {
        match self {
            Device::Tty(tty) => tty == name,
            Device::Usb { vendor, product } => {
                // A USB tty's device is the interface, whose parent is the USB device.
                let usb = class.join(name).join("device/..");
                let id = |file| fs::read_to_string(usb.join(file)).ok().and_then(|id| hex4(id.trim()));
                id("idVendor") == Some(*vendor) && id("idProduct") == Some(*product)
            }
        }
    }
}

fn hex4(digits: &str) -> Option<u16> {
    (digits.len() == 4).then(|| u16::from_str_radix(digits, 16).ok()).flatten()
}

impl FromStr for Device {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let device = match text.split_once(':') {
            Some((vendor, product)) => hex4(vendor).zip(hex4(product)).map(|(vendor, product)| Device::Usb { vendor, product }),
            None => (!text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| Device::Tty(text.into())),
        };
        device.ok_or_else(|| format!("{text:?} is neither a tty's name nor a USB vendor:product"))
    }
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Device::Tty(name) => f.write_str(name),
            Device::Usb { vendor, product } => write!(f, "{vendor:04x}:{product:04x}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn names_and_usb_ids_parse() {
        assert_eq!("hvc0".parse(), Ok(Device::Tty("hvc0".into())));
        assert_eq!("303a:1001".parse(), Ok(Device::Usb { vendor: 0x303a, product: 0x1001 }));
        assert_eq!("303A:1001".parse::<Device>().map(|d| d.to_string()), Ok("303a:1001".into()));
        for bad in ["", "tty/../sda", "../hvc0", "hvc 0", "303a:", ":1001", "303a:10011", "3a:1001", "303g:1001", "a:b:c"] {
            assert!(bad.parse::<Device>().is_err(), "{bad:?}");
        }
    }

    /// A tty class directory as sysfs has it, with no device behind it: a USB tty's
    /// `device` is its interface, under the USB device that has the ids.
    #[test]
    fn a_usb_tty_matches_by_its_device_ids() {
        let sys = tempfile::tempdir().unwrap();
        let usb = sys.path().join("devices/usb1/1-1");
        std::fs::create_dir_all(usb.join("1-1:1.0")).unwrap();
        std::fs::write(usb.join("idVendor"), "303a\n").unwrap();
        std::fs::write(usb.join("idProduct"), "1001\n").unwrap();
        let class = sys.path().join("class/tty");
        for tty in ["ttyACM0", "hvc0"] {
            std::fs::create_dir_all(class.join(tty)).unwrap();
        }
        symlink("../../../devices/usb1/1-1/1-1:1.0", class.join("ttyACM0/device")).unwrap();

        let t4s3 = Device::Usb { vendor: 0x303a, product: 0x1001 };
        assert!(t4s3.matches(&class, "ttyACM0"));
        assert!(!t4s3.matches(&class, "hvc0"));
        assert!(!t4s3.matches(&class, "ttyACM1"));
        assert!(!Device::Usb { vendor: 0x303a, product: 0x1002 }.matches(&class, "ttyACM0"));
        assert!(Device::Tty("hvc0".into()).matches(&class, "hvc0"));
        assert!(!Device::Tty("hvc0".into()).matches(&class, "hvc1"));
    }
}
