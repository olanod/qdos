//! The glasses' USB device, given by the system (the `glasses` grant) as a usbfs
//! file that holds the interfaces of their motion sensor and of their controller.
//! Their reports come on each interface's interrupt IN endpoint, through transfers
//! kept queued: the model turns the sensor's into samples, fused into the head's
//! orientation, and the controller's into events, answering those it should.
//! Commands go to each interface's interrupt OUT endpoint.
//!
//! The device keeps the glasses' display in one picture: a mode they switch to
//! themselves, such as side by side, is set back, at most `SET_BACKS` times a run.

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    time::{Duration, Instant},
};

use glasses::{Event, Fusion, Mode, Model, Quat, usb::Endpoints};
use qdos::glasses::GlassesInfo;
use rusty_usb::{Queue, Reader};

use crate::{Result, failed, keys::Key};

/// The sensor's transfers kept queued: the reports of 64 ms at 1 kHz, more than a
/// frame's work keeps the loop away.
const SAMPLES: usize = 64;
/// The controller's: it sends a report a press.
const MESSAGES: usize = 8;
/// The longest the sensor's start may take to go.
const START: Duration = Duration::from_secs(1);
/// The longest a command to the controller may take to go, while frames wait: on
/// the board, one went and was answered within 3 ms.
const COMMAND: Duration = Duration::from_millis(20);
/// The most lines of the controller's messages logged in a second.
const NOTES: u32 = 4;
/// The most times a run sets the display back to one picture.
const SET_BACKS: u32 = 3;

pub struct Device {
    model: &'static Model,
    reader: Reader,
    imu: Endpoints,
    controller: Endpoints,
    fusion: Fusion,
    /// The display's mode, once the glasses said it.
    mode: Option<Mode>,
    /// The times it was set back to one picture.
    set_backs: u32,
    /// When the second in which lines were logged started, and how many were.
    noted: (Instant, u32),
}

/// What the glasses' reports read tell the shell.
#[derive(Default)]
pub struct Told {
    /// Whether the glasses' display came back to one picture.
    pub came_back: bool,
    /// The keys the wearer pressed, in order.
    pub keys: Vec<Key>,
}

/// What a mode the glasses said, after the one they said before, asks.
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    /// To set it back to one picture.
    SetBack,
    /// That their display be set up afresh: it came back to one picture.
    CameBack,
}

/// What the display's mode `said`, after `was`, asks: a mode not said before but
/// one picture is set back, once from each; a picture that comes back after
/// another mode, a fresh setup.
fn step(was: Option<Mode>, said: Mode) -> Step {
    match said {
        Mode::Stereo | Mode::Other(_) if was != Some(said) => Step::SetBack,
        Mode::Mono if was.is_some_and(|was| was != Mode::Mono) => Step::CameBack,
        _ => Step::Nothing,
    }
}

impl Device {
    /// Starts the motion sensor of the glasses `info`, of `model`, whose device's
    /// file is `file`, asks their display's mode, and says so.
    pub fn start(info: &GlassesInfo, model: &'static Model, file: OwnedFd) -> Result<Device> {
        let descriptors = rusty_usb::descriptors(&file).map_err(failed("reading the glasses' descriptors"))?;
        let endpoints = |interface, what| {
            glasses::usb::endpoints(&descriptors, interface)
                .ok_or_else(|| format!("the glasses' {what} lacks an interrupt IN or OUT endpoint"))
        };
        let (imu, controller) = (endpoints(model.imu, "motion sensor")?, endpoints(model.controller, "controller")?);
        // Queued first, for the first reports.
        let queues = [(imu.input, SAMPLES), (controller.input, MESSAGES)]
            .map(|(address, transfers)| Queue { address, transfers, length: model.report });
        let reader = Reader::new(file, &queues).map_err(failed("queuing the glasses' transfers"))?;
        let (fusion, noted) = (Fusion::default(), (Instant::now(), 0));
        let device = Device { model, reader, imu, controller, fusion, mode: None, set_backs: 0, noted };
        rusty_usb::write(&device.reader, device.imu.output, model.start, START)
            .map_err(failed("starting the motion sensor"))?;
        device.send(model.ask_mode);
        eprintln!("Glasses {}: {}, tracking the head", info.name, model.name);
        Ok(device)
    }

    /// Takes in the reports that came: the sensor's into the orientation, and the
    /// controller's as what they tell, answered as the model says, each answer once.
    /// Recenters as the wearer asks, sets the display back to one picture, and logs
    /// what it does, as the glasses `name`. Returns what they tell the shell. Fails
    /// once the device is gone, which `rusty_usb::gone` tells, or a transfer failed
    /// too often.
    pub fn read(&mut self, name: &str) -> io::Result<Told> {
        let (mut events, mut answers) = (Vec::new(), Vec::new());
        let Device { model, reader, imu, controller, fusion, .. } = self;
        reader.read(|endpoint, report| {
            if endpoint == imu.input {
                if let Some(sample) = (model.sample)(report) {
                    fusion.update(&sample);
                }
            } else if endpoint == controller.input {
                let (event, answer) = (model.event)(report);
                events.extend(event);
                answers.extend(answer);
            }
        })?;
        answers.sort();
        answers.dedup();
        for answer in answers {
            self.send(answer);
        }
        let mut told = Told::default();
        for event in events {
            match event {
                Event::Select => {
                    self.note(name, "a select");
                    told.keys.push(Key::Enter);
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
                    match step(was, said) {
                        Step::SetBack if self.set_backs < SET_BACKS => {
                            eprintln!("Glasses {name}: setting the display back to {}", Mode::Mono);
                            if self.send(self.model.set_mono) {
                                self.set_backs += 1;
                            } else {
                                // Set back again once said again.
                                self.mode = was;
                            }
                        }
                        Step::SetBack => self.note(name, &format!("not set back: set back {SET_BACKS} times")),
                        Step::CameBack => told.came_back = true,
                        Step::Nothing => {}
                    }
                }
                Event::Note(note) => self.note(name, &note),
            }
        }
        Ok(told)
    }

    /// The head's orientation, once the sensor gave it.
    pub fn orientation(&self) -> Option<Quat> {
        self.fusion.orientation()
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

    /// A mode but one picture is set back once from each; one picture after another
    /// mode is a fresh setup; nothing else asks anything.
    #[test]
    fn a_mode_said_steps_the_display() {
        let (mono, three, eight) = (Mode::Mono, Mode::Other(3), Mode::Other(8));
        assert_eq!(step(None, three), Step::SetBack);
        assert_eq!(step(Some(mono), three), Step::SetBack);
        assert_eq!(step(Some(eight), three), Step::SetBack);
        // Refused: said again.
        assert_eq!(step(Some(three), three), Step::Nothing);
        assert_eq!(step(Some(three), mono), Step::CameBack);
        assert_eq!(step(Some(mono), mono), Step::Nothing);
        assert_eq!(step(None, mono), Step::Nothing);
    }
}
