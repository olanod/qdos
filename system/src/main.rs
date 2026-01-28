use rustix::mount::{MountFlags, mount};
use std::{thread::sleep, time::Duration};

fn main() {
    let _ = std::fs::create_dir_all("/proc");
    let _ = std::fs::create_dir_all("/sys");
    let _ = mount("proc", "/proc", "proc", MountFlags::empty(), c"");
    let _ = mount("sysfs", "/sys", "sysfs", MountFlags::empty(), c"");

    loop {
        sleep(Duration::from_secs(1));
    }
}
