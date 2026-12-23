//! The shell in a window of a desktop, for its apps to be used there: the views, the panels
//! and the GPU's work are the glasses' own (`qdos_shell`), and the mouse and the keyboard
//! stand for the gaze, the select and the keys. It is not finished: no text is composed, as
//! for Chinese, nothing is copied, a drag selects or slides nothing, and an app is told
//! nothing of the system.

mod front;
mod host;
mod keys;
mod look;

use std::{error::Error, mem, process::Command};

use qdos_shell::{Result, failed, gpu};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalSize},
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::ModifiersState,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::{Window, WindowId},
};

use front::Front;

/// The window's size as it opens, and the least, where a panel's text is still easy to read.
const SIZE: LogicalSize<u32> = LogicalSize::new(1280, 800);
const LEAST: LogicalSize<u32> = LogicalSize::new(800, 600);
/// How many lines of text a notch of a wheel scrolls.
const NOTCH: f32 = 3.0;

/// Runs `apps`, and shows their views in a window until it is closed, which ends them.
pub fn run(apps: Vec<Command>) -> Result<()> {
    let mut desktop = Desktop { apps, shown: None, held: ModifiersState::empty(), failed: None };
    EventLoop::new()?.run_app(&mut desktop)?;
    desktop.failed.map_or(Ok(()), Err)
}

/// The apps to start and, once the desktop lets it open, the window that shows them.
struct Desktop {
    apps: Vec<Command>,
    shown: Option<Shown>,
    /// The modifiers held.
    held: ModifiersState,
    /// What ended it, if not the user.
    failed: Option<Box<dyn Error>>,
}

/// The window. What draws into it goes before it does.
struct Shown {
    front: Front,
    gpu: gpu::window::Window,
    window: Window,
}

impl ApplicationHandler for Desktop {
    fn resumed(&mut self, desktop: &ActiveEventLoop) {
        if self.shown.is_none() {
            match Shown::open(desktop, mem::take(&mut self.apps)) {
                Ok(shown) => self.shown = Some(shown),
                Err(e) => self.fail(desktop, e),
            }
        }
    }

    fn window_event(&mut self, desktop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(Shown { front, window, .. }) = &mut self.shown else { return };
        match event {
            WindowEvent::CloseRequested => desktop.exit(),
            WindowEvent::RedrawRequested => {
                if let Some(Err(e)) = self.shown.as_mut().map(Shown::draw) {
                    self.fail(desktop, e);
                }
            }
            WindowEvent::Resized(size) => {
                front.resize(size.into());
                window.request_redraw();
            }
            WindowEvent::ModifiersChanged(held) => self.held = held.state(),
            // Not one that was down as the window came to the front.
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                let keys = keys::keys(&event.logical_key, event.text.as_deref(), self.held, event.repeat);
                keys.into_iter().for_each(|key| front.key(key));
            }
            WindowEvent::CursorMoved { position, .. } => front.point(Some(position.into())),
            WindowEvent::CursorLeft { .. } => front.point(None),
            WindowEvent::MouseInput { state: ElementState::Released, .. } => front.release(),
            WindowEvent::MouseInput { button: MouseButton::Left, .. } => front.press(false),
            WindowEvent::MouseInput { button: MouseButton::Right, .. } => front.press(true),
            WindowEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(_, down), .. } => {
                front.swipe([0.0, front.lines(NOTCH * down)]);
            }
            WindowEvent::MouseWheel { delta: MouseScrollDelta::PixelDelta(by), .. } => front.swipe(by.into()),
            _ => {}
        }
    }

    /// While the desktop is still connected to, which the window goes from.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shown = None;
    }
}

impl Desktop {
    fn fail(&mut self, desktop: &ActiveEventLoop, e: Box<dyn Error>) {
        self.failed = Some(e);
        desktop.exit();
    }
}

impl Shown {
    fn open(desktop: &ActiveEventLoop, apps: Vec<Command>) -> Result<Shown> {
        let window = Window::default_attributes().with_title("qdos").with_inner_size(SIZE).with_min_inner_size(LEAST);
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
        let front = Front::new(apps, window.inner_size().into())?;
        window.request_redraw();
        Ok(Shown { front, gpu, window })
    }

    /// Draws a frame, and asks for the next, but of a window that has no size.
    fn draw(&mut self) -> Result<()> {
        let PhysicalSize { width, height } = self.window.inner_size();
        let size = [width, height];
        if size.contains(&0) {
            return Ok(());
        }
        // Told of no frame that does not show, or the desktop would never ask for the next.
        self.front.frame(|scene| self.gpu.draw(size, scene, || self.window.pre_present_notify()))?;
        self.window.request_redraw();
        Ok(())
    }
}
