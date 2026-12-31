//! The glasses' USB device, given by the system (the `glasses` grant) as a usbfs
//! file that holds the interfaces of their motion sensor and of their controller.
//! Their reports come on each interface's interrupt IN endpoint, through transfers
//! kept queued: the model turns the sensor's into samples, fused into the head's
//! orientation, and the controller's into events, answering those it should.
//! Commands go to each interface's interrupt OUT endpoint.
//!
//! The device keeps the glasses' display in the model's stereo mode, side by side,
//! if it has one, or else in one picture: any other mode it is in, as at the start
//! or as they switch to it themselves, is set back, at most `SET_BACKS` times until
//! the shell sets the display up again.
//! They are switched to side by side whatever their link can show: over one that
//! cannot carry the stereo mode's size, as a stock DisplayPort driver capped at 154
//! MHz, the shell draws one picture, and the glasses show it side by side.

use std::{
    io, mem,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    thread,
    time::{Duration, Instant},
};

use glasses::{Event, Fusion, Mode, Model, Quat, Steady, usb::Endpoints};
use qdos::glasses::GlassesInfo;
use qdos_shell::clock;
use rusty_usb::{Queue, Reader};
use rustix::time::ClockId;

/// The sensor's transfers kept queued: the reports of 64 ms at 1 kHz, more than a
/// frame's work keeps the loop away.
const SAMPLES: usize = 64;
/// The controller's: it sends a report a press.
const MESSAGES: usize = 8;
/// The longest the sensor's start may take to go, how often it is tried, and how long after one that failed: just after
/// a reset the glasses may not take it yet.
const START: Duration = Duration::from_secs(1);
const STARTS: u32 = 3;
const START_AGAIN: Duration = Duration::from_millis(100);
/// The longest a command to the controller may take to go, while frames wait: on
/// the board, one went and was answered within 3 ms.
const COMMAND: Duration = Duration::from_millis(20);
/// How long after the glasses are given their display's mode is asked, and so set, if they don't say before that
/// their picture is on, and asked again until they answer.
const READY: Duration = Duration::from_secs(1);
/// How long after they are given it is asked at the soonest. On the board, a mode set 0.2 s after their USB device came
/// was mostly ignored or taken late, though they said it was set; from 0.3 s after, it was always taken. That their
/// picture is on they say after 0.6 s, if worn.
const SOONEST: Duration = Duration::from_millis(300);
/// How long after they said another mode than the one kept it is asked again, unless they say the one kept: they may
/// have ignored that it was set. By then a display that went away for its new mode is mostly back, and `shows`
/// asked sooner.
const TAKEN: Duration = Duration::from_secs(3);
/// How long glasses whose file failed count as they were, for the system to give them anew if the kernel reset them.
/// Given later, as after a deep sleep of longer, they start as new ones do: ahead is where the head faces.
pub const ANEW: Duration = Duration::from_secs(3);
/// The most lines of the controller's messages logged in a second.
const NOTES: u32 = 4;
/// The most times the display is set back to the mode kept until it is set up afresh.
const SET_BACKS: u32 = 3;

pub struct Device {
    model: &'static Model,
    reader: Reader,
    imu: Endpoints,
    controller: Endpoints,
    fusion: Fusion,
    steady: Steady,
    /// When it was read last, by the clock that goes on in a deep sleep.
    read_at: Duration,
    /// When to ask the display's mode.
    ask: Ask,
    /// The display's mode, once the glasses said it.
    mode: Option<Mode>,
    /// The times it was set back to the mode kept since the shell set it up.
    set_backs: u32,
    /// Whether the glasses said last that their picture is off. If they said nothing yet, it counts as on.
    off: bool,
    /// When the second in which lines were logged started, and how many were.
    noted: (Instant, u32),
}

/// When to ask the glasses their display's mode.
struct Ask {
    /// None once they said the one kept, or it was set back as often as it may be.
    at: Option<Instant>,
    /// When they were given, until they first said one.
    given: Option<Instant>,
    /// Whether it was asked and they didn't say it since.
    asked: bool,
}

impl Ask {
    /// Of glasses given `now`.
    fn new(now: Instant) -> Ask {
        Ask { at: Some(now + READY), given: Some(now), asked: false }
    }

    /// Whether to ask it `now`. If so, it is asked again `READY` after, unless they say it.
    fn take_due(&mut self, now: Instant) -> bool {
        let due = self.at.is_some_and(|at| now >= at);
        if due {
            self.later(now);
            self.asked = true;
        }
        due
    }

    /// It is asked `READY` after `now`.
    fn later(&mut self, now: Instant) {
        self.at = Some(now + READY);
    }

    /// The glasses, kept in the mode `kept`, tell `event` `now`: that their picture is on, with which their start ends
    /// and they take a mode, or their mode. Returns whether that is what they were asked.
    fn hears(&mut self, event: &Event, kept: Mode, now: Instant) -> bool {
        match (event, self.given) {
            (Event::Picture(true), Some(given)) => self.at = Some(now.max(given + SOONEST)),
            (Event::Mode(said), _) => {
                (self.at, self.given) = ((*said != kept).then(|| now + TAKEN), None);
                return mem::take(&mut self.asked);
            }
            _ => {}
        }
        false
    }
}

/// What the glasses' reports read tell the shell.
#[derive(Default)]
pub struct Told {
    /// Whether the glasses' display came back to the mode kept, after another.
    pub came_back: bool,
    /// How often the wearer selected.
    pub selects: usize,
}

/// What a mode the glasses said, after the one they said before, asks.
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    /// To set it back to the mode kept.
    SetBack,
    /// That their display be set up afresh: it came back to the mode kept.
    CameBack,
}

/// The mode the display of `model` is kept in, and the report that sets it: its
/// stereo mode, if it has one, or else one picture.
fn kept(model: &Model) -> (Mode, &'static [u8]) {
    model.stereo.as_ref().map_or((Mode::Mono, model.set_mono), |stereo| (Mode::Stereo, stereo.set))
}

/// What the display's mode `said`, after `was`, asks while it is kept in `kept`: a
/// mode but the one kept is set back, once from each, and again if they say it as `asked`;
/// the mode kept come back to after another, a fresh setup.
fn step(was: Option<Mode>, said: Mode, kept: Mode, asked: bool) -> Step {
    if said != kept {
        if was == Some(said) && !asked { Step::Nothing } else { Step::SetBack }
    } else if was.is_some_and(|was| was != kept) {
        Step::CameBack
    } else {
        Step::Nothing
    }
}

/// The fusion that goes on from `was`, of glasses read last at `read_at`, for a sensor that starts at `now`: with the
/// head where it was, if that is less than `ANEW` ago.
fn resumed(was: &Fusion, read_at: Duration, now: Duration) -> Fusion {
    if now.saturating_sub(read_at) < ANEW { was.restarted() } else { Fusion::default() }
}

/// Has `send` start the sensor, up to `STARTS` times. A device gone isn't tried again.
fn start_sensor(mut send: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for _ in 1..STARTS {
        match send() {
            Err(e) if !rusty_usb::gone(&e) => eprintln!("Glasses: their motion sensor doesn't start: {e}; tried again"),
            sent => return sent,
        }
        thread::sleep(START_AGAIN);
    }
    send()
}

impl Device {
    /// Starts the motion sensor of the glasses `info`, of `model`, whose device's
    /// file is `file`, and says so. Their display's mode is asked once they say that
    /// their picture is on, or `READY` after.
    /// If they `were` read within `ANEW`, the head is where it was then. Whether their picture was off isn't kept: they
    /// may have been put on since, and say it only as it changes.
    /// Fails as [`read`](Device::read) does once the device is gone.
    pub fn start(
        info: &GlassesInfo,
        model: &'static Model,
        file: OwnedFd,
        were: Option<&Device>,
    ) -> io::Result<Device> {
        let descriptors = rusty_usb::descriptors(&file)?;
        let endpoints = |interface, what| {
            glasses::usb::endpoints(&descriptors, interface)
                .ok_or_else(|| io::Error::other(format!("their {what} lacks an interrupt IN or OUT endpoint")))
        };
        let (imu, controller) = (endpoints(model.imu, "motion sensor")?, endpoints(model.controller, "controller")?);
        // Queued first, for the first reports.
        let queues = [(imu.input, SAMPLES), (controller.input, MESSAGES)]
            .map(|(address, transfers)| Queue { address, transfers, length: model.report });
        let reader = Reader::new(file, &queues)?;
        let read_at = clock(ClockId::Boottime);
        let fusion = were.map(|were| resumed(&were.fusion, were.read_at, read_at)).unwrap_or_default();
        let (steady, now) = (Steady::default(), Instant::now());
        let (ask, noted) = (Ask::new(now), (now, 0));
        let (mode, set_backs, off) = (None, 0, false);
        let device =
            Device { model, reader, imu, controller, fusion, steady, read_at, ask, mode, set_backs, off, noted };
        start_sensor(|| rusty_usb::write(&device.reader, device.imu.output, model.start, START))?;
        eprintln!("Glasses {}: {}, tracking the head", info.name, model.name);
        Ok(device)
    }

    /// Asks the display's mode once due; the sensor's reports, which come all the time,
    /// have this called often enough.
    /// Takes in the reports that came: the sensor's into the orientation, and the
    /// controller's as what they tell, answered as the model says, each answer once.
    /// Recenters as the wearer asks, sets the display back to the mode kept, and
    /// logs what it does, as the glasses `name`. Returns what they tell the shell.
    /// Fails once the device is gone, which `rusty_usb::gone` tells, or a transfer
    /// failed too often.
    pub fn read(&mut self, name: &str) -> io::Result<Told> {
        if self.ask.take_due(Instant::now()) {
            self.send(self.model.ask_mode);
        }
        let (mut events, mut answers) = (Vec::new(), Vec::new());
        let Device { model, reader, imu, controller, fusion, steady, .. } = self;
        reader.read(|endpoint, report| {
            if endpoint == imu.input {
                if let Some(sample) = (model.sample)(report) {
                    fusion.update(&sample);
                    if let Some(head) = fusion.orientation() {
                        steady.follow(head, Duration::from_nanos(sample.time));
                    }
                }
            } else if endpoint == controller.input {
                let (event, answer) = (model.event)(report);
                events.extend(event);
                answers.extend(answer);
            }
        })?;
        self.read_at = clock(ClockId::Boottime);
        answers.sort();
        answers.dedup();
        for answer in answers {
            self.send(answer);
        }
        let (mut told, (kept, set)) = (Told::default(), kept(self.model));
        for event in events {
            let asked = self.ask.hears(&event, kept, Instant::now());
            match event {
                Event::Select => {
                    self.note(name, "a select");
                    told.selects += 1;
                }
                Event::Recenter => match self.fusion.recenter() {
                    Some(yaw) => {
                        let (yaw, ahead) = (yaw.to_degrees(), "ahead is where the head faces");
                        eprintln!("Glasses {name}: {ahead}; it faced {yaw:+.1}° from it (left +)");
                    }
                    None => eprintln!("Glasses {name}: not recentred: the head faces straight up or down"),
                },
                Event::Mode(said) => {
                    self.note(name, &format!("the display is in {said}"));
                    let was = self.mode.replace(said);
                    match step(was, said, kept, asked) {
                        Step::SetBack if self.set_backs < SET_BACKS => {
                            eprintln!("Glasses {name}: setting the display to {kept}");
                            // If it didn't go, it is set back as they are asked again.
                            self.set_backs += u32::from(self.send(set));
                        }
                        Step::SetBack => {
                            self.note(name, &format!("not set back: set back {SET_BACKS} times"));
                            self.ask.at = None;
                        }
                        Step::CameBack => told.came_back = true,
                        Step::Nothing => {}
                    }
                }
                Event::Picture(on) => {
                    self.note(name, if on { "the picture is on" } else { "the picture is off" });
                    self.off = !on;
                }
                Event::Note(note) => self.note(name, &note),
            }
        }
        Ok(told)
    }

    /// Told that their display is set up, afresh or for the first time: ahead is where the head faces then, and it may
    /// be set back to the mode kept as often again. Its mode, if known, is asked again `READY` after, as they may have
    /// come back in another without saying so.
    pub fn shows(&mut self) {
        self.fusion.recenter();
        self.set_backs = 0;
        if self.mode.take().is_some() {
            self.ask.later(Instant::now());
        }
    }

    /// Whether the glasses' picture is off, as when nobody wears them.
    pub fn is_off(&self) -> bool {
        self.off
    }

    /// The head's orientation, once the sensor gave it.
    pub fn orientation(&self) -> Option<Quat> {
        self.fusion.orientation()
    }

    /// The same without the head's tremble.
    pub fn steady(&self) -> Option<Quat> {
        self.steady.orientation()
    }

    /// Logs `line` of the glasses `name`, but past `NOTES` lines in a second.
    fn note(&mut self, name: &str, line: &str) {
        let now = Instant::now();
        if now.duration_since(self.noted.0) >= Duration::from_secs(1) {
            self.noted = (now, 0);
        }
        if self.noted.1 < NOTES {
            self.noted.1 += 1;
            eprintln!("Glasses {name}: {line}");
        }
    }

    /// Sends `command` to the controller. Whether it went; one that did not is said.
    fn send(&self, command: &[u8]) -> bool {
        let sent = rusty_usb::write(&self.reader, self.controller.output, command, COMMAND);
        sent.inspect_err(|e| eprintln!("Glasses: a command to the controller failed: {e}")).is_ok()
    }
}

impl AsFd for Device {
    /// Writable, for `poll`, once reports came.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.reader.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glasses::Sample;
    use rustix::io::Errno;

    /// Within 3 s the head is where it was; later, as after a night asleep, it starts anew.
    #[test]
    fn the_heading_stays_for_a_while_only() {
        let mut was = Fusion::default();
        was.update(&Sample { time: 1, gyro: [0.0; 3], accel: [0.0, 9.8, 0.0] });
        assert!(was.orientation().is_some());
        let read_at = Duration::from_secs(60);
        for (after, stays) in [(0, true), (2_999, true), (3_000, false), (28_800_000, false)] {
            let fusion = resumed(&was, read_at, read_at + Duration::from_millis(after));
            assert_eq!(fusion.orientation(), was.orientation().filter(|_| stays), "after {after} ms");
        }
    }

    /// A start that failed is tried again, but not without end, nor on a device gone.
    #[test]
    fn a_start_that_failed_is_tried_again() {
        let tries = |errors: &[Errno]| {
            let mut tries = 0;
            let started = start_sensor(|| {
                tries += 1;
                errors.get(tries - 1).map_or(Ok(()), |&e| Err(e.into()))
            });
            (tries, started.is_ok())
        };
        assert_eq!(tries(&[]), (1, true));
        assert_eq!(tries(&[Errno::TIMEDOUT, Errno::PROTO]), (3, true));
        assert_eq!(tries(&[Errno::PIPE; 9]), (3, false));
        assert_eq!(tries(&[Errno::PROTO, Errno::BUSY]), (2, false));
    }

    /// The mode is asked once the picture is on, but not within 0.3 s; after 1 s if the glasses don't say so, and each
    /// second until they say their mode. A picture that goes off, or on once the mode is known, asks nothing.
    #[test]
    fn the_mode_is_asked_as_the_picture_goes_on() {
        let given = Instant::now();
        let after = |ms| given + Duration::from_millis(ms);
        // The milliseconds at which it is asked, with what the glasses tell when.
        let asked = |told: &[(u64, Event)]| {
            let mut ask = Ask::new(given);
            let due = |ms: &u64| {
                for (_, event) in told.iter().filter(|(at, _)| at == ms) {
                    ask.hears(event, Mode::Stereo, after(*ms));
                }
                ask.take_due(after(*ms))
            };
            (0..2_500).filter(due).collect::<Vec<_>>()
        };
        let (on, off, stereo) = (Event::Picture(true), Event::Picture(false), Event::Mode(Mode::Stereo));
        assert_eq!(asked(&[]), [1_000, 2_000]);
        assert_eq!(asked(&[(0, off)]), [1_000, 2_000]);
        assert_eq!(asked(&[(600, on.clone())]), [600, 1_600]);
        assert_eq!(asked(&[(10, on.clone())]), [300, 1_300, 2_300]);
        assert_eq!(asked(&[(1_200, on.clone())]), [1_000, 1_200, 2_200]);
        assert_eq!(asked(&[(600, on.clone()), (610, stereo), (700, on)]), [600]);
    }

    /// Glasses that ignore that their mode is set are asked again after 3 s, and it is set again; not as they say it
    /// unasked, which may be from before they took it.
    #[test]
    fn a_mode_ignored_is_set_again() {
        let given = Instant::now();
        let after = |ms| given + Duration::from_millis(ms);
        let (mono, stereo) = (Mode::Mono, Mode::Stereo);
        let mut ask = Ask::new(given);
        let says = |ask: &mut Ask, was, said, ms| {
            let asked = ask.hears(&Event::Mode(said), stereo, after(ms));
            step(was, said, stereo, asked)
        };
        assert!(ask.take_due(after(1_000)));
        assert_eq!(says(&mut ask, None, mono, 1_010), Step::SetBack);
        assert_eq!(says(&mut ask, Some(mono), mono, 1_050), Step::Nothing);
        assert!(!ask.take_due(after(4_049)));
        assert!(ask.take_due(after(4_050)));
        assert_eq!(says(&mut ask, Some(mono), mono, 4_060), Step::SetBack);
        assert_eq!(says(&mut ask, Some(mono), stereo, 4_100), Step::CameBack);
        assert!(!ask.take_due(after(60_000)));
    }

    /// A mode but the one kept is set back once from each; the one kept after
    /// another mode is a fresh setup; nothing else asks anything. Kept in one
    /// picture, as for a model with no stereo mode, side by side is set back too.
    #[test]
    fn a_mode_said_steps_the_display() {
        let (mono, stereo, eight) = (Mode::Mono, Mode::Stereo, Mode::Other(8));
        for (kept, other) in [(mono, stereo), (stereo, mono)] {
            assert_eq!(step(None, other, kept, false), Step::SetBack);
            assert_eq!(step(Some(kept), other, kept, false), Step::SetBack);
            assert_eq!(step(Some(eight), other, kept, false), Step::SetBack);
            assert_eq!(step(Some(kept), eight, kept, false), Step::SetBack);
            // Refused: said again, and once asked.
            assert_eq!(step(Some(other), other, kept, false), Step::Nothing);
            assert_eq!(step(Some(other), other, kept, true), Step::SetBack);
            assert_eq!(step(Some(other), kept, kept, false), Step::CameBack);
            assert_eq!(step(Some(eight), kept, kept, false), Step::CameBack);
            assert_eq!(step(Some(kept), kept, kept, false), Step::Nothing);
            assert_eq!(step(None, kept, kept, false), Step::Nothing);
        }
    }

    /// The Air 2 Pro is kept side by side, set by its own report; a model with no
    /// stereo mode, in one picture.
    #[test]
    fn a_model_is_kept_in_its_stereo_mode_if_it_has_one() {
        let model = &glasses::MODELS[0];
        let stereo = model.stereo.as_ref().unwrap();
        assert_eq!(kept(model), (Mode::Stereo, stereo.set));
        let mono = Model { stereo: None, ..glasses::MODELS[0] };
        assert_eq!(kept(&mono), (Mode::Mono, model.set_mono));
    }
}
