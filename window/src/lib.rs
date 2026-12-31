//! The shell in a window of a desktop, for its apps to be used there: the views, the panels
//! and the GPU's work are the glasses' own (`qdos_shell`), and the mouse and the keyboard
//! stand for the gaze, the select and the keys. What it cannot do is told in
//! docs/how-it-works.md, "In a window".

mod apps;
#[cfg(not(target_os = "android"))]
mod clipboard;
mod front;
#[cfg(any(target_os = "android", test))]
mod keyboard;
mod keys;
mod look;
#[cfg(target_os = "android")]
mod phone;
mod pull;
mod requests;
mod size;
#[cfg(any(target_os = "android", test))]
mod tilt;

use std::{
    array,
    error::Error,
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
};

use ash::{prelude::VkResult, vk::SurfaceKHR};
use qdos_shell::{
    Result, failed, gpu,
    views::{Clipboard, May, SPEAKER, VOICE},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, Touch, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::{Window, WindowId},
};

#[cfg(not(target_os = "android"))]
use winit::platform::wayland::WindowAttributesExtWayland;

pub use apps::App;
use apps::Apps;
use front::Front;
#[cfg(target_os = "android")]
use phone::edges;
#[cfg(target_os = "android")]
pub use phone::{AndroidApp, run};

/// How many lines of text a notch of a wheel scrolls.
const NOTCH: f32 = 3.0;

/// The longest side a window may ask for, in the desktop's pixels.
const MOST: u32 = 8192;

/// How the desktop has the window.
pub struct Settings {
    pub title: String,
    /// The name of the program's `.desktop` file, without that ending: the desktop has the
    /// window's icon from there, and groups its windows by it.
    pub id: String,
    /// Its size as it first opens, and then as it was last; and the least it may have. In the
    /// desktop's own pixels.
    pub size: [u32; 2],
    pub least: [u32; 2],
    /// Whether the shell's own world, a floor and a sky, is always behind the panels, or a plain colour
    /// while no app has a world.
    pub always_world: bool,
    /// Whether a world sways a little about what a screen in it shows, with the mouse and as that opens: only so it
    /// looks deep on one picture for both eyes. Not for a user who wants no motion, as the system says too.
    pub sways: bool,
    /// The name of the app that may have a world, if any.
    pub may_have_world: Option<String>,
    /// What hears the user dictate, such as `qdos-voice desktop <the models' folder>`, which waits
    /// without a microphone until they ask. Without it they only type. It is to be the program itself, not one
    /// that starts it: if it hangs, only this process is ended.
    pub voice: Option<Command>,
    /// What speaks for the apps, such as `qdos-speaker <the models' folder>`, and the name of the one that
    /// may have it speak, if any.
    pub speaker: Option<Command>,
    pub may_speak: Option<String>,
}

impl Settings {
    /// Of a size where a panel's text is easy to read, and the least still is; always with the shell's own
    /// world, and no app may have one; and nothing that hears or speaks.
    pub fn new(title: &str, id: &str) -> Settings {
        Settings {
            title: title.into(),
            id: id.into(),
            size: [1280, 800],
            least: [800, 600],
            always_world: true,
            sways: true,
            may_have_world: None,
            voice: None,
            speaker: None,
            may_speak: None,
        }
    }

    /// Its `size` and the `least`, as far as a window can have them.
    fn sizes(&self) -> [LogicalSize<u32>; 2] {
        let least = self.least.map(|side| side.clamp(1, MOST));
        let size: [u32; 2] = array::from_fn(|side| self.size[side].clamp(least[side], MOST));
        [size.into(), least.into()]
    }
}

/// Runs `apps`, each with the name that is shown of it, and shows their views in a
/// window until it is closed, which ends them, or all have ended. It is not closed over what an app
/// has yet to settle with the user (`s4_conduit::CLOSE`). Should one have crashed, this then fails,
/// and the window says so once none is left. None can be named `voice` or `speaker`: the `Settings` say
/// what hears and what speaks.
#[cfg(not(target_os = "android"))]
pub fn run(settings: Settings, apps: impl IntoIterator<Item = (impl AsRef<str>, impl Into<App>)>) -> Result<()> {
    let events = EventLoop::with_user_event().build()?;
    let clipboard = clipboard::Clipboard::new(events.owned_display_handle())?;
    show(events, clipboard, settings, apps)
}

/// Does what `run` says, with what the system has for it.
fn show(
    events: EventLoop<()>,
    clipboard: impl Clipboard + 'static,
    mut settings: Settings,
    apps: impl IntoIterator<Item = (impl AsRef<str>, impl Into<App>)>,
) -> Result<()> {
    let apps = apps.into_iter().map(|(name, app)| Ok((named(name.as_ref())?, app))).collect::<Result<Vec<_>>>()?;
    settings.size = size::last(&settings.id).unwrap_or(settings.size);
    let window = events.create_proxy();
    // It fails once the window has gone, and with it what would look again.
    let wake = move || {
        let _ = window.send_event(());
    };
    let mut shell = Shell {
        front: Front::new(settings.size, settings.always_world, wake.clone(), clipboard),
        settings,
        apps: Apps::default(),
        speech: Apps::default(),
        open: None,
        held: ModifiersState::empty(),
        #[cfg(target_os = "android")]
        keys: phone::Keys::default(),
        wake: Arc::new(wake.clone()),
        failed: None,
    };
    let voice = shell.settings.voice.take().map(apps::ends_with_us);
    let speech = [(VOICE, voice), (SPEAKER, shell.settings.speaker.take())];
    for (name, program) in speech {
        let Some(program) = program else { continue };
        match shell.speech.start(name, program, wake.clone()) {
            Ok(conduit) => shell.front.connect(name, conduit, May::default()),
            Err(e) => eprintln!("No {name}: {e}"),
        }
    }
    for (name, app) in apps {
        let is = |app: &Option<String>| app.as_ref() == Some(&name);
        let may = May { have_world: is(&shell.settings.may_have_world), speak: is(&shell.settings.may_speak) };
        shell.front.connect(&name, shell.apps.start(&name, app, wake.clone())?, may);
    }
    events.run_app(&mut shell)?;
    shell.failed.map_or_else(|| shell.apps.went(), Err)
}

/// How much of the window the system covers, of its pixels: nothing, on a desktop.
#[cfg(not(target_os = "android"))]
const fn edges() -> [f32; 4] {
    [0.0; 4]
}

/// Whether the user has the system show motion, as it said last. Until it does, nothing is to move that needn't.
static MOVES: Mutex<Option<bool>> = Mutex::new(None);

/// Asks the desktop for that, and then has the window look at it. All moves if it never said.
#[cfg(not(target_os = "android"))]
fn asks_for_motion(wake: Wake) {
    let asks = move || {
        let says = portal::wants_less_motion().ok().map(|less| !less);
        if let Ok(mut moves) = MOVES.lock() {
            *moves = says.or(*moves).or(Some(true));
        }
        wake();
    };
    // Without a thread for it, it isn't known.
    let _ = std::thread::Builder::new().spawn(asks);
}

/// The name of an app that is given as `name`. It names threads too, which it cannot with a NUL in
/// it. None is `VOICE` or `SPEAKER`, or the shell would take the app for what hears or speaks.
fn named(name: &str) -> Result<String> {
    let name = name.replace('\0', "");
    if [VOICE, SPEAKER].contains(&&*name) {
        return Err(format!("no app can be named {name}: the settings say what hears and what speaks").into());
    }
    Ok(name)
}

/// Wakes the window's loop.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// The shell, and its window once the desktop lets it open.
struct Shell {
    settings: Settings,
    front: Front,
    apps: Apps,
    /// What hears and what speaks, if anything. They are none of the apps: the window neither waits for them
    /// nor fails with them.
    speech: Apps,
    open: Option<Open>,
    /// The modifiers held.
    held: ModifiersState,
    /// The phone's own keyboard.
    #[cfg(target_os = "android")]
    keys: phone::Keys,
    /// Has the window look at what the system said by then.
    wake: Wake,
    /// What ended it, if not the user or its apps.
    failed: Option<Box<dyn Error>>,
}

/// The window. What draws into it goes before it does.
struct Open {
    gpu: gpu::window::Window,
    window: Window,
}

impl ApplicationHandler for Shell {
    fn resumed(&mut self, desktop: &ActiveEventLoop) {
        let resumed = match self.open.take() {
            Some(open) => open.come_back(),
            None => Open::new(&self.settings, desktop),
        };
        match resumed {
            Ok(open) => {
                self.front.resize(open.window.inner_size().into(), edges());
                self.front.hidden(false);
                self.open = Some(open);
            }
            Err(e) => self.fail(desktop, e),
        }
    }

    /// The user left the app, as on a phone, which then takes back what the window shows in.
    fn suspended(&mut self, _: &ActiveEventLoop) {
        self.front.hidden(true);
        if let Some(open) = &mut self.open {
            open.gpu.leave();
        }
    }

    fn window_event(&mut self, desktop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                let closes = self.front.close(Instant::now(), |app| self.apps.runs(app));
                if closes {
                    desktop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(open) = &mut self.open
                    && let Err(e) = open.draw(&mut self.front)
                {
                    self.fail(desktop, e);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.logical_key == Key::Named(NamedKey::BrowserBack) => {
                if event.state == ElementState::Released && !self.front.back() {
                    #[cfg(target_os = "android")]
                    phone::leave(desktop);
                }
            }
            // Winit tells of none that is held on Android. Alt is not asked for: it types letters of its own.
            #[cfg(target_os = "android")]
            WindowEvent::KeyboardInput { event, .. }
                if let Key::Named(key @ (NamedKey::Control | NamedKey::Shift)) = event.logical_key =>
            {
                let held = if key == NamedKey::Shift { ModifiersState::SHIFT } else { ModifiersState::CONTROL };
                self.held.set(held, event.state.is_pressed());
            }
            // Not one that was down as the window came to the front.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                #[cfg(target_os = "android")]
                if self.keys.edits(&event, self.held, desktop, &self.wake) {
                    return;
                }
                let typed = keys::keys(&event.logical_key, event.text.as_deref(), self.held, event.repeat);
                #[cfg(target_os = "android")]
                let typed = typed.into_iter().filter_map(|typed| self.keys.types(typed, desktop, &self.wake));
                typed.into_iter().for_each(|typed| self.front.typed(typed));
            }
            event => {
                #[cfg(target_os = "android")]
                if let WindowEvent::Resized(_) | WindowEvent::Focused(true) = event {
                    phone::measure(desktop, self.wake.clone());
                }
                #[cfg(target_os = "android")]
                if let WindowEvent::Focused(false) = event {
                    // Another window has it as they come up.
                    self.held = ModifiersState::empty();
                }
                // What it presses, once it is lifted, may take the user out of the field: that is to have all by then.
                #[cfg(target_os = "android")]
                if let WindowEvent::Touch(Touch { phase: winit::event::TouchPhase::Started, .. }) = event {
                    self.keys.look();
                }
                #[cfg(not(target_os = "android"))]
                if let WindowEvent::Focused(true) = event {
                    asks_for_motion(self.wake.clone());
                }
                self.told(event);
            }
        }
    }

    /// After whatever happened: closes the window once all apps ended, or those it waited for, or
    /// says that one crashed; and asks for a frame if one is due, but of a window that is minimised
    /// or has no size.
    fn about_to_wait(&mut self, desktop: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        phone::end_if_gone(desktop);
        self.ends_what_hears();
        self.speech.reap();
        if self.apps.reap() {
            match self.apps.went() {
                Ok(()) => return desktop.exit(),
                // Its dialog says so then: nobody closes a window there.
                Err(_) if cfg!(target_os = "android") => return desktop.exit(),
                Err(e) => self.front.say(&e.to_string()),
            }
        }
        if self.apps.went().is_ok() && self.front.settled(Instant::now(), |app| self.apps.runs(app)) {
            return desktop.exit();
        }
        self.apps.face(|app| self.front.faces(app, Instant::now()));
        self.front.sways = self.settings.sways && MOVES.lock().is_ok_and(|moves| *moves == Some(true));
        #[cfg(target_os = "android")]
        {
            let sways = self.open.as_ref().is_some_and(|Open { gpu, .. }| gpu.sways());
            phone::follows_tilt(sways && self.front.is_used(), &self.wake);
            self.front.tilted = phone::leans();
            self.front.sides = phone::sides();
            self.front.holds_after = phone::holds_after();
        }
        if self.front.hold() {
            #[cfg(target_os = "android")]
            phone::feels(desktop, phone::LONG_PRESS);
        }
        #[cfg(target_os = "android")]
        if self.front.went_down() {
            phone::feels(desktop, phone::CLICK);
        }
        #[cfg(target_os = "android")]
        let typing = self.keys.go_on(&mut self.front, desktop, &self.wake);
        #[cfg(not(target_os = "android"))]
        let typing = None;
        let Some(Open { gpu, window }) = &self.open else { return };
        let size: [u32; 2] = window.inner_size().into();
        // The system may tell what it covers only after the size.
        self.front.resize(size, edges());
        self.front.looks_behind(|look| gpu.looked_on(look));
        // X11 doesn't say that a window is hidden as it is minimised.
        let unseen = size.contains(&0) || window.is_minimized() == Some(true);
        let due = self.front.due(gpu.again()).filter(|_| !unseen);
        desktop.set_control_flow(match due {
            Some(at) if at <= Instant::now() => {
                window.request_redraw();
                ControlFlow::Wait
            }
            due => due.into_iter().chain(typing).min().map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        });
    }

    /// While the desktop is still connected to, which the window goes from.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        phone::follows_tilt(false, &self.wake);
        // The microphone closes before the marker goes with the window.
        self.speech.kill(VOICE);
        let Some(closing) = self.open.take() else { return };
        let window = &closing.window;
        if !window.is_maximized() && window.fullscreen().is_none() {
            let size = window.inner_size().to_logical::<u32>(window.scale_factor());
            size::keep(&self.settings.id, size.into());
        }
    }
}

impl Shell {
    /// Tells the front where the pointer and the fingers are on what a screen in the world shows, if they are on that.
    fn looks_behind(&mut self) {
        let Some(open) = &self.open else { return };
        self.front.looks_behind(|look| open.gpu.looked_on(look));
    }

    /// Ends what hears once the shell has let go of it, as if it hangs: only so its microphone is closed for sure.
    fn ends_what_hears(&mut self) {
        if !self.front.can_hear() {
            self.speech.kill(VOICE);
        }
    }

    /// What the user and the desktop do that the front is told of.
    fn told(&mut self, event: WindowEvent) {
        if let WindowEvent::Touch(_) = event {
            // Put down and lifted between two frames, it was not told yet what is there.
            self.looks_behind();
        }
        let scale = self.open.as_ref().map_or(1.0, |open| open.window.scale_factor() as f32);
        let front = &mut self.front;
        match event {
            WindowEvent::Resized(size) => front.resize(size.into(), edges()),
            // Only on X11, and there not of all. On Wayland, no frame is asked for of a window that
            // is out of sight.
            WindowEvent::Occluded(hidden) => front.hidden(hidden),
            WindowEvent::Focused(focused) => front.focused(focused),
            WindowEvent::ModifiersChanged(held) => self.held = held.state(),
            WindowEvent::CursorMoved { position, .. } => front.point(Some(position.into())),
            WindowEvent::CursorLeft { .. } => front.point(None),
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => front.press(),
                (MouseButton::Right, ElementState::Pressed) => front.grab(),
                (MouseButton::Left, ElementState::Released) => front.release(),
                (MouseButton::Right, ElementState::Released) => front.ungrab(),
                _ => {}
            },
            WindowEvent::Touch(Touch { id, phase, location, .. }) => front.touch(id, phase, location.into(), scale),
            WindowEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(_, up), .. } => front.wheel(-NOTCH * up),
            WindowEvent::MouseWheel { delta: MouseScrollDelta::PixelDelta(by), .. } => front.swipe(by.into()),
            _ => {}
        }
    }

    fn fail(&mut self, desktop: &ActiveEventLoop, e: Box<dyn Error>) {
        self.failed = Some(e);
        desktop.exit();
    }
}

impl Open {
    fn new(settings: &Settings, desktop: &ActiveEventLoop) -> Result<Open> {
        let [size, least] = settings.sizes();
        // A NUL in either makes winit panic.
        let name = |text: &str| text.replace('\0', "");
        let window = Window::default_attributes().with_title(name(&settings.title));
        let window = window.with_inner_size(size).with_min_inner_size(least);
        // The class on X11 too.
        #[cfg(not(target_os = "android"))]
        let window = window.with_name(name(&settings.id), name(&settings.id));
        let window = desktop.create_window(window).map_err(failed("opening a window"))?;
        let display = window.display_handle()?.as_raw();
        let extensions = ash_window::enumerate_required_extensions(display).map_err(failed("no Vulkan for windows"))?;
        // SAFETY: the system's Vulkan loader; and the handles are the window's, which is
        // dropped once nothing draws into it.
        let gpu = unsafe {
            let entry = ash::Entry::load().map_err(failed("no Vulkan loader"))?;
            gpu::window::Window::open(entry, extensions, surface(&window)?, &panels::ATLAS)?
        };
        eprintln!("GPU: {}", gpu.gpu_name());
        Ok(Open { gpu, window })
    }

    /// Shows again, once the system gives the window back what it shows in.
    fn come_back(mut self) -> Result<Open> {
        // SAFETY: as in `new`; and `suspended` leaves the surface before the system takes it.
        unsafe { self.gpu.come_back(surface(&self.window)?)? };
        Ok(self)
    }

    /// Draws what `front` shows.
    fn draw(&mut self, front: &mut Front) -> Result<()> {
        let size = self.window.inner_size().into();
        // Told of no frame that does not show, or the desktop would never ask for the next.
        front.frame(|scene, world| self.gpu.draw(size, scene, world, || self.window.pre_present_notify()))?;
        front.rests(self.gpu.rests());
        Ok(())
    }
}

/// What makes a surface of `window`, while that is there.
fn surface(window: &Window) -> Result<impl FnOnce(&ash::Entry, &ash::Instance) -> VkResult<SurfaceKHR> + use<>> {
    let (display, handle) = (window.display_handle()?.as_raw(), window.window_handle()?.as_raw());
    // SAFETY: the handles are the window's, and whoever gives an instance has its extensions.
    Ok(move |entry: &_, instance: &_| unsafe { ash_window::create_surface(entry, instance, display, handle, None) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use front::tests::{SIZE, SOON, app, rows};
    use rustix::net::{Shutdown, shutdown};
    use std::{thread, time::Duration};

    /// The app ahead may ask the user only while the window is in front of others.
    #[test]
    fn a_window_in_front_has_an_app_that_is_faced() {
        let (front, _, apps, _) = rows(["notes"], SIZE);
        let settings = Settings::new("", "");
        let (speech, held) = (Apps::default(), ModifiersState::empty());
        let mut shell = Shell { settings, front, apps, speech, open: None, held, wake: Arc::new(|| {}), failed: None };
        for in_front in [true, false] {
            shell.told(WindowEvent::Focused(in_front));
            assert_eq!(shell.front.faces("notes", Instant::now()), in_front);
        }
    }

    /// What hears is ended once the shell has let go of it, though a signal stopped it, and not before.
    #[test]
    fn what_hears_is_ended_as_the_shell_lets_go_of_it() {
        let (mut front, _, apps, _) = rows(["notes"], SIZE);
        let mut speech = Apps::default();
        let conduit = speech.start(VOICE, apps::ends_with_us(app("stays")), || ()).unwrap();
        front.connect(VOICE, conduit.try_clone().unwrap(), May::default());
        let (settings, held) = (Settings::new("", ""), ModifiersState::empty());
        let mut shell = Shell { settings, front, apps, speech, open: None, held, wake: Arc::new(|| {}), failed: None };
        shell.speech.stop(VOICE);
        shell.ends_what_hears();
        thread::sleep(Duration::from_millis(100));
        assert!(!shell.speech.reap() && shell.front.can_hear());
        shutdown(&conduit, Shutdown::Both).unwrap();
        let from = Instant::now();
        while shell.speech.runs(VOICE) {
            assert!(from.elapsed() < SOON);
            shell.ends_what_hears();
            shell.speech.reap();
        }
    }

    /// A program of that name would be heard as what the user says.
    #[test]
    fn no_app_takes_the_place_of_what_hears() {
        assert!(named("voice").is_err() && named("voi\0ce").is_err() && named("speaker").is_err());
        assert_eq!(named("voices\0").unwrap(), "voices");
    }

    /// Whatever sizes are asked for, a window can have them, and is no smaller than its least.
    #[test]
    fn a_window_has_a_size() {
        for (size, least, has) in [
            ([1600, 1000], [800, 600], [[1600, 1000], [800, 600]]),
            ([0, 300], [0, 600], [[1, 600], [1, 600]]),
            ([u32::MAX, 1000], [0, u32::MAX], [[MOST, MOST], [1, MOST]]),
        ] {
            assert_eq!(Settings { size, least, ..Settings::new("", "") }.sizes(), has.map(LogicalSize::from));
        }
    }
}
