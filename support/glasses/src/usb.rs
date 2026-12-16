//! What the descriptors of the glasses' USB device say: what a usbfs file of the
//! device reads, its device descriptor then each of its configurations' (USB 2.0,
//! 9.6).

/// The interrupt endpoints of an interface: its IN and its OUT.
#[derive(Debug, PartialEq)]
pub struct Endpoints {
    pub input: u8,
    pub output: u8,
}

const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const INTERRUPT: u8 = 3;

/// The device's vendor and product ids, from its device descriptor, the first.
pub fn ids(descriptors: &[u8]) -> Option<(u16, u16)> {
    let [18, DEVICE, _, _, _, _, _, _, vendor @ .., _, _, _, _, _, _] = descriptors.first_chunk::<18>()? else {
        return None;
    };
    let [v0, v1, p0, p1] = *vendor;
    Some((u16::from_le_bytes([v0, v1]), u16::from_le_bytes([p0, p1])))
}

/// The interrupt endpoints of interface `interface`, in its first alternate
/// setting, of the first configuration in `descriptors`; none if it lacks either,
/// or a descriptor before them is cut short.
pub fn endpoints(descriptors: &[u8], interface: u8) -> Option<Endpoints> {
    let (mut configurations, mut inside, mut input, mut output) = (0, false, None, None);
    let mut rest = descriptors;
    while let [length @ 2..=u8::MAX, kind, ..] = *rest {
        let (descriptor, after) = rest.split_at_checked(usize::from(length))?;
        rest = after;
        match (kind, descriptor) {
            (CONFIGURATION, _) => {
                configurations += 1;
                if configurations > 1 {
                    break;
                }
            }
            (INTERFACE, [_, _, number, alternate, ..]) => inside = (*number, *alternate) == (interface, 0),
            (ENDPOINT, [_, _, address, attributes, ..]) if inside && attributes & 3 == INTERRUPT => {
                let found = if address & 0x80 != 0 { &mut input } else { &mut output };
                found.get_or_insert(*address);
            }
            (INTERFACE | ENDPOINT, [_, _] | [_, _, _]) => return None,
            _ => {}
        }
    }
    Some(Endpoints { input: input?, output: output? })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Air 2 Pro's device descriptor, then a configuration of two HID
    /// interfaces, 3 and 4, each with an interrupt IN and, but for 4 when `out` is
    /// false, OUT endpoint; 3 with a second alternate setting; and a second
    /// configuration.
    fn descriptors(out: bool) -> Vec<u8> {
        let mut d = vec![18, 1, 0, 2, 0, 0, 0, 64, 0x18, 0x33, 0x32, 0x04, 0, 1, 1, 2, 3, 1];
        d.extend([9, 2, 0, 0, 2, 1, 0, 0x80, 250]);
        for (number, endpoint) in [(3, 0x03), (4, 0x04)] {
            d.extend([9, 4, number, 0, 2, 3, 0, 0, 0]);
            d.extend([9, 0x21, 0x11, 1, 0, 1, 0x22, 40, 0]);
            d.extend([7, 5, 0x80 | endpoint, 3, 64, 0, 1]);
            if out || number == 3 {
                d.extend([7, 5, endpoint, 3, 64, 0, 1]);
            }
        }
        d.extend([9, 4, 3, 1, 1, 3, 0, 0, 0, 7, 5, 0x8A, 3, 64, 0, 1]);
        d.extend([9, 2, 0, 0, 1, 2, 0, 0x80, 250, 9, 4, 3, 0, 1, 3, 0, 0, 0, 7, 5, 0x8B, 3, 64, 0, 1]);
        d
    }

    #[test]
    fn the_devices_ids_are_read() {
        assert_eq!(ids(&descriptors(true)), Some((0x3318, 0x0432)));
        assert_eq!(ids(&descriptors(true)[..17]), None);
        assert_eq!(ids(&descriptors(true)[18..]), None);
    }

    #[test]
    fn an_interfaces_interrupt_endpoints_are_found() {
        assert_eq!(endpoints(&descriptors(true), 3), Some(Endpoints { input: 0x83, output: 0x03 }));
        assert_eq!(endpoints(&descriptors(true), 4), Some(Endpoints { input: 0x84, output: 0x04 }));
        assert_eq!(endpoints(&descriptors(false), 4), None);
        assert_eq!(endpoints(&descriptors(true), 5), None);
    }

    #[test]
    fn descriptors_cut_short_give_nothing() {
        // Interface 4's OUT endpoint ends at 91.
        let whole = descriptors(true);
        assert!((0..91).all(|end| endpoints(&whole[..end], 4).is_none()));
        assert!(endpoints(&whole[..91], 4).is_some());
        // A descriptor of no length stops the reading.
        let mut zero = whole.clone();
        zero[18] = 0;
        assert!(endpoints(&zero, 3).is_none());
        assert!(endpoints(&[], 3).is_none());
    }
}
