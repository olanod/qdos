//! The shell, the system's UI: a ring of panels around the viewer, each showing the view of an app
//! that has a conduit to it (`views`) and the lit boxes of its volumes, with nothing where there is
//! no view; and a reticle ahead of the eyes. It is an app granted `display`, `gpu`, `glasses`,
//! `input`, `power`, `wifi` and `loudness` (docs/how-it-works.md, "Apps", "The shell").
//!
//! It shows on the display the system leases it, seen as the head turns, tracked by the glasses it is
//! given, if any; glasses unplugged or taken back leave the view ahead. The keys of the keyboards it is given
//! (`keys`), the glasses' select and the gaze, where the head looks at each frame, go to the view on
//! the panel the head faces, but for the keys while the user types in another (`views`).
//!
//! A GPU, display or motion sensor that hangs, fails or is lost ends it, and the system starts it
//! afresh; so does a GPU that is not there, after it says so.
//!
//! # The glasses' display
//!
//! `device` keeps it in their model's stereo mode, side by side, if it has one, or else in one picture
//! to both eyes. The display is shown in a mode of the stereo mode's size, if it offers one, over the
//! one it prefers, and set up afresh for it if the glasses come after it was found. A frame is drawn for
//! each eye, each on its half, while the display shown is of that size; else once, for the head's eye.
//!
//! A display found in one picture shows the image's logo first, if it has one (`logo`), or the dark: with glasses,
//! until theirs goes for the stereo mode, which begins in the dark and then shows all; with none known, for `LOGO`.
//!
//! Their DisplayPort sink shows a picture again only once its display was turned off and its mode set again. So the
//! shell closes the display and looks for one on the same lease afresh, while all else goes on:
//!
//! - as the connector shown changes, unless only to prefer a mode of the size shown;
//! - `SETTLE` after their display came back to the mode kept, if the connector did not change before;
//! - once a connector is connected, or `AWAY` after, if the one shown was disconnected, as it is while
//!   their mode changes. The display is kept until then;
//! - at once as the device goes to sleep, but it looks for one only `SLEEPS` after, or once a connector was
//!   disconnected and one is connected.
//!
//! While the glasses say that their picture is off, as when nobody wears them, the shell rests: it draws one last
//! frame, of the background alone, as that is what they show first when they are put on, and no field listens. It
//! goes on where it was, with ahead where that was, as their motion sensor is read meanwhile. In doubt it draws and
//! listens: until the glasses say something of their picture, and on a display that isn't theirs by its EDID.

mod device;
mod display;
mod keys;

use std::{
    env, io, mem,
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use cores::Work;
use glasses::{Model, Quat};
use qdos::{
    CONNECTION_FD, Event, System, Update, apps::Event as AppsEvent, display::Event as DisplayEvent,
    glasses::Event as GlassesEvent, input::Event as InputEvent, system::Event as SystemEvent,
};
use qdos_shell::{
    Result, clock, failed,
    gpu::{self, Backdrop, Gpu},
    logo::Logo,
    scene::{self, Aim, Marks, Nearer, PANELS, Reticle, Scene, Shown},
    views::{May, Views},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    time::ClockId,
};
use speech::speaker::Sign;

use device::{ANEW, Device, Told};
use display::{Display, Found};
use keys::Keyboards;

/// Mesa's Vulkan driver for the A733's GPU, from the board's Alpine libraries.
const DRIVER: &str = "/usr/lib/libvulkan_powervr_mesa.so";
/// The longest a frame may take to be shown once committed: the GPU's work, then a
/// vblank; for the first, the mode set, which trains a DisplayPort link.
const SHOWN: Duration = Duration::from_secs(5);
/// How often a lease with no connector connected is looked at again.
const AGAIN: Duration = Duration::from_secs(1);
/// How long the glasses' link may take to settle once their display came back to
/// the mode kept, when its connector does not say: on the board, a set up afresh
/// 30 ms after showed nothing.
const SETTLE: Duration = Duration::from_secs(3);
/// How long a display whose connector is disconnected is kept: the glasses change
/// their mode within 11 s on the board, mostly 1.4 s. Then it is set up afresh, as
/// another connector may be connected, or this one unannounced. After as long with no picture what the user was in the
/// midst of is forgotten.
const AWAY: Duration = Duration::from_secs(15);
/// How long after word of a sleep the shell looks for a display again by itself: the glasses keep their power for
/// 1.5 s, and their port may take 3 s more, before every app stands still. One that it finds earlier, as its connector
/// is still connected, keeps the device awake.
const SLEEPS: Duration = Duration::from_secs(6);
/// How long the shell draws the background alone, and takes no press, from the first frame of the glasses' stereo mode.
/// They may show that broken: the display's driver then starts its stream again, and keeps the screen blank meanwhile
/// (`boards/a7z-dp-glasses-settle.patch`, `a7z-dp-blank.patch`). On the board the picture was right 1.27 s after that
/// frame at most, in four starts, and the driver shows it after 1.4 s. The background mustn't be black: once it shows,
/// the driver looks once more at the glasses' checksum of it, and that of a black one is zero as of a right one.
const CLEARS: Duration = Duration::from_millis(1500);
/// How long a display found in one picture shows the logo alone, as it may be the glasses': from its first frame, and
/// again from when they are known, which was 1.9 s later on the board. Then it goes for their stereo mode, there within
/// 2.2 s.
const LOGO: Duration = Duration::from_secs(3);
/// The diagonal field of view of a display not known as glasses: a guess.
const UNKNOWN_FOV: f32 = 60f32.to_radians();
/// How often the pace of the frames is logged.
const PACE: Duration = Duration::from_secs(30);

/// The display the shell shows on.
enum Screen {
    /// None given yet, or the one given was lost.
    None,
    /// One given, with the card's name and its lease, not shown yet, and when to
    /// look at it.
    Waiting { card: String, lease: OwnedFd, look: Look },
    /// One shown, and when the frame committed last must be shown by, until it is; and from when it shows more than the
    /// background, or the logo: in stereo, once its first frame was shown; and whether that frame shows only those.
    Shown { display: Box<Display>, due: Option<Instant>, clear: Option<Instant>, bare: bool },
    /// One shown whose connector was disconnected, as while the glasses change their
    /// mode: kept, and left alone, until a connector is connected, or at most `until`.
    /// With its lease closed, the kernel probes the glasses, and may light them: on
    /// the board they then came back late, or without their stereo mode.
    Away { display: Box<Display>, until: Instant },
}

/// When to look at a display waiting.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Now,
    /// None of its connectors is connected: again in a while.
    At(Instant),
    /// The device goes to sleep: not before, unless a connector was disconnected and one is connected.
    Sleeps(Instant),
    /// Its mode cannot be shown: once a connector changes.
    OnChange,
}

impl Look {
    /// When, if not only once a connector changes.
    fn due(self) -> Option<Instant> {
        match self {
            Look::Now => Some(Instant::now()),
            Look::At(at) | Look::Sleeps(at) => Some(at),
            Look::OnChange => None,
        }
    }

    /// When, once a connector changed, and is `connected` now or not. As the device goes to sleep one still is for a
    /// while, and may say so again; and as the glasses' goes, a monitor's may be connected still.
    fn changed(self, connected: bool) -> Look {
        match self {
            Look::Sleeps(_) if connected => self,
            Look::Sleeps(at) => Look::At(at),
            _ => Look::Now,
        }
    }
}

impl Screen {
    /// The display shown, if any.
    fn display(&self) -> Option<&Display> {
        match self {
            Screen::Shown { display, .. } => Some(display),
            _ => None,
        }
    }

    /// Whether the wearer sees what is drawn.
    fn is_clear(&self) -> bool {
        matches!(self, Screen::Shown { clear: Some(clear), .. } if Instant::now() >= *clear)
    }

    /// Closes the display shown or kept, if any, to be looked for afresh on its lease, as `why` says.
    fn afresh(&mut self, gpu: &Gpu, why: impl std::fmt::Display) -> Result<()> {
        self.lets_go(gpu, format_args!("{why}: set up afresh"))
    }

    /// Closes the display shown or kept, if any, which has it looked for on its lease, as `why` says.
    fn lets_go(&mut self, gpu: &Gpu, why: impl std::fmt::Display) -> Result<()> {
        *self = match mem::replace(self, Screen::None) {
            Screen::Shown { display, .. } | Screen::Away { display, .. } => {
                eprintln!("Display {}: {why}", display.card);
                let card = display.card.clone();
                Screen::Waiting { card, lease: display.close(gpu)?, look: Look::Now }
            }
            other => other,
        };
        Ok(())
    }

    /// Has a display waiting looked at only in `SLEEPS`, or as [`Look::Sleeps`] says.
    fn sleeps(&mut self) {
        if let Screen::Waiting { look, .. } = self {
            *look = Look::Sleeps(Instant::now() + SLEEPS);
        }
    }

    /// When the loop must look again without an event: when the frame committed
    /// last must be shown by, when to look at the lease again, or until when a display
    /// away is kept.
    fn deadline(&self) -> Option<Instant> {
        match self {
            Screen::None => None,
            Screen::Waiting { look, .. } => look.due(),
            Screen::Shown { due, .. } => *due,
            Screen::Away { until, .. } => Some(*until),
        }
    }
}

/// The glasses given: their device's name, their model, and their device while it
/// reads, or failed a moment ago.
struct Glasses {
    name: String,
    model: &'static Model,
    device: Option<Device>,
    /// Once their device's file failed, by when they are to be given anew: it is kept as it was till then, but not read.
    anew_by: Option<Instant>,
}

impl Glasses {
    /// Their device, while it reads.
    fn reading(&self) -> Option<&Device> {
        self.device.as_ref().filter(|_| self.anew_by.is_none())
    }

    /// Whether this display is theirs, as its EDID says.
    fn have(&self, display: &Display) -> bool {
        self.model.is_display(&display.edid)
    }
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
/// the orientation the motion sensor's reports read before it gave, and shows the
/// apps' views as far as they came.
fn run(connection: OwnedFd) -> Result<()> {
    let gpu = Gpu::open(Path::new(DRIVER), &panels::ATLAS)?;
    eprintln!("GPU: {}", gpu.name);
    // From the first frame shown, and again after a rest.
    let mut pace = None::<Pace>;
    let (mut views, mut keyboards) = (Views::default(), Keyboards::default());
    // The panel the keys go to.
    let mut ahead = 0;
    // Whether the head was tracked at the last turn.
    let mut tracked_before = false;
    let (mut reticle, mut nearer) = (Reticle::default(), Nearer::default());
    views.have_menu();
    // The world behind the panels, from when an app first has one, whether a display shows it by then or not, and
    // kept from then on, for when it has one again.
    let mut backdrop = None::<Backdrop>;
    let system = System::connect(connection)?;
    system.ready()?;
    // And when the glasses' display has settled, once it came back to the mode kept.
    let (mut screen, mut glasses, mut settled) = (Screen::None, None::<Glasses>, None::<Instant>);
    // Since when the wearer sees nothing of what is drawn.
    let mut unseen = None::<Instant>;
    // Whether it rests, as nobody wears the glasses.
    let mut rests = false;
    // Whether no glasses came yet since the shell began, or the device slept. Any others, as those plugged in again,
    // come without a sound.
    let mut begins = true;
    // Where the microphone's marker showed last.
    let mut marks = Marks::default();
    let logo = Logo::read();
    let mut show =
        |display: &mut Display,
         glasses: Option<&Glasses>,
         views: &mut Views,
         backdrop: &mut Option<Backdrop>,
         pace: &mut Option<Pace>,
         ahead: usize,
         clear: bool|
         -> Result<Option<Instant>> {
            if display.is_new() {
                *pace = None;
            }
            // Where the head looks on the panel ahead, if tracked, as this frame shows.
            let head = tracked(glasses);
            let (shown, menu) = (views.shown(), views.menu());
            let [on_menu, gaze] = looks(glasses, menu.as_ref(), shown[ahead].as_ref());
            views.faces(ahead);
            views.gaze_menu(ahead, on_menu);
            views.gaze(ahead, gaze);
            let mut frame = scene(glasses, &shown);
            frame.menu = menu.as_ref().map_or(&[], |menu| &menu.levels);
            let alone = views.is_menu_alone();
            if alone {
                frame.leaves_menu();
            }
            frame.apart = nearer.apart(frame.time, backdrop.as_mut().is_some_and(Backdrop::is_near));
            // On no panel, but on a screen in the world.
            let past = backdrop.as_ref().filter(|_| head.is_some() && on_menu.or(gaze).is_none());
            let (behind, far) = past.and_then(|backdrop: &Backdrop| backdrop.looked_on(frame.look())).unzip();
            views.looks_behind(behind);
            let looked_on = if on_menu.is_some() { menu.as_ref() } else { shown[ahead].as_ref() };
            // It is as far apart as the panels, though it isn't on one.
            frame.reticle = Some(reticle.at(&frame, looked_on, far.map(|far| far * frame.apart)));
            if let Some(marker) = views.marker(Instant::now()) {
                frame.marks(marker, shown[ahead].as_ref(), display.mode.size(), &mut marks);
            }
            if !clear {
                frame.leaves_background();
            }
            // Seen the same as the glasses come to be known. Their stereo picture, which may be broken, has none.
            let size = display.mode.size();
            if let Some(logo) = logo.as_ref().filter(|_| !clear && !may_be_halves(size)) {
                frame = logo.scene(frame.time, size);
            }
            // The frame committed last is shown now: the GPU drew it.
            let took = display.took();
            let things = views.world();
            let things = if things.is_some() && display.shows_worlds(&gpu)? { things } else { None };
            let world = backdrop.as_mut().and_then(|backdrop| {
                if things.is_some() {
                    let mut all = shown.iter().chain([&menu]).flatten();
                    let open = all.clone().map(|shown| shown.levels.len()).sum();
                    backdrop.took(frame.time, took, open, all.any(Shown::types));
                }
                backdrop.world(things.as_ref())
            });
            // In the dark it is only copied to the GPU, which takes half a second, and isn't drawn.
            display.show(&gpu, &frame, world.filter(|world| !alone && (clear || !world.is_there())))?;
            views.rests(backdrop.as_ref().and_then(Backdrop::rests));
            match pace {
                Some(pace) => pace.shown(views, took, head, ahead),
                None => {
                    // The views' threads' CPU time counts from the first frame too.
                    views.spent();
                    *pace = Some(Pace::new());
                }
            }
            Ok(Some(Instant::now() + SHOWN))
        };
    // What this thread starts from here on leaves its core, and what the driver started is on any.
    cores::keep_to(Work::Frames);
    loop {
        let device = glasses.as_ref().and_then(|glasses| glasses.device.as_ref());
        let is_clear = screen.is_clear();
        let is_theirs = |display: &Display| glasses.as_ref().is_some_and(|glasses| glasses.have(display));
        let off = device.is_some_and(Device::is_off);
        let rested = mem::replace(&mut rests, off && screen.display().is_none_or(is_theirs));
        // The marker that the microphone is open shows with the picture, or not at all.
        let seen = is_clear && settled.is_none() && !rests;
        views.marker_seen(seen);
        match (rested, rests) {
            (false, true) => {
                eprintln!("At rest: the glasses' picture is off");
                // Somebody else may put them on.
                views.forget();
            }
            (true, false) if device.is_none() => eprintln!("At rest no more: the glasses are gone"),
            (true, false) if off => eprintln!("At rest no more: another display shows"),
            (true, false) => eprintln!("At rest no more: the glasses' picture is on"),
            _ => {}
        }
        if rested && !rests {
            pace = None;
        }
        unseen = if seen { None } else { unseen.or_else(|| Some(Instant::now())) };
        if let Screen::Shown { display, due: due @ None, bare, .. } = &mut screen
            && let Some(clear) = next_is_clear(rests, is_clear, *bare)
        {
            *due = show(display, glasses.as_ref(), &mut views, &mut backdrop, &mut pace, ahead, clear)?;
            *bare = !clear;
        }
        // While a frame is shown, the lease says when; once reports came, the device.
        let mut fds = vec![PollFd::new(&system, PollFlags::IN)];
        fds.extend(screen.display().map(|display| PollFd::new(display, PollFlags::IN)));
        let reading = glasses.as_ref().and_then(Glasses::reading);
        let anew_by = glasses.as_ref().and_then(|glasses| glasses.anew_by);
        fds.extend(reading.map(|device| PollFd::new(device, PollFlags::OUT)));
        fds.extend(keyboards.files().map(|file| PollFd::from_borrowed_fd(file, PollFlags::IN)));
        let deadline = screen.deadline().into_iter().chain(settled).chain(anew_by).chain(views.ends_by()).min();
        let timeout = deadline.map(|at| Timespec::try_from(at.saturating_duration_since(Instant::now())));
        poll(&mut fds, timeout.transpose()?.as_ref())?;
        // Each polled's, in order; none for one not polled.
        let mut revents = fds.iter().map(PollFd::revents);
        let mut next = |polled: bool| polled.then(|| revents.next()).flatten().unwrap_or(PollFlags::empty());
        let (connection, flipped) = (next(true), next(screen.display().is_some()));
        let reported = next(reading.is_some());
        // The keyboards', the rest; each that failed too, which its read drops.
        let typed: Vec<bool> = revents.map(|revents| !revents.is_empty()).collect();
        drop(fds);
        for (revents, what) in [(connection, "the connection"), (flipped, "the lease")] {
            if !revents.difference(PollFlags::IN).is_empty() {
                return Err(format!("{what} failed: {revents:?}").into());
            }
        }
        // Read before any frame is drawn.
        let told = match &mut glasses {
            Some(glasses) if !reported.is_empty() => read(glasses)?,
            _ => Told::default(),
        };
        if let Some(glasses) = glasses.as_mut().filter(|_| anew_by.is_some_and(|by| Instant::now() >= by)) {
            eprintln!("Glasses {}: not given anew: the view faces ahead", glasses.name);
            (glasses.device, glasses.anew_by) = (None, None);
        }
        if told.came_back {
            settled = Some(Instant::now() + SETTLE);
        }
        // The glasses' selects, then the keyboards' keys, read before the keyboards
        // change, to the panel faced as last reported; the selects with where the head
        // looks on it, if it does, or to the menu. All but the keys for the sound are dropped while no picture shows,
        // or the logo alone, as while their display settles into the mode kept, or it rests: the wearer saw nothing to
        // press.
        let (shown, menu) = (views.shown(), views.menu());
        ahead = scene::ahead(orientation(glasses.as_ref()), ahead, &shown);
        let shows = screen.is_clear() && settled.is_none() && !rests;
        let selects = if shows { told.selects } else { 0 };
        let [on_menu, gaze] = looks(glasses.as_ref(), menu.as_ref(), shown[ahead].as_ref());
        let tracks = tracked(glasses.as_ref()).is_some();
        let lost = mem::replace(&mut tracked_before, tracks) && !tracks;
        // Pressed beside the panel, or no look is there to follow any more.
        if lost || selects > 0 && gaze.is_none() {
            views.put_back();
        }
        for _ in 0..selects {
            if !views.select_menu(on_menu, keyboards.on_screen()) {
                match gaze {
                    Some(gaze) => views.select(ahead, gaze, keyboards.on_screen()),
                    None if views.closes(ahead) => {}
                    None => views.press_beside(tracks),
                }
            }
        }
        for typed in keyboards.read(typed) {
            if shows {
                views.typed(ahead, typed);
            } else {
                views.typed_unseen(typed);
            }
        }
        views.asks(|request| system.request(request))?;
        if let Screen::Shown { display, due, clear, .. } = &mut screen {
            if flipped.contains(PollFlags::IN) {
                let mut events = [0; 256];
                let read = rustix::io::read(&**display, &mut events)?;
                if rusty_drm::flips(events.get(..read).unwrap_or_default()) > 0 {
                    clear.get_or_insert_with(|| Instant::now() + CLEARS);
                    // The next is drawn as the loop comes round.
                    *due = None;
                }
            }
            if due.is_some_and(|due| Instant::now() >= due) {
                return Err(format!("no frame was shown within {} s", SHOWN.as_secs()).into());
            }
        }
        while let Some(update) = system.try_next()? {
            match update {
                // After a `Lagged` the system takes back the lease held, and gives
                // another.
                Update::Display { info, lease } => match &screen {
                    Screen::Shown { display, .. } | Screen::Away { display, .. } => {
                        if display.card == info.card {
                            let why = format!("display {} was given again: its lease was taken back", info.card);
                            return Err(why.into());
                        }
                    }
                    Screen::None | Screen::Waiting { .. } => {
                        eprintln!("Display {} given", info.card);
                        screen = Screen::Waiting { card: info.card, lease, look: Look::Now };
                    }
                },
                // New glasses replace those held, which after a `Lagged` or a reset were taken back.
                Update::Glasses { info, fd } => {
                    let model = glasses::model(info.vendor, info.product)
                        .ok_or_else(|| format!("glasses {} of no model known", info.name))?;
                    let were = glasses.as_ref().filter(|glasses| glasses.name == info.name);
                    let were = were.and_then(|glasses| glasses.device.as_ref());
                    // Unplugged or taken back by now, they change nothing.
                    let started = Device::start(&info, model, fd, were);
                    let Some(device) = there(&info.name, "start", started)? else { continue };
                    let given = Glasses { name: info.name, model, device: Some(device), anew_by: None };
                    if let Some(display) = screen.display().filter(|display| !given.have(display)) {
                        eprintln!("Display {}: not known as the glasses'", display.card);
                    }
                    glasses = Some(given);
                    if mem::take(&mut begins) {
                        views.sounds(Sign::On);
                    }
                    // A display found before them is in the mode it prefers.
                    if let Some(display) = screen.display()
                        && stereo(glasses.as_ref()).is_some_and(|size| display.would_change(size))
                    {
                        screen.afresh(&gpu, "the glasses' stereo mode is offered")?;
                    }
                    // Or it is in that mode already, or will be found in it once they changed.
                    if let Screen::Shown { display, clear: Some(clear), .. } = &mut screen
                        && *clear > Instant::now()
                        && !may_be_halves(display.mode.size())
                    {
                        *clear = Instant::now() + LOGO;
                    }
                }
                Update::Event(Event::Glasses(GlassesEvent::Removed { name }))
                    if glasses.as_ref().is_some_and(|glasses| glasses.name == name) =>
                {
                    eprintln!("Glasses {name} removed: the view faces ahead");
                    glasses = None;
                }
                Update::Conduit { app, world, says, socket } => {
                    views.connect(&app, socket, May { have_world: world, speak: says });
                }
                Update::Event(Event::Apps(AppsEvent::Ended(app))) => views.app_ended(&app),
                // A keyboard given again, after a `Lagged`, replaces the one taken back.
                Update::Input { info, fd } => keyboards.add(&info, fd),
                Update::Event(Event::Input(InputEvent::DeviceRemoved(id))) => keyboards.remove(id),
                // The link of a connector still connected may have been trained again, or
                // be about to be; one connected again needs its mode set again.
                Update::Event(Event::Display(DisplayEvent::ConnectorChanged(info))) => match &mut screen {
                    Screen::Waiting { look, .. } => *look = look.changed(info.connected),
                    // The shell often finds its display before the system tells of it: word
                    // that it prefers a mode of the size shown, or none known yet, is no change.
                    Screen::Shown { display, .. }
                        if display.connector == info.name
                            && info.connected
                            && info.preferred_mode.as_deref().is_none_or(|mode| display.in_mode(mode)) => {}
                    Screen::Shown { display, .. } if display.connector == info.name && info.connected => {
                        screen.afresh(&gpu, format!("{} changed", info.name))?;
                    }
                    Screen::Shown { display, .. } if display.connector == info.name => {
                        eprintln!("Display {} {} disconnected: kept for its return", display.card, info.name);
                        if let Screen::Shown { display, .. } = mem::replace(&mut screen, Screen::None) {
                            screen = Screen::Away { display, until: Instant::now() + AWAY };
                        }
                    }
                    Screen::Away { .. } if info.connected => {
                        screen.afresh(&gpu, format!("{} connected", info.name))?;
                    }
                    _ => {}
                },
                Update::Event(Event::Display(DisplayEvent::Lost { card })) => match &screen {
                    Screen::Shown { display, .. } | Screen::Away { display, .. } if display.card == card => {
                        return Err(format!("display {card} was lost").into());
                    }
                    Screen::Waiting { card: given, .. } if *given == card => screen = Screen::None,
                    _ => {}
                },
                Update::Reply { id, reply } => views.replied(id, reply),
                Update::Event(event @ (Event::Network(_) | Event::Sound(_) | Event::Wifi(_) | Event::Battery(_))) => {
                    views.hears(Some(event))
                }
                Update::Lagged => views.hears(None),
                Update::Event(Event::System(SystemEvent::Stopping)) => return Ok(()),
                // Somebody else may wake it.
                Update::Event(Event::System(SystemEvent::Sleeping)) => {
                    // First: the glasses have no power soon, and the display takes a moment to go.
                    views.sounds(Sign::Off);
                    begins = true;
                    views.forget();
                    screen.lets_go(&gpu, "let go of, as the device goes to sleep")?;
                    screen.sleeps();
                }
                _ => {}
            }
        }
        if let Screen::Away { until, .. } = &screen
            && Instant::now() >= *until
        {
            screen.afresh(&gpu, format!("no connector was connected within {} s", AWAY.as_secs()))?;
        }
        // Settled with no change of the connector shown, the glasses' display is set up
        // afresh as well; one not shown yet will be.
        if settled.is_some_and(|settled| Instant::now() >= settled) {
            settled = None;
            if screen.display().is_some() {
                screen.afresh(&gpu, "the glasses' display is back in its mode")?;
            }
        }
        if backdrop.is_none() {
            backdrop = views.world().map(|things| Backdrop::begin(&gpu, &things));
        }
        // A connector may come up later, unannounced: a DisplayPort sink once its
        // USB-C port has entered DisplayPort mode.
        if let Screen::Waiting { card, lease, look } = &mut screen
            && look.due().is_some_and(|due| Instant::now() >= due)
        {
            // The glasses' stereo mode, which after their switch they may not prefer.
            let size = stereo(glasses.as_ref());
            match Display::find(card, lease, &gpu, size)? {
                Found::Display(mut display) => {
                    // Set up now, it needn't be again as it was to settle.
                    settled = None;
                    // Somebody else may wear the glasses by now.
                    if unseen.is_some_and(|since| since.elapsed() >= AWAY) {
                        views.forget();
                    }
                    if let Some(device) = glasses.as_mut().and_then(|glasses| glasses.device.as_mut()) {
                        device.shows();
                    }
                    let halves = size == Some(display.mode.size());
                    let due =
                        show(&mut display, glasses.as_ref(), &mut views, &mut backdrop, &mut pace, ahead, false)?;
                    let clear = (!halves).then(|| Instant::now() + LOGO);
                    let eyes = if halves { ", a half to each eye" } else { "" };
                    let is_other = glasses.as_ref().is_some_and(|glasses| !glasses.have(&display));
                    let whose = if is_other { ", not known as the glasses'" } else { "" };
                    eprintln!("Showing {} on {card}{eyes}{whose}", display.mode);
                    if glasses.is_none() {
                        eprintln!("No glasses: the view faces ahead");
                    }
                    screen = Screen::Shown { display, due, clear, bare: true };
                }
                Found::Nothing => {
                    if *look == Look::Now {
                        eprintln!("No connector connected: looking again every {} s", AGAIN.as_secs());
                    }
                    *look = Look::At(Instant::now() + AGAIN);
                }
                Found::Refused(why) => {
                    eprintln!("Display {card}: {why}: looking again once a connector changes");
                    *look = Look::OnChange;
                }
            }
        }
    }
}

/// Takes in what the device of `glasses` reported, and returns what it tells the
/// shell. A device gone tells nothing, and leaves the view as it is until it is given anew, for `ANEW` at most.
fn read(glasses: &mut Glasses) -> Result<Told> {
    let Some(device) = &mut glasses.device else { return Ok(Told::default()) };
    let told = there(&glasses.name, "read", device.read(&glasses.name))?;
    if told.is_none() {
        glasses.anew_by = Some(Instant::now() + ANEW);
    }
    Ok(told.unwrap_or_default())
}

/// What the device of the glasses `name` `gave` as it was to `act`; none if it is gone: unplugged, taken back or reset.
fn there<T>(name: &str, act: &str, gave: io::Result<T>) -> Result<Option<T>> {
    match gave {
        Err(e) if rusty_usb::gone(&e) => {
            eprintln!("Glasses {name}: the device is gone as it was to {act}: {e}");
            Ok(None)
        }
        gave => Ok(Some(gave.map_err(|e| format!("glasses {name} failed to {act}: {e}"))?)),
    }
}

/// The scene of what is `shown` on each panel, as `glasses` see it: through their
/// optics, by both eyes on a screen of their stereo mode's size, and as their motion
/// sensor turns, if it reads; or ahead.
fn scene<'a>(glasses: Option<&Glasses>, shown: &'a [Option<Shown>; PANELS]) -> Scene<'a> {
    let fov = glasses.map_or(UNKNOWN_FOV, |glasses| glasses.model.fov);
    let scene = Scene::new(clock(ClockId::Monotonic), orientation(glasses), fov, stereo(glasses), shown);
    Scene { steady: steady(glasses).unwrap_or(scene.steady), ..scene }
}

/// The size of the stereo mode of `glasses`, if they have one.
fn stereo(glasses: Option<&Glasses>) -> Option<[u32; 2]> {
    Some(glasses?.model.stereo.as_ref()?.size)
}

/// Whether a screen of this `size` shows a half to each eye, if it is that of glasses, known by now or not.
fn may_be_halves(size: [u32; 2]) -> bool {
    glasses::MODELS.iter().filter_map(|model| model.stereo.as_ref()).any(|stereo| stereo.size == size)
}

/// Whether the next frame shows more than the background, or the logo, on a display that `is_clear` by now or not; or
/// none if there is to be no other, as the shell `rests` and the last was `bare` of it already.
fn next_is_clear(rests: bool, is_clear: bool, bare: bool) -> Option<bool> {
    (!(rests && is_clear && bare)).then_some(is_clear && !rests)
}

/// The pace of the frames since a frame shown, until it is logged: when that frame
/// was, and the last; how many came after it, the longest between two; the GPU's
/// time for each of those whose time is known; and the frame thread's CPU time at
/// it.
struct Pace {
    from: Instant,
    last: Instant,
    frames: u32,
    longest: Duration,
    gpu: Spans,
    cpu: Duration,
}

impl Pace {
    /// Since a frame shown now.
    fn new() -> Pace {
        let now = Instant::now();
        let cpu = clock(ClockId::ThreadCPUTime);
        Pace { from: now, last: now, frames: 0, longest: Duration::ZERO, gpu: Spans::default(), cpu }
    }

    /// Counts a frame shown now, which took the GPU `gpu`, if known, and once `PACE`
    /// passed, logs the pace and starts again from this frame: the frames, how far
    /// apart, the GPU's time for each, from its submission until drawn, and the
    /// whole CPU time of the frame thread for each, all it does between them
    /// included, and of each thread of `views`. A frame's GPU time is counted as it
    /// is shown, a frame after it was drawn: a period's times lag its frames by one.
    /// Then where the head faced at this frame, as `head` turned it, if tracked, and
    /// the panel `ahead`: what the GPU's time depends on, as it draws what is seen.
    fn shown(&mut self, views: &mut Views, gpu: Option<Duration>, head: Option<Quat>, ahead: usize) {
        let now = Instant::now();
        self.frames += 1;
        self.longest = self.longest.max(now - self.last);
        self.last = now;
        if let Some(gpu) = gpu {
            self.gpu.add(gpu);
        }
        if now - self.from >= PACE {
            let (frames, each) = (self.frames, |time| ms(time) / f64::from(self.frames));
            let spent = views.spent().into_iter().map(|(app, spent)| format!(", view {app} {:.2}", each(spent)));
            let faced = head.map_or("not tracked".into(), |head| {
                let [yaw, pitch] = facing(head);
                format!("{yaw:+.1}° left, {pitch:+.1}° up")
            });
            eprintln!(
                "Frames: {frames} in {:.1} s, {:.2} ms apart, at most {:.2}; GPU ms a frame, submit to done: {}; \
                 CPU ms a frame: the frame thread {:.2}{}; head {faced}, slot {} ahead",
                (now - self.from).as_secs_f64(),
                each(now - self.from),
                ms(self.longest),
                self.gpu.summary(),
                each(clock(ClockId::ThreadCPUTime).saturating_sub(self.cpu)),
                spent.collect::<String>(),
                ahead + 1,
            );
            *self = Pace::new();
        }
    }
}

/// Spans of time: how many, in all, and the longest.
#[derive(Default)]
struct Spans {
    count: u32,
    total: Duration,
    longest: Duration,
}

impl Spans {
    fn add(&mut self, span: Duration) {
        self.count += 1;
        self.total += span;
        self.longest = self.longest.max(span);
    }

    /// Their mean and the longest, in ms, or that there were none.
    fn summary(&self) -> String {
        match self.count {
            0 => "none known".into(),
            count => format!("{:.2}, at most {:.2}", ms(self.total) / f64::from(count), ms(self.longest)),
        }
    }
}

/// `time` in ms.
fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// How `glasses` turn the head's frame into the world's, if their motion sensor
/// reads; or ahead.
fn orientation(glasses: Option<&Glasses>) -> Quat {
    tracked(glasses).unwrap_or(Quat::IDENTITY)
}

/// How `glasses` turn the head's frame into the world's, once their motion sensor
/// read it: the head is tracked.
fn tracked(glasses: Option<&Glasses>) -> Option<Quat> {
    glasses?.device.as_ref()?.orientation()
}

/// The same without the head's tremble.
fn steady(glasses: Option<&Glasses>) -> Option<Quat> {
    glasses?.device.as_ref()?.steady()
}

/// Where the head looks on the `menu`, and else on what is `shown` on the panel ahead, if it is tracked and does.
fn looks(glasses: Option<&Glasses>, menu: Option<&Shown>, shown: Option<&Shown>) -> [Option<Aim>; 2] {
    let on_menu = gaze(glasses, menu);
    [on_menu, gaze(glasses, shown).filter(|_| on_menu.is_none())]
}

/// Where the head looks on the panel of what is `shown`, if it is tracked and does.
fn gaze(glasses: Option<&Glasses>, shown: Option<&Shown>) -> Option<Aim> {
    shown?.gaze(tracked(glasses)?, steady(glasses)?)
}

/// Where the head faces as `orientation` turns it, in degrees: how far it turned
/// left, and how far up.
fn facing(orientation: Quat) -> [f32; 2] {
    let [x, y, z] = orientation.rotate([0.0, 0.0, -1.0]);
    [(-x).atan2(-z).to_degrees(), y.clamp(-1.0, 1.0).asin().to_degrees()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::{
        event::{EventfdFlags, eventfd},
        io::Errno,
    };

    /// Unplugged, taken back or reset, the glasses only stop telling; anything else ends the shell.
    #[test]
    fn glasses_taken_back_are_no_failure() {
        assert_eq!(there("1-1", "read", Ok(1)).unwrap(), Some(1));
        // After a reset another driver may have them.
        for gone in [Errno::NODEV, Errno::SHUTDOWN, Errno::NOENT, Errno::ACCESS, Errno::BUSY] {
            assert_eq!(there::<()>("1-1", "read", Err(gone.into())).unwrap(), None, "{gone}");
        }
        assert!(there::<()>("1-1", "read", Err(Errno::PROTO.into())).is_err());
    }

    /// A display that is to be looked at now isn't as the device goes to sleep, but is a while later, though nothing
    /// says that it woke, or didn't sleep.
    #[test]
    fn no_display_is_looked_for_as_a_sleep_begins() {
        for look in [Look::Now, Look::At(Instant::now()), Look::OnChange] {
            let lease = eventfd(0, EventfdFlags::CLOEXEC).unwrap();
            let mut screen = Screen::Waiting { card: "card0".into(), lease, look };
            let from = Instant::now();
            screen.sleeps();
            assert!(screen.deadline().is_some_and(|at| (from + SLEEPS..=Instant::now() + SLEEPS).contains(&at)));
        }
        // Its connector may still say that it is connected; and as one goes another may be connected. But one that went
        // may come back at once.
        let at = Instant::now() + SLEEPS;
        let (sleeps, went) = (Look::Sleeps(at), Look::Sleeps(at).changed(false));
        assert!(sleeps.changed(true) == sleeps && went.due() == Some(at) && went.changed(true) == Look::Now);
        assert!([Look::At(Instant::now()), Look::OnChange].iter().all(|look| look.changed(true) == Look::Now));
        let mut none = Screen::None;
        none.sleeps();
        assert!(none.deadline().is_none());
    }

    /// The logo doesn't show across the halves of glasses that aren't known yet.
    #[test]
    fn a_screen_of_a_stereo_modes_size_may_be_halves() {
        assert!(may_be_halves([3840, 1080]));
        assert!([[1920, 1080], [3840, 2160]].iter().all(|&size| !may_be_halves(size)));
    }

    /// As the shell comes to rest it draws one frame more, without what the user was at, and then none; but a display
    /// that was just set up is drawn on until it is clear, as its driver may still mend it. After the rest it draws all
    /// at once.
    #[test]
    fn one_bare_frame_is_the_last_before_a_rest() {
        // From a frame that shows all, by whether it rests and whether the display is clear at each.
        let frames = |mut bare: bool, turns: &[[bool; 2]]| -> Vec<Option<bool>> {
            let next = |&[rests, is_clear]: &[bool; 2]| {
                let next = next_is_clear(rests, is_clear, bare);
                bare = next.map_or(bare, |clear| !clear);
                next
            };
            turns.iter().map(next).collect()
        };
        let [on, rests] = [[false, true], [true, true]];
        assert_eq!(frames(false, &[on, rests, rests, rests, on]), [Some(true), Some(false), None, None, Some(true)]);
        let set_up = [[true, false], [true, false], rests, [false, false], on];
        assert_eq!(frames(true, &set_up), [Some(false), Some(false), None, Some(false), Some(true)]);
    }

    /// The mean is over the spans added; the longest is kept.
    #[test]
    fn spans_read_as_their_mean_and_longest_in_ms() {
        let mut spans = Spans::default();
        assert_eq!(spans.summary(), "none known");
        spans.add(Duration::from_micros(8_120));
        assert_eq!(spans.summary(), "8.12, at most 8.12");
        spans.add(Duration::from_micros(15_300));
        spans.add(Duration::from_micros(1_575));
        assert_eq!(spans.summary(), "8.33, at most 15.30");
    }

    /// Ahead faces nowhere else; a head turned left, or tilted up, faces that far
    /// left, or up.
    #[test]
    fn the_head_faces_as_far_as_it_turned() {
        let near = |[yaw, pitch]: [f32; 2], expected: [f32; 2]| {
            (yaw - expected[0]).abs() < 0.01 && (pitch - expected[1]).abs() < 0.01
        };
        assert!(near(facing(Quat::IDENTITY), [0.0, 0.0]));
        let left = Quat::from_rotation_vector([0.0, 30f32.to_radians(), 0.0]);
        assert!(near(facing(left), [30.0, 0.0]), "{:?}", facing(left));
        let up = Quat::from_rotation_vector([20f32.to_radians(), 0.0, 0.0]);
        assert!(near(facing(up), [0.0, 20.0]), "{:?}", facing(up));
    }
}
