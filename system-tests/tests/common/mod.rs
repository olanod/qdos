//! A VM for the tests that boot an image: QEMU with its serial console in a file
//! and its monitor on standard input, judged by the serial log since QEMU's exit
//! status says nothing (a crash and a clean stop both power off).

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

// Under KVM; an emulated board gets `slowdown` times as long.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// The repository's root.
pub fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

/// An empty `target/<suite>/<test>/` for the files of a test.
pub fn work_dir(suite: &str, test: &str) -> PathBuf {
    let work = root().join("target").join(suite).join(test);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).unwrap();
    work
}

/// A booting VM, killed when the test ends early.
pub struct Vm {
    qemu: Child,
    slowdown: u32,
    serial: PathBuf,
}

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.qemu.kill();
        let _ = self.qemu.wait();
    }
}

impl Vm {
    /// Starts `qemu` with no display and its serial log in `work`. Timeouts are
    /// multiplied by `slowdown`.
    pub fn start(mut qemu: Command, work: &Path, slowdown: u32) -> Vm {
        let serial = work.join("serial.log");
        let qemu = qemu
            .args(["-display", "none"])
            .arg("-serial")
            .arg(format!("file:{}", serial.display()))
            // The monitor reads our commands from its standard input.
            .args(["-monitor", "stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("start {}: {e}", qemu.get_program().display()));
        Vm { qemu, slowdown, serial }
    }

    /// The serial log: kernel and daemon output interleave on the console and may split UTF-8.
    pub fn log(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.serial).unwrap_or_default()).into_owned()
    }

    pub fn exited(&mut self) -> bool {
        self.qemu.try_wait().expect("poll qemu").is_some()
    }

    /// Polls the log until `done` holds of it, QEMU exits or `timeout` (times the
    /// board's slowdown) passes.
    pub fn wait_until(&mut self, timeout: Duration, done: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + timeout * self.slowdown;
        while !done(&self.log()) && !self.exited() && Instant::now() < deadline {
            sleep(Duration::from_millis(100));
        }
    }

    /// Runs `command` in QEMU's monitor.
    pub fn monitor(&mut self, command: &str) {
        let stdin = self.qemu.stdin.as_mut().expect("qemu's standard input is a pipe");
        writeln!(stdin, "{command}").expect("write to the qemu monitor");
    }

    /// Sends `keys` to the VM and waits for QEMU to exit.
    pub fn end(&mut self, keys: &str) {
        self.monitor(&format!("sendkey {keys}"));
        let stopping = Instant::now();
        self.wait_until(STOP_TIMEOUT, |_| false);
        println!("waited {:?} for the system to stop", stopping.elapsed());
    }

    /// Requires `markers` anywhere in the log, then the lines of `ending` in
    /// their order, no `PANIC`, and QEMU exited.
    pub fn check(&mut self, markers: &[&str], ending: &[&str]) {
        let log = self.log();
        let mut rest = log.as_str();
        let mut missing: Vec<_> = markers.iter().filter(|m| !log.contains(**m)).collect();
        for line in ending {
            match rest.find(line) {
                Some(at) => rest = &rest[at + line.len()..],
                None => missing.push(line),
            }
        }
        let lines: Vec<_> = log.lines().collect();
        let tail = lines[lines.len().saturating_sub(40)..].join("\n");
        let panicked = log.contains("PANIC");
        let exited = self.exited();
        assert!(
            missing.is_empty() && !panicked && exited,
            "boot test failed (missing {missing:?}, PANIC: {panicked}, qemu exited: {exited}); \
             serial log {}:\n{tail}",
            self.serial.display(),
        );
    }
}
