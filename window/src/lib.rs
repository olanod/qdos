//! The shell in a window of a desktop, for its apps to be used there: the views, the panels
//! and the GPU's work are the glasses' own (`qdos_shell`), and the mouse and the keyboard
//! stand for the gaze, the select and the keys. What it cannot do is told in
//! docs/how-it-works.md, "In a window".

mod apps;
mod front;
mod keys;
mod look;

use std::{error::Error, process::Command, time::Instant};

use qdos_shell::{Result, failed, gpu};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::ModifiersState,
    platform::wayland::WindowAttributesExtWayland,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::{Window, WindowId},
};

use apps::Apps;
use front::Front;

/// How many lines of text a notch of a wheel scrolls.
const NOTCH: f32 = 3.0;

/// How the desktop has the window.
pub struct Settings {
    pub title: String,
    /// The name of the program's `.desktop` file, without that ending: the desktop has the
    /// window's icon from there, and groups its windows by it.
    pub id: String,
    /// Its size as it opens, and the least it may have, in the desktop's own pixels.
    pub size: [u32; 2],
    pub least: [u32; 2],
}

impl Default for Settings {
    /// Of a size where a panel's text is easy to read, and the least still is.
    fn default() -> Settings {
        Settings { title: "qdos".into(), id: "qdos".into(), size: [1280, 800], least: [800, 600] }
    }
}

/// Runs `apps`, each a program and the name that is shown of it, and shows their views in a
/// window until it is closed, which ends them, or all have ended. Should one have crashed, the
/// window then says so, and this fails once it is closed.
pub fn run(settings: Settings, apps: impl IntoIterator<Item = (impl Into<String>, Command)>) -> Result<()> {
    let events = EventLoop::with_user_event().build()?;
    let views = events.create_proxy();
    // It fails once the window has gone, and with it what would look again.
    let wake = move || {
        let _ = views.send_event(());
    };
    let mut shell = Shell {
        front: Front::new(settings.size, wake.clone()),
        settings,
        apps: Apps::default(),
        open: None,
        held: ModifiersState::empty(),
        failed: None,
    };
    for (name, app) in apps {
        let name = name.into();
        shell.front.connect(&name, shell.apps.start(&name, app, wake.clone())?);
    }
    events.run_app(&mut shell)?;
    shell.failed.map_or(Ok(()), Err)
}

/// The shell, and its window once the desktop lets it open.
struct Shell {
    settings: Settings,
    front: Front,
    apps: Apps,
    open: Option<Open>,
    /// The modifiers held.
    held: ModifiersState,
    /// What went wrong, if anything did.
    failed: Option<Box<dyn Error>>,
}

/// The window. What draws into it goes before it does.
struct Open {
    gpu: gpu::window::Window,
    window: Window,
}

impl ApplicationHandler for Shell {
    fn resumed(&mut self, desktop: &ActiveEventLoop) {
        if self.open.is_none() {
            match Open::new(&self.settings, desktop) {
                Ok(open) => {
                    self.front.resize(open.window.inner_size().into());
                    self.open = Some(open);
                }
                Err(e) => self.fail(desktop, e),
            }
        }
    }

    fn window_event(&mut self, desktop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let (Some(open), front) = (&mut self.open, &mut self.front) else { return };
        match event {
            WindowEvent::CloseRequested => desktop.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = open.draw(front) {
                    self.fail(desktop, e);
                }
            }
            WindowEvent::Resized(size) => front.resize(size.into()),
            // Of a button let go of elsewhere nothing is told.
            WindowEvent::Focused(false) => front.release(),
            WindowEvent::ModifiersChanged(held) => self.held = held.state(),
            // Not one that was down as the window came to the front.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                let keys = keys::keys(&event.logical_key, event.text.as_deref(), self.held, event.repeat);
                keys.into_iter().for_each(|key| front.key(key));
            }
            WindowEvent::CursorMoved { position, .. } => front.point(Some(position.into())),
            WindowEvent::CursorLeft { .. } => front.point(None),
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => front.press(),
                (MouseButton::Right, ElementState::Pressed) => front.grab(),
                (MouseButton::Left | MouseButton::Right, ElementState::Released) => front.release(),
                _ => {}
            },
            WindowEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(_, up), .. } => front.wheel(-NOTCH * up),
            WindowEvent::MouseWheel { delta: MouseScrollDelta::PixelDelta(by), .. } => front.swipe(by.into()),
            _ => {}
        }
    }

    /// After whatever happened: closes the window once all apps ended, or says that one crashed;
    /// and asks for a frame if one is due, but of a window with no size.
    fn about_to_wait(&mut self, desktop: &ActiveEventLoop) {
        match self.apps.reap() {
            Some(Ok(())) => return desktop.exit(),
            Some(Err(e)) if self.failed.is_none() => {
                self.front.say(&e.to_string());
                self.failed = Some(e);
            }
            _ => {}
        }
        let Some(Open { window, .. }) = &self.open else { return };
        let size: [u32; 2] = window.inner_size().into();
        let due = self.front.due().filter(|_| !size.contains(&0));
        desktop.set_control_flow(match due {
            Some(at) if at <= Instant::now() => {
                window.request_redraw();
                ControlFlow::Wait
            }
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    /// While the desktop is still connected to, which the window goes from.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.open = None;
    }
}

impl Shell {
    fn fail(&mut self, desktop: &ActiveEventLoop, e: Box<dyn Error>) {
        self.failed = Some(e);
        desktop.exit();
    }
}

impl Open {
    fn new(Settings { title, id, size, least }: &Settings, desktop: &ActiveEventLoop) -> Result<Open> {
        let [size, least] = [size, least].map(|&size| LogicalSize::<u32>::from(size));
        let window = Window::default_attributes().with_title(title).with_inner_size(size).with_min_inner_size(least);
        // On X11 too.
        let window = window.with_name(id, id);
        let window = desktop.create_window(window).map_err(failed("opening a window"))?;
        let (display, handle) = (window.display_handle()?.as_raw(), window.window_handle()?.as_raw());
        let extensions = ash_window::enumerate_required_extensions(display).map_err(failed("no Vulkan for windows"))?;
        // SAFETY: the system's Vulkan loader; and the handles are the window's, which is
        // dropped once nothing draws into it.
        let gpu = unsafe {
            let entry = ash::Entry::load().map_err(failed("no Vulkan loader"))?;
            let surface = |entry: &_, instance: &_| ash_window::create_surface(entry, instance, display, handle, None);
            gpu::window::Window::open(entry, extensions, surface, &panels::ATLAS)?
        };
        eprintln!("GPU: {}", gpu.gpu_name());
        Ok(Open { gpu, window })
    }

    /// Draws what `front` shows.
    fn draw(&mut self, front: &mut Front) -> Result<()> {
        let size = self.window.inner_size().into();
        // Told of no frame that does not show, or the desktop would never ask for the next.
        front.frame(|scene| self.gpu.draw(size, scene, || self.window.pre_present_notify()))
    }
}
