//! The shell, the system's UI (#41): for now a ring of panels around the viewer and
//! a marker ahead of the eyes, on the display the system leases it, seen as the head
//! turns, tracked by the glasses it is given, if any. An app granted `display`,
//! `gpu` and `glasses` (docs/how-it-works.md, "Apps", "The shell"). A GPU, display
//! or motion sensor that hangs, fails or is lost ends it, and the system starts it
//! afresh; so does a GPU that is not there, after it says so. Glasses unplugged
//! leave the view ahead.

mod display;
mod gpu;
mod scene;
mod tracker;

use std::{
    env,
    error::Error,
    fmt,
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use glasses::{Model, Quat};
use qdos::{
    CONNECTION_FD, Event, System, Update, display::Event as DisplayEvent, glasses::Event as GlassesEvent,
    system::Event as SystemEvent,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use display::Display;
use gpu::Gpu;
use scene::Scene;
use tracker::Tracker;

/// Mesa's Vulkan driver for the A733's GPU, from the board's Alpine libraries.
const DRIVER: &str = "/usr/lib/libvulkan_powervr_mesa.so";
/// The longest a frame may take to be shown once committed: the GPU's work, then a
/// vblank; for the first, the mode set, which trains a DisplayPort link.
const SHOWN: Duration = Duration::from_secs(5);
/// How often a lease with no connector connected is looked at again.
const AGAIN: Duration = Duration::from_secs(1);
/// The diagonal field of view of a display not known as glasses: a guess.
const UNKNOWN_FOV: f32 = 60f32.to_radians();

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The error of a call that `what`, failed with `e`.
fn failed<E: fmt::Display>(what: &'static str) -> impl FnOnce(E) -> Box<dyn Error> {
    move |e| format!("{what}: {e}").into()
}

/// The display the shell shows on.
enum Screen {
    /// None given yet, or the one given was lost.
    None,
    /// One given, with the card's name and its lease, while no connector of it is
    /// connected: when it is looked at again, none before it was looked at once.
    Waiting { card: String, lease: OwnedFd, again: Option<Instant> },
    /// One shown, and when the frame committed last must be shown by.
    Shown { display: Box<Display>, due: Instant },
}

impl Screen {
    /// The display shown, if any.
    fn display(&self) -> Option<&Display> {
        match self {
            Screen::Shown { display, .. } => Some(display),
            _ => None,
        }
    }

    /// When the loop must look again without an event: when the frame committed
    /// last must be shown by, or when to look at the lease again.
    fn deadline(&self) -> Option<Instant> {
        match self {
            Screen::None => None,
            Screen::Waiting { again, .. } => *again,
            Screen::Shown { due, .. } => Some(*due),
        }
    }
}

/// The glasses given: their device's name, their model, and the tracker of their
/// motion sensor while it reads.
struct Glasses {
    name: String,
    model: &'static Model,
    tracker: Option<Tracker>,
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
/// that has a connector connected, until the system stops. Each frame is seen from
/// the orientation the motion sensor's reports read before it gave.
fn run(connection: OwnedFd) -> Result<()> {
    let gpu = Gpu::open(Path::new(DRIVER))?;
    eprintln!("GPU: {}", gpu.name);
    let system = System::connect(connection)?;
    system.ready()?;
    let (mut screen, mut glasses) = (Screen::None, None::<Glasses>);
    let show = |display: &mut Display, glasses: Option<&Glasses>| -> Result<Instant> {
        display.show(&gpu, &scene(glasses))?;
        Ok(Instant::now() + SHOWN)
    };
    loop {
        // While a frame is shown, the lease says when; once reports came, the tracker.
        let tracker = glasses.as_ref().and_then(|glasses| glasses.tracker.as_ref());
        let mut fds = vec![PollFd::new(&system, PollFlags::IN)];
        fds.extend(screen.display().map(|display| PollFd::new(display, PollFlags::IN)));
        fds.extend(tracker.map(|tracker| PollFd::new(tracker, PollFlags::OUT)));
        let timeout = screen.deadline().map(|at| Timespec::try_from(at.saturating_duration_since(Instant::now())));
        poll(&mut fds, timeout.transpose()?.as_ref())?;
        // Each polled's, in order; none for one not polled.
        let mut revents = fds.iter().map(PollFd::revents);
        let mut next = |polled: bool| polled.then(|| revents.next()).flatten().unwrap_or(PollFlags::empty());
        let (connection, flipped) = (next(true), next(screen.display().is_some()));
        let reported = next(tracker.is_some());
        drop(fds);
        for (revents, what) in [(connection, "the connection"), (flipped, "the lease")] {
            if !revents.difference(PollFlags::IN).is_empty() {
                return Err(format!("{what} failed: {revents:?}").into());
            }
        }
        // Read before any frame is drawn.
        if let Some(Glasses { name, tracker: tracking @ Some(_), .. }) = &mut glasses
            && !reported.is_empty()
            && let Some(Err(e)) = tracking.as_mut().map(Tracker::read)
        {
            if !rusty_usb::gone(&e) {
                return Err(format!("the motion sensor of glasses {name} failed: {e}").into());
            }
            eprintln!("Glasses {name}: the motion sensor is gone, the view faces ahead");
            *tracking = None;
        }
        if let Screen::Shown { display, due } = &mut screen {
            if flipped.contains(PollFlags::IN) {
                let mut events = [0; 256];
                let read = rustix::io::read(&**display, &mut events)?;
                if rusty_drm::flips(events.get(..read).unwrap_or_default()) > 0 {
                    *due = show(display, glasses.as_ref())?;
                }
            }
            if Instant::now() >= *due {
                return Err(format!("no frame was shown within {} s", SHOWN.as_secs()).into());
            }
        }
        let mut look = false;
        while let Some(update) = system.try_next()? {
            match update {
                // After a `Lagged` the system takes back the lease shown, and gives
                // another.
                Update::Display { info, .. } if screen.display().is_some_and(|display| display.card == info.card) => {
                    return Err(format!("display {} was given again: the lease shown was taken back", info.card).into());
                }
                Update::Display { info, lease } if screen.display().is_none() => {
                    eprintln!("Display {} given", info.card);
                    screen = Screen::Waiting { card: info.card, lease, again: None };
                }
                // New glasses replace those held, which after a `Lagged` were taken back.
                Update::Glasses { info, fd } => {
                    let model = glasses::model(info.vendor, info.product)
                        .ok_or_else(|| format!("glasses {} of no model known", info.name))?;
                    let tracker = Tracker::start(&info, model, fd)?;
                    glasses = Some(Glasses { name: info.name, model, tracker: Some(tracker) });
                }
                Update::Event(Event::Glasses(GlassesEvent::Removed { name }))
                    if glasses.as_ref().is_some_and(|glasses| glasses.name == name) =>
                {
                    eprintln!("Glasses {name} removed: the view faces ahead");
                    glasses = None;
                }
                Update::Event(Event::Display(DisplayEvent::ConnectorChanged(_))) => match &screen {
                    Screen::Shown { display, .. } if !display.connected()? => {
                        return Err(format!("display {} disconnected", display.card).into());
                    }
                    Screen::Waiting { .. } => look = true,
                    _ => {}
                },
                Update::Event(Event::Display(DisplayEvent::Lost { card })) => match &screen {
                    Screen::Shown { display, .. } if display.card == card => {
                        return Err(format!("display {card} was lost").into());
                    }
                    Screen::Waiting { card: given, .. } if *given == card => screen = Screen::None,
                    _ => {}
                },
                Update::Event(Event::System(SystemEvent::Stopping)) => return Ok(()),
                _ => {}
            }
        }
        // A connector may come up later, unannounced: a DisplayPort sink once its
        // USB-C port has entered DisplayPort mode.
        if let Screen::Waiting { card, lease, again } = &mut screen
            && (look || again.is_none_or(|again| Instant::now() >= again))
        {
            match Display::new(card, lease, &gpu)? {
                Some(mut display) => {
                    let mode = display.mode;
                    eprintln!("Showing {}x{} at {} Hz", mode.hdisplay, mode.vdisplay, mode.vrefresh);
                    if glasses.is_none() {
                        eprintln!("No glasses: the view faces ahead");
                    }
                    let due = show(&mut display, glasses.as_ref())?;
                    screen = Screen::Shown { display: Box::new(display), due };
                }
                None => {
                    if again.is_none() {
                        eprintln!("No connector connected: looking again every {} s", AGAIN.as_secs());
                    }
                    *again = Some(Instant::now() + AGAIN);
                }
            }
        }
    }
}

/// The scene as `glasses` see it: through their optics, and as their motion sensor
/// turns, if it reads; or ahead.
fn scene(glasses: Option<&Glasses>) -> Scene {
    let tracker = glasses.and_then(|glasses| glasses.tracker.as_ref());
    Scene {
        orientation: tracker.map_or(Quat::IDENTITY, Tracker::orientation),
        fov: glasses.map_or(UNKNOWN_FOV, |glasses| glasses.model.fov),
    }
}
