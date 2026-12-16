//! XREAL's glasses: the Air 2 Pro, whose motion sensor is USB interface 3, a HID
//! interface of XREAL's own protocol. The protocol is reverse-engineered: this is
//! what `ar-drivers-rs` (`src/nreal_air.rs`) and the community's driver
//! (gitlab.com/TheJackiMonster/nrealAirLinuxDriver, `interface_lib/src/device_imu.c`)
//! agree on, and a board run confirmed.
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
//! The glasses also hold a calibration (gyroscope and accelerometer biases), which
//! neither source applies as it is stored; the fusion learns the gyroscope's bias.

use crate::{G, Model, Sample};

pub const AIR_2_PRO: Model = Model {
    name: "XREAL Air 2 Pro",
    vendor: 0x3318,
    product: 0x0432,
    // As XREAL states it.
    fov: 46f32.to_radians(),
    imu: 3,
    start: &command(0x19, 1),
    report: 64,
    sample,
};

/// Where the gyroscope's multiplier is, and the accelerometer's.
const GYRO: usize = 12;
const ACCEL: usize = 27;

/// The report of command `id` with the one byte `data`. Built at compile time, so
/// with no slice indexed by a variable.
const fn command(id: u8, data: u8) -> [u8; 64] {
    // Its length, 4 (little-endian), the command and its data.
    let sealed = [4, 0, id, data];
    let crc = crc32(&sealed).to_le_bytes();
    let mut report = [0; 64];
    report[0] = 0xAA;
    report[1] = crc[0];
    report[2] = crc[1];
    report[3] = crc[2];
    report[4] = crc[3];
    report[5] = sealed[0];
    report[6] = sealed[1];
    report[7] = sealed[2];
    report[8] = sealed[3];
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
