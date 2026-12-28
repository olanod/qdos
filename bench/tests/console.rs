//! The console's engine against pseudo-terminals, whose master plays the board.
//!
//! A BREAK cannot be seen from a pty's master (its driver has no break control, so
//! `tcsendbreak` does nothing there): the SysRq tests check the keys and what the run says it sent.

use bench::console::{self, Port, Steps};
use regex::bytes::Regex;
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::{read, write},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
};
use std::{
    fs,
    io::{self, Write},
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The master, as the board's end, and the slave's path.
fn pty() -> (OwnedFd, PathBuf) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    (master, std::ffi::OsStr::from_bytes(name.as_bytes()).into())
}

/// What the master reads within `span`.
fn drain(master: &OwnedFd, span: Duration) -> Vec<u8> {
    let (mut out, mut buf, end) = (Vec::new(), [0; 256], Instant::now() + span);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if poll(&mut [PollFd::new(master, PollFlags::IN)], Some(&left.try_into().unwrap())).unwrap() > 0 {
            let n = read(master, &mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
    }
    out
}

/// What the run prints, shared with the test while it runs.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);

impl Write for Screen {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Screen {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// Waits until `needle` has been printed `times` times in all.
    fn wait(&self, needle: &str, times: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.text().matches(needle).count() < times {
            assert!(Instant::now() < deadline, "no {needle:?} ×{times} in:\n{}", self.text());
            thread::sleep(Duration::from_millis(10));
        }
    }
}

type Run = JoinHandle<(Result<(), String>, Vec<u8>)>;

/// Runs `steps` on the ttys the channel names, one per (re)connect.
fn start(steps: Steps, ports: mpsc::Receiver<PathBuf>) -> (Run, Screen) {
    let screen = Screen::default();
    let mut out = screen.clone();
    let run = thread::spawn(move || {
        let mut log = Vec::new();
        let result = console::run(&steps, || ports.try_recv().ok(), &mut out, &mut log);
        (result.map_err(|e| e.to_string()), log)
    });
    (run, screen)
}

/// A run on one pty, with the master once the run has opened it.
fn start_on_pty(steps: Steps) -> (Run, Screen, OwnedFd) {
    let (master, path) = pty();
    let (tx, rx) = mpsc::channel();
    tx.send(path).unwrap();
    let (run, screen) = start(steps, rx);
    screen.wait("opened", 1);
    (run, screen, master)
}

fn finish(run: Run) -> (Result<(), String>, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !run.is_finished() {
        assert!(Instant::now() < deadline, "the run goes on");
        thread::sleep(Duration::from_millis(10));
    }
    run.join().unwrap()
}

fn regex(re: &str) -> Option<Regex> {
    Some(Regex::new(re).unwrap())
}

const SPAN: Option<Duration> = Some(Duration::from_secs(10));

#[test]
fn lines_are_stamped_and_logged_until_the_regex() {
    let (run, screen, master) = start_on_pty(Steps { until: regex("login:"), span: SPAN, ..Steps::default() });
    write(&master, b"one\r\n").unwrap();
    screen.wait("one", 1);
    thread::sleep(Duration::from_millis(150));
    write(&master, b"\r\ntwo\r\nlogin: ").unwrap();
    let (result, log) = finish(run);
    assert_eq!(result, Ok(()));
    assert_eq!(log, b"one\r\n\r\ntwo\r\nlogin: ");
    let text = screen.text();
    let lines: Vec<(f64, &str)> = text.lines().map(|l| (l[..8].trim().parse().unwrap(), &l[9..])).collect();
    assert_eq!(lines.iter().map(|l| l.1).skip(1).collect::<Vec<_>>(), ["one", "", "two", "login: "], "{text}");
    assert!(lines.is_sorted_by(|a, b| a.0 <= b.0), "{text}");
    assert!(lines[2].0 - lines[1].0 >= 0.1, "the stamps are not the times of arrival:\n{text}");
}

#[test]
fn a_timeout_fails_with_the_last_lines() {
    let span = Some(Duration::from_millis(800));
    let (run, _, master) = start_on_pty(Steps { until: regex("never"), span, ..Steps::default() });
    write(&master, b"almost\r\nthere").unwrap();
    let error = finish(run).0.unwrap_err();
    assert!(error.contains("/never/") && error.ends_with("almost\nthere"), "{error}");
}

#[test]
fn a_step_never_sent_fails() {
    let span = Some(Duration::from_millis(300));
    let (_tx, rx) = mpsc::channel();
    let (run, _) = start(Steps { send: Some("help".into()), span, ..Steps::default() }, rx);
    let error = finish(run).0.unwrap_err();
    assert!(error.starts_with("no open console"), "{error}");
}

#[test]
fn a_watch_without_a_wait_ends_well() {
    let span = Some(Duration::from_millis(600));
    let (run, screen, master) = start_on_pty(Steps { span, ..Steps::default() });
    write(&master, b"=> ").unwrap();
    assert_eq!(finish(run).0, Ok(()));
    assert!(screen.text().ends_with(" => \n"), "the last line was not printed");
}

/// Keys only from U-Boot proper's banner on, none for SPL's, and none once at the
/// prompt; then the line, and a wait that the prompt before it does not satisfy.
#[test]
fn u_boot_is_stopped_at_its_prompt_then_the_line_sent() {
    let steps =
        Steps { uboot: true, send: Some("fastboot usb 0".into()), until: regex("=>"), span: SPAN, ..Steps::default() };
    let (run, screen, master) = start_on_pty(steps);
    write(&master, b"U-Boot SPL 2025.04 (Dec 01 2025)\r\nDRAM: 4 GiB\r\n").unwrap();
    assert_eq!(drain(&master, Duration::from_millis(400)), b"", "a key for SPL");
    write(&master, b"\r\n\r\nU-Boot 2025.04 (Dec 01 2025)\r\n\r\nModel: Radxa\r\n").unwrap();
    let keys = drain(&master, Duration::from_millis(350));
    assert!(keys.len() >= 2 && keys.iter().all(|&b| b == b' '), "{keys:?}");
    write(&master, b"=> ").unwrap();
    let sent = drain(&master, Duration::from_millis(300));
    assert!(sent.ends_with(b"fastboot usb 0\r"), "{sent:?}");
    assert!(sent.trim_ascii_start().starts_with(b"fastboot"), "keys after the prompt: {sent:?}");
    assert!(!run.is_finished(), "the prompt before the line satisfied the wait");
    write(&master, b"fastboot usb 0\r\n=> ").unwrap();
    assert_eq!(finish(run).0, Ok(()));
    let text = screen.text();
    let marks: Vec<_> =
        text.lines().filter_map(|l| l.get(9..)).filter(|l| l.starts_with("---") || l.starts_with("=>")).collect();
    assert_eq!(marks[1..], ["=> ", "--- sent \"fastboot usb 0\"", "=> "], "{text}");
}

#[test]
fn u_boot_alone_ends_at_the_prompt() {
    let (run, _, master) = start_on_pty(Steps { uboot: true, span: SPAN, ..Steps::default() });
    write(&master, b"U-Boot 2025.04\r\n").unwrap();
    drain(&master, Duration::from_millis(150));
    write(&master, b"=>  ").unwrap();
    assert_eq!(finish(run).0, Ok(()));
}

#[test]
fn a_sysrq_key_that_is_answered_is_sent_once() {
    let (run, screen, master) =
        start_on_pty(Steps { sysrq: Some(b'w'), until: regex("Show Blocked"), span: SPAN, ..Steps::default() });
    // The answer to an earlier key.
    write(&master, b"sysrq: HELP\r\n").unwrap();
    assert_eq!(drain(&master, Duration::from_millis(150)), b"", "no pause after the BREAK");
    screen.wait("sent 'w'", 1);
    write(&master, b"sysrq: Show Blocked State\r\n").unwrap();
    assert_eq!(finish(run).0, Ok(()));
    assert_eq!(sent(&screen), ["a BREAK", "'w'"]);
}

#[test]
fn a_sysrq_key_without_an_answer_is_sent_as_the_a7z_needs_it() {
    let (run, screen, master) =
        start_on_pty(Steps { sysrq: Some(b'w'), until: regex("Show Blocked"), span: SPAN, ..Steps::default() });
    screen.wait("sent 'w'", 3);
    assert_eq!(drain(&master, Duration::from_millis(100)), b"www");
    write(&master, b"sysrq: Show Blocked State\r\n").unwrap();
    assert_eq!(finish(run).0, Ok(()));
    assert_eq!(sent(&screen), ["a BREAK", "'w'", "a BREAK", "a BREAK", "'w'", "'w'"]);
}

/// The other side closes in the middle: the key starts anew if it has not gone out, and is let be if it has.
#[test]
fn a_sysrq_key_cut_short_is_sent_whole_or_not_again() {
    let (first, path) = pty();
    let (tx, rx) = mpsc::channel();
    tx.send(path).unwrap();
    let (run, screen) =
        start(Steps { sysrq: Some(b'b'), until: regex("U-Boot"), span: SPAN, ..Steps::default() }, rx);
    let reopened = |gone: OwnedFd, times| {
        drop(gone);
        screen.wait("closed", times);
        let (next, path) = pty();
        tx.send(path).unwrap();
        next
    };
    screen.wait("sent a BREAK", 1);
    let second = reopened(first, 1);
    screen.wait("sent 'b'", 1);
    assert_eq!(sent(&screen), ["a BREAK", "a BREAK", "'b'"]);
    let third = reopened(second, 2);
    screen.wait("opened", 3);
    assert_eq!(drain(&third, Duration::from_millis(1000)), b"");
    write(&third, b"U-Boot 2026.04\r\n").unwrap();
    assert_eq!(finish(run).0, Ok(()));
    assert_eq!(sent(&screen), ["a BREAK", "a BREAK", "'b'"]);
    assert!(screen.text().contains("--- the SysRq key was not sent in full"));
}

/// What the run says it sent.
fn sent(screen: &Screen) -> Vec<String> {
    screen.text().lines().filter_map(|line| Some(line.split_once("--- sent ")?.1.to_string())).collect()
}

#[test]
fn ctrl_c_goes_alone() {
    let (run, _, master) = start_on_pty(Steps { ctrl_c: true, until: regex("=>"), span: SPAN, ..Steps::default() });
    assert_eq!(drain(&master, Duration::from_millis(200)), b"\x03");
    write(&master, b"\rCTRL+C - Operation aborted.\r\n=> ").unwrap();
    assert_eq!(finish(run).0, Ok(()));
}

/// The other side closes: the run reopens the port, and only what comes after
/// counts.
#[test]
fn the_console_is_reopened_when_it_goes() {
    let (first, path) = pty();
    let (tx, rx) = mpsc::channel();
    tx.send(path).unwrap();
    let (run, screen) = start(Steps { until: regex("^ready$"), span: SPAN, ..Steps::default() }, rx);
    screen.wait("opened", 1);
    write(&first, b"before\r\nrea").unwrap();
    screen.wait("before", 1);
    drop(first);
    screen.wait("closed", 1);
    let (second, path) = pty();
    tx.send(path).unwrap();
    screen.wait("opened", 2);
    write(&second, b"dy\r\nready\r\n").unwrap();
    let (result, log) = finish(run);
    assert_eq!(result, Ok(()));
    assert_eq!(log, b"before\r\nready\r\nready\r\n");
    let text = screen.text();
    let lines: Vec<_> = text.lines().map(|l| &l[9..]).collect();
    assert!(lines[2].starts_with("rea") && lines[3].starts_with("--- closed"), "{text}");
    assert_eq!(lines[5..], ["dy", "ready"], "{text}");
}

/// A port is a path or USB ids. A fake `/sys`: an ESP32-S3 and a CH343 on `cdc_acm`, a
/// serial port without USB, and an FTDI on usb-serial, whose ids are one level further
/// up.
#[test]
fn a_usb_adapter_is_found_by_its_ids() {
    assert!("1a86:zz".parse::<Port>().is_err());
    let sys = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sys");
    let _ = fs::remove_dir_all(&sys);
    let device = |tty: &str, dev: &str, ids: &str, ids_at: &str| {
        let dev = sys.join(dev);
        fs::create_dir_all(&dev).unwrap();
        fs::create_dir_all(sys.join("class/tty").join(tty)).unwrap();
        std::os::unix::fs::symlink(&dev, sys.join("class/tty").join(tty).join("device")).unwrap();
        if let Some((vendor, product)) = ids.split_once(':') {
            fs::write(sys.join(ids_at).join("idVendor"), format!("{vendor}\n")).unwrap();
            fs::write(sys.join(ids_at).join("idProduct"), format!("{product}\n")).unwrap();
        }
    };
    device("ttyACM0", "usb1/1-1/1-1:1.0", "303a:1001", "usb1/1-1");
    device("ttyACM1", "usb1/1-2/1-2:1.0", "1a86:55d3", "usb1/1-2");
    device("ttyS0", "platform/serial8250", "", "");
    device("ttyUSB0", "usb1/1-3/1-3:1.0/ttyUSB0", "0403:6001", "usb1/1-3");
    let find = |port: &str| port.parse::<Port>().unwrap().find(&sys);
    assert_eq!(find("1a86:55d3"), Some("/dev/ttyACM1".into()));
    assert_eq!(find("303a:1001"), Some("/dev/ttyACM0".into()));
    assert_eq!(find("0403:6001"), Some("/dev/ttyUSB0".into()));
    assert_eq!(find("1a86:7523"), None);
    assert_eq!(find("/dev/ttyS0"), Some("/dev/ttyS0".into()));
}
