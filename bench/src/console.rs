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
/// Between a BREAK and the SysRq key, as measured to work on the board.
const SYSRQ_GAP: Duration = Duration::from_millis(300);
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
    /// A magic SysRq key: a BREAK, then the key.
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
        sysrq: steps.sysrq,
        ctrl_c: steps.ctrl_c,
        send: steps.send.as_deref(),
    };
    let (mut port, mut failed, mut key_at, mut buf) = (None::<Tty>, String::new(), screen.start, [0; 4096]);
    loop {
        let now = Instant::now();
        if deadline.is_some_and(|d| now >= d) {
            screen.end_line()?;
            let waited = match (&todo, &steps.until) {
                (Todo { uboot: true, .. }, _) => "U-Boot's prompt".to_string(),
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
        let read = todo.act(tty, &mut screen, &mut key_at).and_then(|()| {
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
                thread::sleep(RETRY);
            }
        }
    }
}

/// The steps still to do.
struct Todo<'a> {
    uboot: bool,
    /// U-Boot's banner has shown since the last reconnect.
    banner: bool,
    sysrq: Option<u8>,
    ctrl_c: bool,
    send: Option<&'a str>,
}

impl Todo<'_> {
    fn done(&self) -> bool {
        !self.uboot && self.sysrq.is_none() && !self.ctrl_c && self.send.is_none()
    }

    /// Does what is due now; a step is done once its bytes are written.
    fn act(&mut self, tty: &mut Tty, screen: &mut Screen<impl Write>, key_at: &mut Instant) -> io::Result<()> {
        let soon = Instant::now() + Duration::from_secs(1);
        if self.uboot {
            if self.banner && Instant::now() >= *key_at {
                tty.write_all(b" ", soon)?;
                *key_at = Instant::now() + KEY_EVERY;
            }
            return Ok(());
        }
        if let Some(key) = self.sysrq {
            tty.send_break()?;
            thread::sleep(SYSRQ_GAP);
            tty.write_all(&[key], soon)?;
            self.sysrq = None;
            screen.mark(format_args!("BREAK and {:?}", char::from(key)))?;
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

    /// Follows U-Boot's output in `line`, so far; true once it reaches the prompt.
    fn see(&mut self, line: &[u8], banner: &Regex) -> bool {
        if !self.uboot {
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
