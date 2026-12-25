//! Which core of a device does which work, where some cores are faster than others: the shell's frames have a fast one
//! to themselves, what hears the user has another, and the sound of a text is made on a slow one. At full speed
//! that sound makes frames late even from another fast core, and with two of those at full load a board's power
//! may give out.
//!
//! The kernel tells how fast each core is (`cpu_capacity`). Where they are all alike, or it doesn't tell, as on
//! most PCs, every thread stays on any.

#![forbid(unsafe_code)]

use std::fs;

use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};

/// A work with a core of its own.
#[derive(Clone, Copy)]
pub enum Work {
    Frames,
    Hearing,
    Speaking,
}

/// Keeps this thread on the core for `work`, and those that it starts from now on, but for one that
/// [leaves](leave) it.
pub fn keep_to(work: Work) {
    let capacity = |core| fs::read_to_string(format!("/sys/devices/system/cpu/cpu{core}/cpu_capacity")).ok();
    let capacities: Vec<_> = (0..CpuSet::MAX_CPU).map_while(|core| capacity(core)?.trim().parse().ok()).collect();
    if let Some(core) = core(work, &capacities) {
        stay_on(|other| other == core);
    }
}

/// Has this thread leave the core that the one that started it is kept to, for any other.
pub fn leave() {
    let Ok(kept) = sched_getaffinity(None) else { return };
    if kept.count() == 1 {
        stay_on(|core| !kept.is_set(core));
    }
}

fn stay_on(these: impl Fn(usize) -> bool) {
    let mut cores = CpuSet::new();
    (0..CpuSet::MAX_CPU).filter(|&core| these(core)).for_each(|core| cores.set(core));
    if let Err(error) = sched_setaffinity(None, &cores) {
        eprintln!("a thread stays on the cores it has: {error}");
    }
}

/// The core for `work`, of those with these capacities; none if they are all alike.
fn core(work: Work, capacities: &[u32]) -> Option<usize> {
    let (slowest, fastest) = (capacities.iter().min()?, capacities.iter().max()?);
    if slowest == fastest {
        return None;
    }
    let frames = capacities.iter().position(|capacity| capacity == fastest)?;
    match work {
        Work::Frames => Some(frames),
        // Of the fastest that are left, the last.
        Work::Hearing => (0..capacities.len()).filter(|&core| core != frames).max_by_key(|&core| capacities.get(core)),
        Work::Speaking => capacities.iter().rposition(|capacity| capacity == slowest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_work_has_a_core_where_some_are_faster() {
        let cores = |capacities: &[u32]| [Work::Frames, Work::Hearing, Work::Speaking].map(|work| core(work, capacities));
        assert_eq!(cores(&[279, 279, 279, 279, 279, 279, 1024, 1024]), [Some(6), Some(7), Some(5)]);
        assert_eq!(cores(&[1024, 1024, 279, 279]), [Some(0), Some(1), Some(3)]);
        // One fast core, which the frames have.
        assert_eq!(cores(&[279, 279, 279, 1024]), [Some(3), Some(2), Some(2)]);
        assert_eq!(cores(&[279, 500, 500, 1024]), [Some(3), Some(2), Some(0)]);
        assert_eq!(cores(&[1024; 4]), [None; 3]);
        assert_eq!(cores(&[]), [None; 3]);
    }

    /// On threads of their own, as a test's thread may do another test next.
    #[test]
    fn a_thread_leaves_the_core_of_the_one_that_started_it() {
        std::thread::spawn(|| {
            let all = sched_getaffinity(None).unwrap();
            let on = (0..CpuSet::MAX_CPU).find(|&core| all.is_set(core)).unwrap();
            stay_on(|core| core == on);
            let left = std::thread::spawn(|| (leave(), sched_getaffinity(None).unwrap()).1).join().unwrap();
            assert_eq!((left.is_set(on), left.count()), (all.count() == 1, (all.count() - 1).max(1)));
        })
        .join()
        .unwrap();
    }
}
