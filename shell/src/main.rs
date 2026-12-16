//! The shell, the system's UI (#41): for now one shape, turning, on the display the
//! system leases it. An app granted `display` and `gpu` (docs/how-it-works.md,
//! "Apps", "The shell"). A GPU or display that hangs, fails or is lost ends it, and
//! the system starts it afresh; so does a GPU that is not there, after it says so.

mod display;
mod gpu;

use std::{
    env,
    error::Error,
    f64::consts::TAU,
    fmt,
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use qdos::{CONNECTION_FD, Event, System, Update, display::Event as DisplayEvent, system::Event as SystemEvent};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use display::Display;
use gpu::{Gpu, Scene};

/// Mesa's Vulkan driver for the A733's GPU, from the board's Alpine libraries.
const DRIVER: &str = "/usr/lib/libvulkan_powervr_mesa.so";
/// The longest a frame may take to be shown once committed: the GPU's work, then a
/// vblank; for the first, the mode set, which trains a DisplayPort link.
const SHOWN: Duration = Duration::from_secs(5);
/// How often a lease with no connector connected is looked at again.
const AGAIN: Duration = Duration::from_secs(1);
/// How long the shape takes to turn once.
const TURN: Duration = Duration::from_secs(8);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The error of a call that `what`, failed with `e`.
fn failed<E: fmt::Display>(what: &'static str) -> impl FnOnce(E) -> Box<dyn Error> {
    move |e| format!("{what}: {e}").into()
}

fn main() -> ExitCode {
    // Mesa runs the A733's GPU (BXM-4-64, BVNC 36.56.104.183) only as a driver that
    // is not conformant yet, if told so; the system starts the shell with no
    // environment.
    // SAFETY: the process runs one thread yet: nothing reads the environment meanwhile.
    unsafe { env::set_var("PVR_I_WANT_A_BROKEN_VULKAN_DRIVER", "1") };
    // Taken before anything loads the driver, which could otherwise take it for its own.
    // SAFETY: the system starts each app with its connection at CONNECTION_FD, and
    // nothing else takes it.
    let connection = unsafe { OwnedFd::from_raw_fd(CONNECTION_FD) };
    match run(connection) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Opens the GPU, then shows a frame at each vblank on the first display it is given
/// that has a connector connected, until the system stops.
fn run(connection: OwnedFd) -> Result<()> {
    let gpu = Gpu::open(Path::new(DRIVER))?;
    eprintln!("GPU: {}", gpu.name);
    let system = System::connect(connection)?;
    system.ready()?;
    let started = Instant::now();
    // While none is shown, the card waited for and its lease; the display shown, and
    // when the frame committed last must be shown by; or, while the lease has no
    // connector connected, when to look at it again.
    let (mut lease, mut shown, mut due, mut again) = (None::<(String, OwnedFd)>, None::<Display>, None, None);
    let show = |display: &mut Display| -> Result<Instant> {
        display.show(&gpu, &scene(started.elapsed()))?;
        Ok(Instant::now() + SHOWN)
    };
    loop {
        // While a frame is shown, the lease says when.
        let mut fds = vec![PollFd::new(&system, PollFlags::IN)];
        fds.extend(shown.as_ref().map(|display| PollFd::new(display, PollFlags::IN)));
        let timeout = due.or(again).map(|at: Instant| Timespec::try_from(at.saturating_duration_since(Instant::now())));
        poll(&mut fds, timeout.transpose()?.as_ref())?;
        for (fd, what) in fds.iter().zip(["the connection", "the lease"]) {
            if !fd.revents().difference(PollFlags::IN).is_empty() {
                return Err(format!("{what} failed: {:?}", fd.revents()).into());
            }
        }
        let flipped = fds.get(1).is_some_and(|fd| fd.revents().contains(PollFlags::IN));
        if let Some(display) = shown.as_mut().filter(|_| flipped) {
            let mut events = [0; 256];
            let read = rustix::io::read(&*display, &mut events)?;
            if rusty_drm::flips(events.get(..read).unwrap_or_default()) > 0 {
                due = Some(show(display)?);
            }
        }
        if due.is_some_and(|due| Instant::now() >= due) {
            return Err(format!("no frame was shown within {} s", SHOWN.as_secs()).into());
        }
        let mut look = again.is_some_and(|again| Instant::now() >= again);
        while let Some(update) = system.try_next()? {
            match update {
                // After a `Lagged` the system takes back the lease shown, and gives
                // another.
                Update::Display { info, .. } if shown.as_ref().is_some_and(|display| display.card == info.card) => {
                    return Err(format!("display {} was given again: the lease shown was taken back", info.card).into());
                }
                Update::Display { info, lease: given } if shown.is_none() => {
                    eprintln!("Display {} given", info.card);
                    (lease, look) = (Some((info.card, given)), true);
                }
                Update::Event(Event::Display(DisplayEvent::ConnectorChanged(_))) => match &shown {
                    Some(display) if !display.connected()? => {
                        return Err(format!("display {} disconnected", display.card).into());
                    }
                    Some(_) => {}
                    None => look = true,
                },
                Update::Event(Event::Display(DisplayEvent::Lost { card })) => {
                    if shown.as_ref().is_some_and(|display| display.card == card) {
                        return Err(format!("display {card} was lost").into());
                    }
                    if lease.as_ref().is_some_and(|(given, _)| *given == card) {
                        (lease, again) = (None, None);
                    }
                }
                Update::Event(Event::System(SystemEvent::Stopping)) => return Ok(()),
                _ => {}
            }
        }
        // A connector may come up later, unannounced: a DisplayPort sink once its
        // USB-C port has entered DisplayPort mode.
        if let (true, None, Some((card, given))) = (look, &shown, &lease) {
            match Display::new(card, given, &gpu)? {
                Some(mut display) => {
                    let mode = display.mode;
                    eprintln!("Showing {}x{} at {} Hz", mode.hdisplay, mode.vdisplay, mode.vrefresh);
                    (due, again) = (Some(show(&mut display)?), None);
                    (shown, lease) = (Some(display), None);
                }
                None => {
                    if again.is_none() {
                        eprintln!("No connector connected: looking again every {} s", AGAIN.as_secs());
                    }
                    again = Some(Instant::now() + AGAIN);
                }
            }
        }
    }
}

/// The frame `elapsed` into the run: the shape turns once every `TURN`.
fn scene(elapsed: Duration) -> Scene {
    let turns = elapsed.as_secs_f64() / TURN.as_secs_f64();
    Scene { angle: (turns.fract() * TAU) as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape turns once every `TURN`, steadily however long the shell runs.
    #[test]
    fn the_shape_turns_once_every_turn() {
        let angle = |elapsed| scene(elapsed).angle;
        assert_eq!(angle(Duration::ZERO), 0.0);
        assert!((angle(TURN / 4) - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        let year = Duration::from_secs(365 * 24 * 3600);
        let after_a_year = angle(year + TURN / 2) - angle(year);
        assert!((after_a_year - std::f32::consts::PI).abs() < 1e-3, "{after_a_year}");
    }
}
