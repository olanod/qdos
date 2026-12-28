//! The board's serial console, held by one process for a whole step, so that no two
//! readers split its output and nothing is lost between them.
//!
//! [`run`] reopens the port whenever it goes away (the adapter unplugged, or the board
//! powering it off), prints each line with the seconds since the start, and does its
//! [`Steps`] in a fixed order: stop U-Boot, send a SysRq key, Ctrl-C, a line, then
//! wait for a regex.

use regex::bytes::Regex;
use std::{
    collections::VecDeque,
    error::Error,
    fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    str::FromStr,
    thread,
    time::{Duration, Instant},
};
use tty::Tty;

/// U-Boot proper's banner, which SPL's ("U-Boot SPL 2025…") does not match.
const BANNER: &str = r"U-Boot 20\d\d";
/// How often a key goes to U-Boot until its prompt shows: with `bootdelay=0` there is
/// no countdown to wait for, only the one check for a key.
const KEY_EVERY: Duration = Duration::from_millis(100);
/// What a SysRq key is sent as, until the kernel answers. After a BREAK, Linux takes the next
/// character as the key, and a second BREAK as a change of mind. On the A7Z's UART the BREAK's mark
/// is still there for the next character, which mainline Linux therefore takes for another BREAK:
/// there only the last key counts, and elsewhere only the first.
const SYSRQ: &[Beat] = &[Beat::Break, Beat::Key, Beat::Break, Beat::Break, Beat::Key, Beat::Key];
/// After each of them, as measured to work on the board; the kernel answers sooner.
const SYSRQ_GAP: Duration = Duration::from_millis(300);
/// The start of the kernel's answer.
const SYSRQ_ANSWER: &[u8] = b"sysrq: ";
/// Between attempts to open a port that is not there.
const RETRY: Duration = Duration::from_millis(200);
/// A longer line is cut, so that output without newlines does not grow without bound.
const LINE_MAX: usize = 4096;
/// The lines a failure shows.
const TAIL: usize = 10;

/// What one run does, in this order. Each wait (`uboot`, `until`) counts only output
/// that came after the previous step and the last reconnect.
#[derive(clap::Args, Default)]
pub struct Steps {
    /// Stop U-Boot at its prompt: from its banner on, a key every 0.1 s until `=>`.
    #[arg(long)]
    pub uboot: bool,
    /// A magic SysRq key: a BREAK, then the key. If the kernel doesn't answer, two BREAKs and
    /// the key twice, which the A7Z's UART needs; a kernel that didn't want them gets the keys as text.
    /// Takes up to 3 s.
    #[arg(long, value_name = "KEY", value_parser = ascii_key)]
    pub sysrq: Option<u8>,
    /// Ctrl-C, alone: a carriage return after it would repeat U-Boot's last command.
    #[arg(long)]
    pub ctrl_c: bool,
    /// A line to send, with a carriage return appended.
    #[arg(long, value_name = "TEXT")]
    pub send: Option<String>,
    /// Wait for this regex, matched against each line as it arrives.
    #[arg(long, value_name = "REGEX")]
    pub until: Option<Regex>,
    /// Give up after this many seconds; with nothing to wait for, watch this long.
    /// Without it, wait or watch forever.
    #[arg(long = "for", value_name = "SECONDS", value_parser = seconds)]
    pub span: Option<Duration>,
}

/// The adapter: a tty's path, or the USB ids of the device to find.
#[derive(Clone, Debug, PartialEq)]
pub enum Port {
    Path(PathBuf),
    Usb { vendor: u16, product: u16 },
}

impl Port {
    /// The tty to open now, if any. A USB adapter is looked up in `sys` (`/sys`) at
    /// each call, since its node can change when it comes back.
    pub fn find(&self, sys: &Path) -> Option<PathBuf> {
        let (vendor, product) = match self {
            Port::Path(path) => return Some(path.clone()),
            Port::Usb { vendor, product } => (*vendor, *product),
        };
        let class = sys.join("class/tty");
        let mut names: Vec<_> = fs::read_dir(&class).ok()?.flatten().map(|e| e.file_name()).collect();
        names.sort();
        let id = |dir: &Path, file| u16::from_str_radix(fs::read_to_string(dir.join(file)).ok()?.trim(), 16).ok();
        // The device's link leads to the USB interface (cdc_acm) or a port below it
        // (usb-serial); the ids are on the USB device above.
        let matches = |name: &_| {
            fs::canonicalize(class.join(name).join("device")).is_ok_and(|dev| {
                dev.ancestors()
                    .take(3)
                    .any(|d| id(d, "idVendor") == Some(vendor) && id(d, "idProduct") == Some(product))
            })
        };
        names.into_iter().find(matches).map(|name| Path::new("/dev").join(name))
    }
}

impl FromStr for Port {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let hex = |s| u16::from_str_radix(s, 16).ok();
        match s.split_once(':') {
            Some((v, p)) if !s.contains('/') => match (hex(v), hex(p)) {
                (Some(vendor), Some(product)) => Ok(Port::Usb { vendor, product }),
                _ => Err(format!("{s}: not a USB VID:PID in hex")),
            },
            _ => Ok(Port::Path(s.into())),
        }
    }
}

/// Does `steps` on the console that `find` names, writing its stamped lines to `out`
/// and the raw bytes to `log`. Fails if `steps.span` passes before what it waits for.
pub fn run(
    steps: &Steps,
    mut find: impl FnMut() -> Option<PathBuf>,
    out: &mut impl Write,
    log: &mut impl Write,
) -> Result<(), Box<dyn Error>> {
    let banner = Regex::new(BANNER)?;
    let mut screen = Screen { start: Instant::now(), out, line: Vec::new(), tail: VecDeque::new() };
    let deadline = steps.span.map(|span| screen.start + span);
    let mut todo = Todo {
        uboot: steps.uboot,
        banner: false,
        sysrq: steps.sysrq.map(|key| (key, SYSRQ)),
        ctrl_c: steps.ctrl_c,
        send: steps.send.as_deref(),
    };
    let (mut port, mut failed, mut next_at, mut buf) = (None::<Tty>, String::new(), screen.start, [0; 4096]);
    loop {
        let now = Instant::now();
        if deadline.is_some_and(|d| now >= d) {
            screen.end_line()?;
            let waited = match (&todo, &steps.until) {
                (Todo { uboot: true, .. }, _) => "U-Boot's prompt".to_string(),
                (Todo { sysrq: Some((_, left)), .. }, _) if left.len() < SYSRQ.len() => {
                    // The kernel may still wait for a key, which the next BREAK would end.
                    "answer to the SysRq key, not yet sent in full (try again, twice if need be)".to_string()
                }
                // A step left unsent: the console never opened.
                (todo, _) if !todo.done() => "open console".to_string(),
                (_, Some(until)) => format!("/{until}/"),
                _ => return Ok(()),
            };
            return Err(format!(
                "no {waited} in {:?}; the last lines:\n{}",
                steps.span.unwrap_or_default(),
                screen.tail()
            )
            .into());
        }
        let Some(tty) = port.as_mut() else {
            if let Some(path) = find() {
                match Tty::open(&path) {
                    Ok(tty) => {
                        screen.mark(format_args!("{} opened", path.display()))?;
                        port = Some(tty);
                        todo.banner = false;
                        failed.clear();
                        continue;
                    }
                    Err(e) if e.to_string() != failed => {
                        failed = e.to_string();
                        screen.mark(format_args!("{}: {e}", path.display()))?;
                    }
                    Err(_) => {}
                }
            }
            thread::sleep(deadline.map_or(RETRY, |d| RETRY.min(d - now)));
            continue;
        };
        let read = todo.act(tty, &mut screen, &mut next_at).and_then(|()| {
            if todo.done() && steps.until.is_none() && steps.uboot {
                return Ok(None);
            }
            let wait = deadline.map_or(now + KEY_EVERY, |d| d.min(now + KEY_EVERY));
            tty.read(&mut buf, wait).map(Some)
        });
        match read {
            Ok(None) => return Ok(screen.end_line()?),
            Ok(Some(n)) => {
                let bytes = buf.get(..n).unwrap_or_default();
                log.write_all(bytes)?;
                let mut matched = false;
                screen.feed(bytes, |line| {
                    if todo.see(line, &banner) {
                        return true;
                    }
                    matched |= todo.done() && steps.until.as_ref().is_some_and(|re| re.is_match(line));
                    matched
                })?;
                if matched {
                    return Ok(screen.end_line()?);
                }
            }
            // Gone, or failing: the adapter was unplugged or the board cut its power.
            Err(e) => {
                screen.mark(format_args!("closed: {e}"))?;
                port = None;
                // Half of a SysRq key is none: it starts anew, but not once it may have worked.
                match todo.sysrq {
                    Some((_, left)) if key_went(left) => {
                        screen.mark(format_args!("the SysRq key was not sent in full, and may have worked"))?;
                        todo.sysrq = None;
                    }
                    Some((key, _)) => todo.sysrq = Some((key, SYSRQ)),
                    None => {}
                }
                thread::sleep(RETRY);
            }
        }
    }
}

/// A part of a SysRq key.
#[derive(Clone, Copy, PartialEq)]
enum Beat {
    Break,
    Key,
}

/// Whether the first BREAK and key went out, with `left` of [`SYSRQ`] to send.
fn key_went(left: &[Beat]) -> bool {
    left.len() + 2 <= SYSRQ.len()
}

/// The steps still to do.
struct Todo<'a> {
    uboot: bool,
    /// U-Boot's banner has shown since the last reconnect.
    banner: bool,
    /// The key, and what is left to send of it.
    sysrq: Option<(u8, &'static [Beat])>,
    ctrl_c: bool,
    send: Option<&'a str>,
}

impl Todo<'_> {
    fn done(&self) -> bool {
        !self.uboot && self.sysrq.is_none() && !self.ctrl_c && self.send.is_none()
    }

    /// Does what is due now; a step is done once its bytes are written.
    fn act(&mut self, tty: &mut Tty, screen: &mut Screen<impl Write>, next_at: &mut Instant) -> io::Result<()> {
        let soon = Instant::now() + Duration::from_secs(1);
        if self.uboot {
            if self.banner && Instant::now() >= *next_at {
                tty.write_all(b" ", soon)?;
                *next_at = Instant::now() + KEY_EVERY;
            }
            return Ok(());
        }
        if let Some((key, [beat, rest @ ..])) = self.sysrq {
            if Instant::now() < *next_at {
                return Ok(());
            }
            match beat {
                Beat::Break => {
                    tty.send_break()?;
                    screen.mark(format_args!("sent a BREAK"))?;
                }
                Beat::Key => {
                    tty.write_all(&[key], soon)?;
                    screen.mark(format_args!("sent {:?}", char::from(key)))?;
                }
            }
            *next_at = Instant::now() + SYSRQ_GAP;
            self.sysrq = (!rest.is_empty()).then_some((key, rest));
            if self.sysrq.is_some() {
                return Ok(());
            }
        }
        if self.ctrl_c {
            tty.write_all(b"\x03", soon)?;
            self.ctrl_c = false;
            screen.mark(format_args!("sent Ctrl-C"))?;
        }
        if let Some(text) = self.send {
            tty.write_all(format!("{text}\r").as_bytes(), soon)?;
            self.send = None;
            screen.mark(format_args!("sent {text:?}"))?;
        }
        Ok(())
    }

    /// Follows the output in `line`, so far: true once U-Boot reaches its prompt. The kernel's
    /// answer to a SysRq key that was sent ends that step.
    fn see(&mut self, line: &[u8], banner: &Regex) -> bool {
        if !self.uboot {
            let asked = self.sysrq.is_some_and(|(_, left)| key_went(left));
            if asked && line.windows(SYSRQ_ANSWER.len()).any(|part| part == SYSRQ_ANSWER) {
                self.sysrq = None;
            }
            return false;
        }
        self.banner |= banner.is_match(line);
        // The keys sent are echoed after the prompt.
        self.uboot = !(self.banner && line.trim_ascii_end().ends_with(b"=>"));
        !self.uboot
    }
}

/// The lines as they arrive, stamped with the seconds since the start.
struct Screen<'w, W> {
    start: Instant,
    out: &'w mut W,
    /// The line arriving, not yet printed.
    line: Vec<u8>,
    tail: VecDeque<String>,
}

impl<W: Write> Screen<'_, W> {
    /// Adds `bytes`, printing each line they end. `cut` sees each line, ended or still
    /// arriving, without its line ending, and ends it where it is by returning true,
    /// so that what follows starts a line of its own.
    fn feed(&mut self, bytes: &[u8], mut cut: impl FnMut(&[u8]) -> bool) -> io::Result<()> {
        for piece in bytes.split_inclusive(|&b| b == b'\n') {
            let ended = piece.ends_with(b"\n") || self.line.len() + piece.len() > LINE_MAX;
            self.line.extend_from_slice(piece.strip_suffix(b"\n").unwrap_or(piece));
            if cut(self.line.strip_suffix(b"\r").unwrap_or(&self.line)) || ended {
                self.put_line()?;
            }
        }
        Ok(())
    }

    /// Prints the line arriving, if any, as it is so far: before a step or a mark, so
    /// that the output that answers a step starts on a line of its own, and at the end.
    fn end_line(&mut self) -> io::Result<()> {
        if self.line.is_empty() { Ok(()) } else { self.put_line() }
    }

    fn put_line(&mut self) -> io::Result<()> {
        let line = std::mem::take(&mut self.line);
        let text = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line)).into_owned();
        self.print(text)
    }

    /// Prints a line of the tool's own.
    fn mark(&mut self, what: fmt::Arguments) -> io::Result<()> {
        self.end_line()?;
        self.print(format!("--- {what}"))
    }

    fn print(&mut self, text: String) -> io::Result<()> {
        writeln!(self.out, "{:8.3} {text}", self.start.elapsed().as_secs_f64())?;
        if self.tail.len() == TAIL {
            self.tail.pop_front();
        }
        self.tail.push_back(text);
        Ok(())
    }

    fn tail(&self) -> String {
        self.tail.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

/// A SysRq key: one ASCII character.
fn ascii_key(s: &str) -> Result<u8, String> {
    match s.as_bytes() {
        &[key] if key.is_ascii_graphic() => Ok(key),
        _ => Err(format!("{s:?}: not one ASCII character")),
    }
}

fn seconds(s: &str) -> Result<Duration, String> {
    s.parse()
        .ok()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .ok_or_else(|| format!("{s}: not a number of seconds"))
}

#[cfg(test)]
mod tests {
    use super::{Beat, SYSRQ};

    /// The two serial drivers: what they take a BREAK's mark on a key for.
    #[derive(Clone, Copy, Debug)]
    enum Driver {
        /// Mainline's `serial8250_read_char`: another BREAK.
        Mainline,
        /// The vendor's `sw_uart_handle_rx`: nothing.
        Vendor,
    }

    /// How often the key works on a port that gets all of [`SYSRQ`], and how often it arrives as text.
    fn received(driver: Driver, mark_stays: bool) -> (u32, u32) {
        let (mut waits, mut marked, mut worked, mut text) = (false, false, 0, 0);
        for beat in SYSRQ {
            let broke = *beat == Beat::Break;
            // A second BREAK ends the wait for a key; the character of one that starts it goes no further.
            if broke || marked && matches!(driver, Driver::Mainline) {
                waits = !waits;
                marked = broke && mark_stays;
                if broke || waits {
                    continue;
                }
            }
            marked = false;
            if waits { worked += 1 } else { text += 1 }
            waits = false;
        }
        (worked, text)
    }

    #[test]
    fn a_sysrq_key_works_once_on_every_port() {
        assert_eq!(received(Driver::Mainline, false), (1, 2));
        assert_eq!(received(Driver::Mainline, true), (1, 1));
        assert_eq!(received(Driver::Vendor, true), (1, 2));
    }
}
