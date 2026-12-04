//! The reset sequences, as the chip would see them: one (DTR, RTS) pair per step.

use esprom::{Lines, enter_download, run_firmware};
use std::{
    io,
    time::{Duration, Instant},
};

/// Each pair set, and when.
struct Recorder(Vec<((bool, bool), Instant)>);

impl Lines for Recorder {
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        self.0.push(((dtr, rts), Instant::now()));
        Ok(())
    }
}

/// (DTR, RTS) as numbers, and the least time held.
fn run(sequence: fn(&mut Recorder) -> io::Result<()>) -> Vec<((u8, u8), Duration)> {
    let mut recorder = Recorder(vec![]);
    sequence(&mut recorder).unwrap();
    let end = Instant::now();
    let times: Vec<Instant> = recorder.0.iter().map(|(_, t)| *t).skip(1).chain([end]).collect();
    recorder.0.iter().zip(times).map(|(&((d, r), t), next)| ((d.into(), r.into()), next - t)).collect()
}

const RESET: (u8, u8) = (0, 1);

#[test]
fn into_download_mode() {
    let steps = run(enter_download);
    let pairs: Vec<_> = steps.iter().map(|(p, _)| *p).collect();
    // The flag at (1,0), then the reset through (1,1), which keeps it.
    assert_eq!(pairs, [(0, 0), (1, 0), (1, 1), RESET, (0, 0)]);
    for (i, min) in [(0, 100), (1, 100), (3, 10)] {
        assert!(steps[i].1 >= Duration::from_millis(min), "{steps:?}");
    }
    // The reset is held 10 ms, not esptool's 100: the caller connects at once.
    assert!(steps[3].1 < Duration::from_millis(60), "{steps:?}");
}

#[test]
fn into_the_firmware() {
    let steps = run(run_firmware);
    let pairs: Vec<_> = steps.iter().map(|(p, _)| *p).collect();
    // The flag cleared at (0,0) first.
    assert_eq!(pairs, [(0, 0), RESET, (0, 0)]);
    assert!(steps[0].1 >= Duration::from_millis(100) && steps[1].1 >= Duration::from_millis(200), "{steps:?}");
}

/// The port opens at (1,1). From there, and between any two steps, both lines change
/// in one step, so the chip sees (0,1) only where it is meant to reset.
#[test]
fn only_the_reset_step_is_dtr_low_rts_high() {
    for sequence in [enter_download as fn(&mut Recorder) -> io::Result<()>, run_firmware] {
        let pairs: Vec<_> = run(sequence).into_iter().map(|(p, _)| p).collect();
        assert_eq!(pairs.iter().filter(|&&p| p == RESET).count(), 1);
        assert_ne!(pairs[0], RESET, "the first step from an open port");
    }
}
