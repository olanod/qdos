//! The thread that sets the speed of the first core, and of those that share it, stays off that core.
//!
//! Boards' interrupts come to the first core, unless they are told otherwise. On the A733 the cores that share
//! a speed nearly stand still while it changes, hundreds of times a second. An interrupt that comes to the core
//! which sets it then makes that last longer, and what waits for one is late, such as the shell's frames. The
//! kernel leaves the thread where it first ran, so without this some boots are slow and others aren't.

use std::{fs, io, path::Path};

use rustix::thread::{Pid, sched_getaffinity, sched_setaffinity};
use tracing::{info, warn};

/// As the kernel names it, by the first of the cores. There is none if they have one speed only, or can be set
/// without a thread.
const THREAD: &str = "sugov:0";

/// Called once the drivers are loaded, which start the thread, and before any app runs, as that could have the
/// same name. The thread stays until all its cores are off, which the first never is, or another governor is set.
pub fn start() {
    let Some(thread) = thread(Path::new("/proc"), THREAD) else { return };
    match leaves_first(thread) {
        Ok(true) => info!("The cores' speed is no longer set on core 0"),
        Ok(false) => {}
        Err(e) => warn!("The cores' speed may be set on core 0, which makes some boots slow: {e}"),
    }
}

/// The thread of that name.
fn thread(proc: &Path, name: &str) -> Option<Pid> {
    let mut all = fs::read_dir(proc).ok()?.flatten();
    all.find_map(|entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let comm = fs::read_to_string(entry.path().join("comm")).ok()?;
        (comm.trim_end() == name).then(|| Pid::from_raw(pid))?
    })
}

/// Has it run only on the others of its cores, if there are any.
fn leaves_first(thread: Pid) -> io::Result<bool> {
    let mut cores = sched_getaffinity(Some(thread))?;
    cores.unset(0);
    let others = cores.count() > 0;
    if others {
        sched_setaffinity(Some(thread), &cores)?;
    }
    Ok(others)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::thread::{CpuSet, gettid};

    #[test]
    fn a_thread_is_found_by_its_whole_name() {
        let proc = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/test-speed-proc");
        let _ = fs::remove_dir_all(&proc);
        for (entry, name) in [("7", "sugov:01\n"), ("self", "sugov:0\n"), ("112", "sugov:0\n"), ("113", "sugov:6\n")] {
            fs::create_dir_all(proc.join(entry)).unwrap();
            fs::write(proc.join(entry).join("comm"), name).unwrap();
        }
        // One that ended meanwhile.
        fs::create_dir_all(proc.join("8")).unwrap();
        assert_eq!(thread(&proc, THREAD), Pid::from_raw(112));
        assert_eq!(thread(&proc, "sugov:4"), None);
        assert_eq!(thread(&proc.join("none"), THREAD), None);
    }

    /// With no other core it stays.
    #[test]
    fn a_thread_leaves_the_first_core() {
        // On a thread of its own, as this one may do another test next.
        let done = std::thread::spawn(|| {
            let all = sched_getaffinity(None).unwrap();
            let mut others = all;
            others.unset(0);
            assert_eq!(leaves_first(gettid()).unwrap(), others.count() > 0);
            assert_eq!(sched_getaffinity(None).unwrap(), if others.count() > 0 { others } else { all });
            if all.is_set(0) {
                let mut first = CpuSet::new();
                first.set(0);
                sched_setaffinity(None, &first).unwrap();
                assert!(!leaves_first(gettid()).unwrap());
                assert_eq!(sched_getaffinity(None).unwrap(), first);
            }
        });
        done.join().unwrap();
    }
}
