//! XREAL's glasses: the Air 2 Pro, whose motion sensor is USB interface 3 and whose
//! controller is interface 4, HID interfaces of XREAL's own protocol. The protocol
//! is reverse-engineered: this is what `ar-drivers-rs` (`src/nreal_air.rs`) and the
//! community's driver (gitlab.com/TheJackiMonster/nrealAirLinuxDriver,
//! `interface_lib/src/device_imu.c` and `device_mcu.c`) agree on, and a board run
//! confirmed for the motion sensor.
//!
//! - **A command** is a report of 64 bytes: `AA`, a CRC-32 (IEEE) of what follows it
//!   up to the end of the data, the length of that (itself, the command and the
//!   data), the command, its data, then zeros; numbers little-endian. Command `19`
//!   with `01` starts the sensor's reports.
//! - **A report of the sensor** is 64 bytes from `01 02`: the temperature (2 bytes),
//!   the time in nanoseconds (8), then the gyroscope, in degrees a second, and the
//!   accelerometer, in g, each as a multiplier (2), a divisor (4) and three 24-bit
//!   signed values, a value read being value × multiplier / divisor; numbers
//!   little-endian. The magnetometer, a checksum and padding follow, unread: the
//!   community's driver found the magnetometer made its fusion worse. The answers
//!   to commands also come here, from `AA`.
//!
//! - **A message of the controller**, either way, is a report of 64 bytes: `FD`, a
//!   CRC-32 (IEEE) of what follows it up to the end of the data, the length of that
//!   (itself, a timestamp of 8 bytes, the message's id, 5 reserved bytes and the
//!   data), the timestamp, the id, the reserved bytes, the data, then zeros;
//!   numbers little-endian. An answer has the id of the command it answers, and
//!   its data starts with a status, 0 for done. A board run found every message
//!   the glasses sent sealed so.
//! - **The display's mode** is read by command `07` and set by `08` with the mode's
//!   number: 1 (`MONO`), the one it starts in, is 1920x1080 at 60 Hz, one picture
//!   to both eyes. The others are faster, or side by side, a half to each eye: 3
//!   (`STEREO`) at 3840x1080, the model's stereo mode, 8 at 1920x1080 each half
//!   stretched; the glasses switch to 3 themselves at a long press of the rocker's
//!   up, and back to 1 at the next.
//! - **A press** is message `6C05`: the button at data 0 (1 the top one, 2 and 3
//!   the rocker's up and down), what the press did at 4, and the value it set at
//!   8. The glasses act on each press themselves, and send no release: a message
//!   is a press. Of what a press does, a board run found the rocker's in volume
//!   mode (`VOLUME_UP` and `VOLUME_DOWN`) does nothing but beep and send a volume
//!   key, by an input device of the glasses' own; outside it the rocker steps the
//!   brightness (`07` for its down). The top button's short press cycles
//!   the lenses' dimming (`0C`), and a slightly longer one turns the picture off or
//!   on, as message `6C04` alone. A long press of the rocker's down toggles volume
//!   mode (`0F`); no command is known to set it.
//!   So only in volume mode does the rocker ask anything: its up recenters, and its
//!   down selects. Leaving volume mode by that long press may select once first, as
//!   the glasses report no release: on the board, a `VOLUME_DOWN` came just before
//!   the `0F`.
//! - **The picture** goes off (`6C04` with 0) about a second after the glasses are taken
//!   off, and on (with 1) as they are put on: so in two trials on the board, and older logs, without the
//!   value, fit it. They say so once 0.6 s after their start too, but nothing of it to who comes later.
//!   `6C18` comes with it, but with a change of the display's mode as well, so it is not read.
//! - **A heartbeat**, `6C02` then `6C12`, comes every 20 s.
//!
//! The glasses also hold a calibration (gyroscope and accelerometer biases), which
//! neither source applies as it is stored; the fusion learns the gyroscope's bias.

use std::time::Duration;

use crate::{Answer, Event, G, Mode, Model, Sample, Stereo};

pub const AIR_2_PRO: Model = Model {
    name: "XREAL Air 2 Pro",
    vendor: 0x3318,
    product: 0x0432,
    // MRG, 0x3135.
    edid: [0x36, 0x47, 0x35, 0x31],
    // As XREAL states it.
    fov: 46f32.to_radians(),
    imu: 3,
    start: &command(0x19, 1),
    report: 64,
    sample,
    controller: 4,
    ask_mode: &ASK_MODE,
    set_mono: &request(WRITE_MODE, Some(MONO)),
    stereo: Some(Stereo { set: &request(WRITE_MODE, Some(STEREO)), size: [3840, 1080] }),
    // By ear, in a board run: a sound was still cut that began 1.03 s after the card came, and whole after 1.33 s.
    silent: Duration::from_millis(1500),
    event,
};

/// The head of the controller's messages.
const HEAD: u8 = 0xFD;
/// The length of a message without its data: the length's own 2 bytes, the
/// timestamp's 8, the id's 2 and 5 reserved.
const HEADER: usize = 17;
/// The ids of the messages read.
const READ_MODE: u16 = 0x07;
const WRITE_MODE: u16 = 0x08;
const PICTURE: u16 = 0x6C04;
const PRESSED: u16 = 0x6C05;
const HEARTBEAT: [u16; 2] = [0x6C02, 0x6C12];
/// The status of a command done.
const DONE: u8 = 0;
/// What a press did.
const MODE_2D: u8 = 0x0A;
const MODE_3D: u8 = 0x0B;
const VOLUME_UP: u8 = 0x08;
const VOLUME_DOWN: u8 = 0x09;
/// The display's mode of one picture, the one it starts in, and of a picture for
/// each eye, side by side.
const MONO: u8 = 1;
const STEREO: u8 = 3;

const ASK_MODE: [u8; 64] = request(READ_MODE, None);

/// The controller's message `id`, with the byte `data` if any.
const fn request(id: u16, data: Option<u8>) -> [u8; 64] {
    let length = if data.is_some() { HEADER + 1 } else { HEADER };
    let mut report = [0; 64];
    report[0] = HEAD;
    [report[5], report[6]] = (length as u16).to_le_bytes();
    [report[15], report[16]] = id.to_le_bytes();
    if let Some(data) = data {
        report[5 + HEADER] = data;
    }
    sealed(report, length)
}

/// The id and the data of a message of the controller, framed and sealed as it
/// should be.
fn message(report: &[u8]) -> Option<(u16, &[u8])> {
    let [HEAD, c0, c1, c2, c3, l0, l1, ..] = *report else { return None };
    let end = 5 + usize::from(u16::from_le_bytes([l0, l1]));
    let data = report.get(5 + HEADER..end)?;
    let sealed = report.get(5..end)?;
    if crc32(sealed) != u32::from_le_bytes([c0, c1, c2, c3]) {
        return None;
    }
    Some((u16::from_le_bytes(bytes(report, 15)?), data))
}

/// What a report of the controller tells. The display's mode is asked once it was
/// set, or the glasses switched it.
fn event(report: &[u8]) -> (Option<Event>, Answer) {
    let Some((id, data)) = message(report) else {
        let head = report.iter().take(8).map(|byte| format!("{byte:02x}")).collect::<Vec<_>>();
        return (Some(Event::Note(format!("a message framed or sealed wrong: {} …", head.join(" ")))), None);
    };
    let note = |note: String| (Some(Event::Note(note)), None);
    match (id, data) {
        (PRESSED, &[button, _, _, _, action, _, _, _, value, ..]) => match action {
            VOLUME_UP => (Some(Event::Recenter), None),
            VOLUME_DOWN => (Some(Event::Select), None),
            MODE_2D | MODE_3D => (None, Some(&ASK_MODE)),
            _ => note(format!("a press: button {button}, action {action}, value {value}")),
        },
        (PICTURE, &[on @ (0 | 1)]) => (Some(Event::Picture(on == 1)), None),
        (READ_MODE, &[DONE, MONO, ..]) => (Some(Event::Mode(Mode::Mono)), None),
        (READ_MODE, &[DONE, STEREO, ..]) => (Some(Event::Mode(Mode::Stereo)), None),
        (READ_MODE, &[DONE, number, ..]) => (Some(Event::Mode(Mode::Other(number))), None),
        (WRITE_MODE, &[DONE, ..]) => (None, Some(&ASK_MODE)),
        (WRITE_MODE, _) => (Some(Event::Note("the display refused a mode".into())), Some(&ASK_MODE)),
        (id, _) if HEARTBEAT.contains(&id) => (None, None),
        (id, data) => note(format!("a message {id:#06x} of {} bytes", data.len())),
    }
}

/// Where the gyroscope's multiplier is, and the accelerometer's.
const GYRO: usize = 12;
const ACCEL: usize = 27;

/// The sensor's command `id` with the one byte `data`: its length, 4 (itself, the
/// command and its data), the command and its data.
const fn command(id: u8, data: u8) -> [u8; 64] {
    let mut report = [0; 64];
    report[0] = 0xAA;
    [report[5], report[6], report[7], report[8]] = [4, 0, id, data];
    sealed(report, 4)
}

/// `report`, a command's, sealed: the CRC-32 of its `length` bytes from byte 5
/// written before them. The commands are built at compile time, so with no slice
/// indexed by a variable.
const fn sealed(mut report: [u8; 64], length: usize) -> [u8; 64] {
    let (_, body) = report.split_at(5);
    let crc = crc32(body.split_at(length).0).to_le_bytes();
    [report[1], report[2], report[3], report[4]] = crc;
    report
}

/// CRC-32 (IEEE): reflected, polynomial `0xEDB88320`. Here rather than a crate's,
/// to be `const`.
const fn crc32(mut bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    while let [byte, rest @ ..] = bytes {
        crc ^= *byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            bit += 1;
        }
        bytes = rest;
    }
    !crc
}

fn sample(report: &[u8]) -> Option<Sample> {
    let [1, 2, ..] = report else { return None };
    let time = u64::from_le_bytes(bytes(report, 4)?);
    let gyro = vector(report, GYRO)?.map(f32::to_radians);
    let accel = vector(report, ACCEL)?.map(|g| g * G);
    Some(Sample { time, gyro: axes(gyro), accel: axes(accel) })
}

/// The vector whose multiplier is at `at`; none if its divisor is 0.
fn vector(report: &[u8], at: usize) -> Option<[f32; 3]> {
    let multiplier = u16::from_le_bytes(bytes(report, at)?);
    let divisor = u32::from_le_bytes(bytes(report, at + 2)?);
    let scale = f32::from(multiplier) / (divisor != 0).then_some(divisor as f32)?;
    let value = |i: usize| {
        let [low, middle, high] = bytes(report, at + 6 + 3 * i)?;
        // Sign-extended from 24 bits.
        let value = i32::from_le_bytes([low, middle, high, if high & 0x80 != 0 { 0xFF } else { 0 }]);
        Some(value as f32 * scale)
    };
    Some([value(0)?, value(1)?, value(2)?])
}

/// The `N` bytes of `report` at `at`.
fn bytes<const N: usize>(report: &[u8], at: usize) -> Option<[u8; N]> {
    report.get(at..)?.first_chunk().copied()
}

/// The sensor's axes as the head's: its x is to the left, its y backwards and its z
/// up.
fn axes([x, y, z]: [f32; 3]) -> [f32; 3] {
    [-x, z, y]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report of the sensor: the gyroscope's and the accelerometer's raw values,
    /// with the multipliers and divisors given.
    fn report(time: u64, gyro: ([i32; 3], u16, u32), accel: ([i32; 3], u16, u32)) -> Vec<u8> {
        let mut report = vec![1, 2, 0x10, 0x20];
        report.extend(time.to_le_bytes());
        for (values, multiplier, divisor) in [gyro, accel] {
            report.extend(multiplier.to_le_bytes());
            report.extend(divisor.to_le_bytes());
            for value in values {
                report.extend(&value.to_le_bytes()[..3]);
            }
        }
        report.resize(64, 0xEE);
        report
    }

    #[test]
    fn the_start_command_is_sealed_with_its_crc() {
        let start = AIR_2_PRO.start;
        assert_eq!(start.len(), 64);
        assert_eq!(start[0], 0xAA);
        assert_eq!(&start[5..9], &[4, 0, 0x19, 1]);
        assert_eq!(&start[1..5], &crc32fast::hash(&[4, 0, 0x19, 1]).to_le_bytes());
        assert!(start[9..].iter().all(|&b| b == 0));
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    /// Values are scaled, sign-extended from 24 bits and turned to the head's axes.
    #[test]
    fn a_report_reads_as_a_sample_in_the_heads_axes() {
        // 2000 °/s and 16 g over 2^23.
        let full = 1 << 23;
        let gyro = ([-4194, 8389, -16777], 2000, full);
        let accel = ([524288, -262144, 1048576], 16, full);
        let sample = sample(&report(123_456_789_000, gyro, accel)).unwrap();
        assert_eq!(sample.time, 123_456_789_000);
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3 * b.abs().max(1.0));
        let degrees = sample.gyro.map(f32::to_degrees);
        assert!(near(degrees, [1.0, -4.0, 2.0]), "{degrees:?}");
        let gs = sample.accel.map(|a| a / G);
        assert!(near(gs, [-1.0, 2.0, -0.5]), "{gs:?}");
    }

    /// A message of the controller: `data` after the timestamp `time`, sealed with
    /// crc32fast's CRC.
    fn message(time: u64, id: u16, data: &[u8]) -> Vec<u8> {
        let mut body = ((HEADER + data.len()) as u16).to_le_bytes().to_vec();
        body.extend(time.to_le_bytes());
        body.extend(id.to_le_bytes());
        body.extend([0; 5]);
        body.extend(data);
        let mut report = vec![HEAD];
        report.extend(crc32fast::hash(&body).to_le_bytes());
        report.extend(body);
        report.resize(64, 0);
        report
    }

    /// A report the glasses sent on the board, from its bytes in hex up to the
    /// zeros that end it.
    fn sent(hex: &str) -> Vec<u8> {
        let mut report: Vec<u8> = hex.split(' ').map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect();
        report.resize(64, 0);
        report
    }

    #[test]
    fn the_controllers_commands_are_framed_and_sealed() {
        assert_eq!(AIR_2_PRO.ask_mode, message(0, 0x07, &[]).as_slice());
        // Its length, 17, then a timestamp of 0, the id and reserved bytes.
        let head = [0xFD, 0x0D, 0x9D, 0xBF, 0x9C, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(&AIR_2_PRO.ask_mode[..23], &head);
        assert_eq!(AIR_2_PRO.set_mono, message(0, 0x08, &[1]).as_slice());
    }

    /// The stereo mode is 3, side by side at 3840x1080: a half of 1920x1080 to each
    /// eye, as one picture is, so seen through the same field of view. Mode 8, side
    /// by side stretched, is another.
    #[test]
    fn side_by_side_is_the_stereo_mode() {
        let stereo = AIR_2_PRO.stereo.as_ref().unwrap();
        assert_eq!(stereo.set, message(0, 0x08, &[3]).as_slice());
        assert_eq!(stereo.size, [3840, 1080]);
        let said = |number| (AIR_2_PRO.event)(&message(0, 0x07, &[0, number])).0;
        assert_eq!(said(3), Some(Event::Mode(Mode::Stereo)));
        assert_eq!(said(8), Some(Event::Mode(Mode::Other(8))));
        assert_eq!(Mode::Stereo.to_string(), "side by side");
    }

    /// As the glasses sent them on the board: each with what it tells, and whether
    /// the display's mode is asked after it.
    #[test]
    fn presses_and_answers_read_as_events() {
        let event = |hex| {
            let (event, answer) = (AIR_2_PRO.event)(&sent(hex));
            (event, answer == Some(AIR_2_PRO.ask_mode))
        };
        // The rocker's up and down in volume mode, the top button's short press, a
        // long press of the rocker's up, and a short one.
        let recenter = "fd a7 fe bc 15 1d 00 00 00 00 00 07 06 f3 08 05 6c 00 00 00 00 00 02 00 00 00 08";
        assert_eq!(event(recenter), (Some(Event::Recenter), false));
        let down = "fd 91 ba 01 9e 1d 00 00 00 00 00 3f 20 fb 08 05 6c 00 00 00 00 00 03 00 00 00 09";
        assert_eq!(event(down), (Some(Event::Select), false));
        let dimming = "fd 48 14 c9 58 1d 00 00 00 00 00 2a 6a 16 0c 05 6c 00 00 00 00 00 01 00 00 00 0c 00 00 00 03";
        assert_eq!(event(dimming), (Some(Event::Note("a press: button 1, action 12, value 3".into())), false));
        let three_d = "fd 5e d2 99 4f 1d 00 00 00 00 00 62 2b 77 08 05 6c 00 00 00 00 00 02 00 00 00 0b 00 00 00 03";
        assert_eq!(event(three_d), (None, true));
        let brighter = "fd a4 6b 99 ba 1d 00 00 00 00 00 78 98 8d 05 05 6c 00 00 00 00 00 02 00 00 00 06 00 00 00 02";
        let note = Event::Note("a press: button 2, action 6, value 2".into());
        assert_eq!(event(brighter), (Some(note), false));
        let mode_1 = "fd fe d6 65 4b 16 00 00 00 00 00 c2 c8 32 00 07 00 00 00 00 00 00 00 01";
        assert_eq!(event(mode_1), (Some(Event::Mode(Mode::Mono)), false));
        let mode_3 = "fd 0a 6b 0c 8e 16 00 00 00 00 00 ff 4b bd 05 07 00 00 00 00 00 00 00 03";
        assert_eq!(event(mode_3), (Some(Event::Mode(Mode::Stereo)), false));
        let set = "fd 08 c4 0c ea 12 00 00 00 00 00 1c 2d bd 05 08";
        assert_eq!(event(set), (None, true));
        let heartbeat = "fd 41 34 89 5e 13 00 00 00 00 00 b2 b7 b5 01 02 6c 00 00 00 00 00 19";
        assert_eq!(event(heartbeat), (None, false));
        let unknown = "fd 2a ec 76 61 12 00 00 00 00 00 e7 2a 7a 00 18 6c 00 00 00 00 00 01";
        assert_eq!(event(unknown), (Some(Event::Note("a message 0x6c18 of 1 bytes".into())), false));
        let event = |id, data: &[u8]| (AIR_2_PRO.event)(&message(0, id, data)).0;
        assert_eq!(event(0x08, &[1]), Some(Event::Note("the display refused a mode".into())));
        let mut broken = message(0, 0x07, &[0, 1]);
        broken[2] ^= 1;
        let note = "a message framed or sealed wrong: fd 93 28 7a 79 13 00 00 …";
        assert_eq!((AIR_2_PRO.event)(&broken).0, Some(Event::Note(note.into())));
    }

    /// As the glasses told it on the board while somebody put them on, took them off and put them on again: at their
    /// start, with the change to side by side, off, and on. Only `6C04` counts, and only as the glasses send it.
    #[test]
    fn the_picture_goes_off_and_on_as_the_glasses_are_worn() {
        let picture = |(id, data): (u16, &[u8])| match (AIR_2_PRO.event)(&message(0, id, data)) {
            (Some(Event::Picture(on)), None) => Some(on),
            (Some(Event::Note(_)), None) => None,
            other => panic!("{other:?}"),
        };
        let told = |all: &[(u16, u8)]| -> Vec<_> { all.iter().filter_map(|&(id, on)| picture((id, &[on]))).collect() };
        assert_eq!(told(&[(0x6C18, 1), (0x6C04, 1), (0x6C18, 0), (0x6C18, 1)]), [true]);
        assert_eq!(told(&[(0x6C18, 0), (0x6C04, 0), (0x6C18, 1), (0x6C04, 1)]), [false, true]);
        for data in [&[][..], &[2], &[0, 0]] {
            assert_eq!(picture((0x6C04, data)), None, "{data:?}");
        }
    }

    /// Its display is known by its EDID, as the board read it, whatever its mode: no other, nor one that has none.
    #[test]
    fn its_display_is_known_by_its_edid() {
        let edid = |ids: [u8; 4]| [&[0, 255, 255, 255, 255, 255, 255, 0][..], &ids, &[0; 116]].concat();
        assert!(AIR_2_PRO.is_display(&edid([0x36, 0x47, 0x35, 0x31])));
        assert!(!AIR_2_PRO.is_display(&edid([0x36, 0x47, 0x35, 0x32])));
        assert!(!AIR_2_PRO.is_display(&edid([0x36, 0x47, 0x35, 0x31])[..11]) && !AIR_2_PRO.is_display(&[]));
    }

    /// The rocker's down selects in volume mode alone: outside it, where it steps
    /// the brightness, at its long press, which toggles volume mode, and at the
    /// other buttons' presses, it is a note, and so is a press too short to say
    /// what it did.
    #[test]
    fn the_rocker_s_down_selects_in_volume_mode() {
        let event = |data: &[u8]| (AIR_2_PRO.event)(&message(0, PRESSED, data));
        let press = |button, action| [button, 0, 0, 0, action, 0, 0, 0, 1];
        assert_eq!(event(&press(3, VOLUME_DOWN)), (Some(Event::Select), None));
        let note = |note: &str| (Some(Event::Note(note.into())), None);
        assert_eq!(event(&press(3, 0x07)), note("a press: button 3, action 7, value 1"));
        assert_eq!(event(&press(3, 0x0F)), note("a press: button 3, action 15, value 1"));
        assert_eq!(event(&press(2, 0x06)), note("a press: button 2, action 6, value 1"));
        assert_eq!(event(&press(1, 0x0C)), note("a press: button 1, action 12, value 1"));
        for short in [&[][..], &[3], &press(3, VOLUME_DOWN)[..8]] {
            assert_eq!(event(short), note(&format!("a message 0x6c05 of {} bytes", short.len())));
        }
    }

    #[test]
    fn only_a_whole_sealed_message_is_read() {
        let pressed = message(42, 0x6C05, &[1, 0, 0, 0, 0x0C, 0, 0, 0, 2]);
        assert_eq!(super::message(&pressed), Some((0x6C05, &pressed[22..31])));
        // Past its end, under its header's length, with another head, or with a
        // bit flipped.
        for (at, byte) in [(5, 60), (5, 16), (0, 0xAA), (20, 1), (2, pressed[2] ^ 1)] {
            let mut broken = pressed.clone();
            broken[at] = byte;
            assert_eq!(super::message(&broken), None, "byte {at} as {byte}");
        }
        assert_eq!(super::message(&pressed[..30]), None);
        assert_eq!(super::message(&[]), None);
        assert_eq!(super::message(&[0xFD; 7]), None);
    }

    #[test]
    fn only_a_whole_report_of_the_sensor_is_a_sample() {
        let good = report(1, ([0; 3], 1, 1), ([0; 3], 1, 1));
        assert!(sample(&good).is_some());
        assert!(sample(&good[..42]).is_some());
        assert!(sample(&good[..41]).is_none());
        assert!(sample(&[]).is_none());
        assert!(sample(AIR_2_PRO.start).is_none());
        let mut answer = good.clone();
        answer[0] = 0xAA;
        assert!(sample(&answer).is_none());
        assert!(sample(&report(1, ([1; 3], 1, 0), ([0; 3], 1, 1))).is_none());
        assert!(sample(&report(1, ([0; 3], 1, 1), ([1; 3], 1, 0))).is_none());
    }
}
