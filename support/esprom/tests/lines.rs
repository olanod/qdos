//! The reset sequences, as the chip would see them: one (DTR, RTS) pair per step.

use esprom::{Lines, enter_download, run_firmware};
use std::{io, time::Instant};

/// Each pair set, and when.
struct Recorder(Vec<((bool, bool), Instant)>);

impl Lines for Recorder {
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        self.0.push(((dtr, rts), Instant::now()));
        Ok(())
    }
}

/// (DTR, RTS) as numbers, and how long each was held, in milliseconds.
fn run(sequence: fn(&mut Recorder) -> io::Result<()>) -> (Vec<(u8, u8)>, Vec<u128>) {
    let mut recorder = Recorder(vec![]);
    sequence(&mut recorder).unwrap();
    let ends = recorder.0.iter().map(|(_, t)| *t).skip(1).chain([Instant::now()]);
    let held = recorder.0.iter().zip(ends).map(|((_, t), end)| (end - *t).as_millis()).collect();
    (recorder.0.iter().map(|&((d, r), _)| (d.into(), r.into())).collect(), held)
}

const RESET: (u8, u8) = (0, 1);

/// The port opens at (1,1). From there, and between any two steps, both lines change
/// in one step, so the chip sees (0,1) only where it is meant to reset.
#[test]
fn into_download_mode() {
    let (pairs, held) = run(enter_download);
    // The flag at (1,0), then the reset through (1,1), which keeps it.
    assert_eq!(pairs, [(0, 0), (1, 0), (1, 1), RESET, (0, 0)]);
    assert!(held[0] >= 100 && held[1] >= 100 && held[3] >= 10, "{held:?}");
    // The reset is held 10 ms, not esptool's 100: the caller connects at once.
    assert!(held[3] < 60, "{held:?}");
}

#[test]
fn into_the_firmware() {
    let (pairs, held) = run(run_firmware);
    // The flag cleared at (0,0) first.
    assert_eq!(pairs, [(0, 0), RESET, (0, 0)]);
    assert!(held[0] >= 100 && held[1] >= 200, "{held:?}");
}
