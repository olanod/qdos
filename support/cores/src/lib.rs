//! Which core of a device does which work, where some cores are faster than others: the shell's frames have a fast
//! one, what hears the user another, and the sound of a text is made on a slow one, so none of them holds up
//! another. At full speed that sound makes frames late even from another fast core, and with two of those at full
//! load a board's power may give out. What draws the panels is on any of the slower ones: as the kernel moved it
//! there from the other fast core while it drew, the frame of that moment took the GPU 2 ms longer. Nothing keeps
//! other programs off these cores.
//!
//! The kernel tells how fast each core is (`cpu_capacity`). Where they are all alike, or it doesn't tell, as on
//! most PCs, every thread stays on any.

#![forbid(unsafe_code)]

use std::{fs, sync::OnceLock};

use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};

/// A work with a core of its own.
#[derive(Clone, Copy)]
pub enum Work {
    Frames,
    Hearing,
    Speaking,
}

/// The cores that the thread which a process keeps to one of them had before, without that one; and those
/// that are slower than the fastest.
static OTHERS: OnceLock<[CpuSet; 2]> = OnceLock::new();

/// Keeps this thread on the core for `work`, and those that it starts from now on, but for one that
/// [leaves](leave) it, or [the fast ones](leave_fast). A process does so with one of its threads at most.
pub fn keep_to(work: Work) {
    // Without those that are offline.
    let Ok(all) = sched_getaffinity(None) else { return };
    let capacity = |core| {
        let capacity = fs::read_to_string(format!("/sys/devices/system/cpu/cpu{core}/cpu_capacity")).ok()?;
        Some((core, capacity.trim().parse().ok()?))
    };
    let known: Vec<_> = (0..CpuSet::MAX_CPU).filter(|&core| all.is_set(core)).filter_map(capacity).collect();
    if let Some(core) = core(work, &known) {
        stay_on(core, all, slower(&known));
    }
}

/// Has this thread leave the core that the one that started it is [kept to](keep_to), if it is to any.
pub fn leave() {
    if let Some([others, _]) = OTHERS.get() {
        set(others);
    }
}

/// The same, and all the others that are as fast as any.
pub fn leave_fast() {
    if let Some([_, slower]) = OTHERS.get() {
        set(slower);
    }
}

/// Keeps this thread on this one of `all` that it has, of which some are `slower`.
fn stay_on(core: usize, mut all: CpuSet, slower: CpuSet) {
    let mut one = CpuSet::new();
    one.set(core);
    if set(&one) {
        all.unset(core);
        // Only the first counts.
        let _ = OTHERS.set([all, slower]);
    }
}

fn set(cores: &CpuSet) -> bool {
    sched_setaffinity(None, cores).inspect_err(|error| eprintln!("a thread stays on the cores it has: {error}")).is_ok()
}

/// The core for `work`, of these with their capacities; none if they are all alike.
fn core(work: Work, known: &[(usize, u32)]) -> Option<usize> {
    let capacities = || known.iter().map(|&(_, capacity)| capacity);
    let (slowest, fastest) = (capacities().min()?, capacities().max()?);
    if slowest == fastest {
        return None;
    }
    let of = |wanted| known.iter().filter(move |&&(_, capacity)| capacity == wanted).map(|&(core, _)| core);
    let frames = of(fastest).next()?;
    match work {
        Work::Frames => Some(frames),
        // Of the fastest that are left, the last.
        Work::Hearing => {
            let left = known.iter().filter(|&&(core, _)| core != frames);
            left.max_by_key(|&&(_, capacity)| capacity).map(|&(core, _)| core)
        }
        Work::Speaking => of(slowest).next_back(),
    }
}

/// Those of these cores, with their capacities, that are slower than the fastest.
fn slower(known: &[(usize, u32)]) -> CpuSet {
    let fastest = known.iter().map(|&(_, capacity)| capacity).max();
    let mut slower = CpuSet::new();
    known.iter().filter(|&&(_, capacity)| Some(capacity) < fastest).for_each(|&(core, _)| slower.set(core));
    slower
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn each_work_has_a_core_where_some_are_faster() {
        let known = |known: &[_]| [Work::Frames, Work::Hearing, Work::Speaking].map(|work| core(work, known));
        let cores = |capacities: &[u32]| known(&capacities.iter().copied().enumerate().collect::<Vec<_>>());
        assert_eq!(cores(&[279, 279, 279, 279, 279, 279, 1024, 1024]), [Some(6), Some(7), Some(5)]);
        assert_eq!(cores(&[1024, 1024, 279, 279]), [Some(0), Some(1), Some(3)]);
        // One fast core, which the frames have.
        assert_eq!(cores(&[279, 279, 279, 1024]), [Some(3), Some(2), Some(2)]);
        assert_eq!(cores(&[279, 500, 500, 1024]), [Some(3), Some(2), Some(0)]);
        assert_eq!(cores(&[1024; 4]), [None; 3]);
        assert_eq!(cores(&[]), [None; 3]);
        // Two in the middle are offline.
        assert_eq!(known(&[(0, 279), (1, 279), (4, 279), (6, 1024), (7, 1024)]), [Some(6), Some(7), Some(4)]);
    }

    #[test]
    fn the_slower_cores_are_all_but_the_fastest() {
        let cores = |capacities: &[u32]| {
            let slower = slower(&capacities.iter().copied().enumerate().collect::<Vec<_>>());
            (0..CpuSet::MAX_CPU).filter(|&core| slower.is_set(core)).collect::<Vec<_>>()
        };
        assert_eq!(cores(&[279, 279, 279, 279, 279, 279, 1024, 1024]), [0, 1, 2, 3, 4, 5]);
        assert_eq!(cores(&[279, 500, 500, 1024]), [0, 1, 2]);
        assert_eq!(cores(&[1024; 4]), []);
    }

    /// Only a core that it was kept to by this: one that the user gave it (`taskset`) stays.
    #[test]
    fn a_thread_leaves_the_core_of_the_one_that_started_it() {
        let on = |go: fn()| thread::spawn(move || (go(), sched_getaffinity(None).unwrap()).1).join().unwrap();
        // On a thread of its own, as this one may do another test next.
        let done = thread::spawn(move || {
            let mut all = sched_getaffinity(None).unwrap();
            let mut cores = (0..CpuSet::MAX_CPU).filter(|&core| all.is_set(core));
            let first = cores.next().unwrap();
            let [mut one, mut slower] = [CpuSet::new(); 2];
            one.set(first);
            slower.set(cores.next_back().unwrap_or(first));
            assert!(set(&one));
            assert_eq!([leave, leave_fast].map(on), [one; 2]);
            stay_on(first, all, slower);
            assert_eq!(sched_getaffinity(None).unwrap(), one);
            all.unset(first);
            assert_eq!([leave, leave_fast].map(on), [if all.count() == 0 { one } else { all }, slower]);
        });
        done.join().unwrap();
    }
}
