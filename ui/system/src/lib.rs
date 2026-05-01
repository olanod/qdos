#[cfg(feature = "compositor")]
mod compositor;
mod ipc_bridge;
mod paper;
#[cfg(feature = "test-client")]
pub mod test_client;

slint::include_modules!();
use slint::Model;

/// Screen state constants matching system-ui.slint.
mod screen {
    pub const WELCOME: i32 = 0;
    pub const MAIN: i32 = 2;
    pub const OVERLAY: i32 = 3;
    pub const ERROR: i32 = 4;
    pub const INSTALLER: i32 = 5;
}

/// Try to transition into the main UI: only proceeds if the user has clicked
/// Start AND the main UI has produced its first frame.
fn try_enter_main(ui: &SystemUi) {
    if ui.get_start_requested() && ui.get_main_ready()
        && ui.get_storage_ready() && ui.get_screen() == screen::WELCOME
    {
        tracing::info!("ui-system: entering main screen");
        ui.set_screen(screen::MAIN);
        // Move focus to the Main screen's FocusScope so subsequent
        // keys/pointer events flow to the embedded compositor.
        #[cfg(feature = "compositor")]
        ui.invoke_focus_main();
    }
}

/// Map a Slint key text to a Linux evdev keycode. Returns None for keys
/// we don't (yet) translate. Used in dev (`just dev`) to feed Slint
/// `WindowEvent::KeyPressed` text into the embedded smithay seat;
/// production hardware delivers raw evdev codes via the system daemon.
#[cfg(feature = "compositor")]
fn forward_key_text(text: &slint::SharedString, pressed: bool) {
    let Some(code) = key_text_to_evdev(text.as_str()) else { return };
    compositor::forward_input(compositor::InputCommand::Key { code, pressed });
}

#[cfg(feature = "compositor")]
fn key_text_to_evdev(text: &str) -> Option<u16> {
    // Linux input-event-codes (subset).
    // <linux/input-event-codes.h>
    let c = text.chars().next()?;
    Some(match c {
        // Slint special keys (private-use unicode).
        '\u{0008}' => 14,       // KEY_BACKSPACE
        '\u{0009}' => 15,       // KEY_TAB
        '\u{000a}' => 28,       // KEY_ENTER (Slint's "Return")
        '\u{001b}' => 1,        // KEY_ESC
        '\u{007f}' => 111,      // KEY_DELETE
        '\u{0010}' | '\u{0015}' => 42, // KEY_LEFTSHIFT / KEY_RIGHTSHIFT (left for both)
        '\u{0011}' => 29,       // KEY_LEFTCTRL
        '\u{0016}' => 97,       // KEY_RIGHTCTRL
        '\u{0012}' => 56,       // KEY_LEFTALT
        '\u{0013}' => 100,      // KEY_RIGHTALT
        '\u{0017}' => 125,      // KEY_LEFTMETA
        '\u{0018}' => 126,      // KEY_RIGHTMETA
        '\u{0014}' => 58,       // KEY_CAPSLOCK
        '\u{0020}' => 57,       // KEY_SPACE
        '\u{F700}' => 103,      // KEY_UP
        '\u{F701}' => 108,      // KEY_DOWN
        '\u{F702}' => 105,      // KEY_LEFT
        '\u{F703}' => 106,      // KEY_RIGHT
        '\u{F727}' => 110,      // KEY_INSERT
        '\u{F729}' => 102,      // KEY_HOME
        '\u{F72B}' => 107,      // KEY_END
        '\u{F72C}' => 104,      // KEY_PAGEUP
        '\u{F72D}' => 109,      // KEY_PAGEDOWN
        // ASCII letters & digits — note evdev rows differ from QWERTY
        // ordering, but xkb (configured `colemak_dh` in our seat) maps
        // these correctly downstream as long as we feed the right code.
        'a' | 'A' => 30, 'b' | 'B' => 48, 'c' | 'C' => 46, 'd' | 'D' => 32,
        'e' | 'E' => 18, 'f' | 'F' => 33, 'g' | 'G' => 34, 'h' | 'H' => 35,
        'i' | 'I' => 23, 'j' | 'J' => 36, 'k' | 'K' => 37, 'l' | 'L' => 38,
        'm' | 'M' => 50, 'n' | 'N' => 49, 'o' | 'O' => 24, 'p' | 'P' => 25,
        'q' | 'Q' => 16, 'r' | 'R' => 19, 's' | 'S' => 31, 't' | 'T' => 20,
        'u' | 'U' => 22, 'v' | 'V' => 47, 'w' | 'W' => 17, 'x' | 'X' => 45,
        'y' | 'Y' => 21, 'z' | 'Z' => 44,
        '1' | '!' => 2,  '2' | '@' => 3,  '3' | '#' => 4,  '4' | '$' => 5,
        '5' | '%' => 6,  '6' | '^' => 7,  '7' | '&' => 8,  '8' | '*' => 9,
        '9' | '(' => 10, '0' | ')' => 11,
        '-' | '_' => 12, '=' | '+' => 13,
        '[' | '{' => 26, ']' | '}' => 27,
        '\\' | '|' => 43,
        ';' | ':' => 39, '\'' | '"' => 40,
        ',' | '<' => 51, '.' | '>' => 52, '/' | '?' => 53,
        '`' | '~' => 41,
        _ => return None,
    })
}

/// Embed and register fonts so fontconfig/system fonts are not needed.
fn register_fonts() {
    static DEJAVU_SANS: &[u8] = include_bytes!("../assets/DejaVuSans.ttf");
    slint::fontique_07::shared_collection()
        .register_fonts(DEJAVU_SANS.to_vec().into(), None);
}

/// Launch the main UI as a Wayland client of the embedded compositor.
#[cfg(feature = "compositor")]
fn launch_main_ui(socket: &str, ui_handle: slint::Weak<SystemUi>) {
    let socket = socket.to_string();
    std::thread::Builder::new()
        .name("main-ui".into())
        .spawn(move || {
            #[cfg(feature = "test-client")]
            {
                // The test-client runs in-process; its WAYLAND_DISPLAY
                // is read from the environment, so set it on this
                // thread only via the per-thread approach is not
                // possible — keep the existing global set here, since
                // test-client builds aren't shipped alongside winit.
                unsafe {
                    std::env::set_var("WAYLAND_DISPLAY", &socket);
                    std::env::set_var(
                        "XDG_RUNTIME_DIR",
                        std::path::Path::new(&socket)
                            .parent()
                            .and_then(|p| p.to_str())
                            .unwrap_or("/run/qdos"),
                    );
                }
                tracing::info!("Starting test client on {socket}");
                test_client::run_test_client();
                return;
            }

            #[cfg(not(feature = "test-client"))]
            {
                use std::process::Command;
                // Production: /bin/planet-aipe (initrd OCI bundle).
                // Dev (winit-compositor): set QDOS_PLANET_AIPE_BIN to a
                // built binary, e.g. target/release/planet-aipe.
                let bin = std::env::var("QDOS_PLANET_AIPE_BIN")
                    .unwrap_or_else(|_| "/bin/planet-aipe".to_string());
                let xdg = std::path::Path::new(&socket)
                    .parent()
                    .and_then(|p| p.to_str())
                    .unwrap_or("/run/qdos")
                    .to_string();
                let mut cmd = Command::new(&bin);
                cmd.env("WAYLAND_DISPLAY", &socket)
                    .env("XDG_RUNTIME_DIR", &xdg)
                    // Bevy's asset root reads CARGO_MANIFEST_DIR before
                    // falling back to the binary dir. When ui-system was
                    // launched by `cargo run`, that var points at
                    // ui/system/, which would then poison planet-aipe's
                    // asset lookup. Strip it; production isn't run via
                    // cargo so the var is absent there anyway.
                    .env_remove("CARGO_MANIFEST_DIR");
                // Optional override for the spawned binary's CWD
                // (`just dev` sets this so Bevy resolves `assets/`
                // correctly in a workspace checkout).
                if let Ok(cwd) = std::env::var("QDOS_PLANET_AIPE_CWD") {
                    cmd.current_dir(cwd);
                }
                let result = cmd.spawn();

                match result {
                    Ok(mut child) => {
                        tracing::info!("Launched planet-aipe (pid {})", child.id());
                        match child.wait() {
                            Ok(status) if status.success() => {
                                tracing::info!("planet-aipe exited cleanly");
                            }
                            Ok(status) => {
                                let msg = format!("planet-aipe exited: {status}");
                                tracing::warn!("{msg}");
                                show_error(&ui_handle, &msg);
                            }
                            Err(e) => {
                                let msg = format!("waiting for planet-aipe: {e}");
                                tracing::warn!("{msg}");
                                show_error(&ui_handle, &msg);
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("failed to launch {bin}: {e}");
                        tracing::warn!("{msg}");
                        show_error(&ui_handle, &msg);
                    }
                }
            }
        })
        .ok();
}

/// Transition to the error screen from any thread.
#[cfg(feature = "compositor")]
fn show_error(ui_handle: &slint::Weak<SystemUi>, msg: &str) {
    let msg = msg.to_string();
    let handle = ui_handle.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = handle.upgrade() {
            ui.set_error_message(msg.into());
            ui.set_screen(screen::ERROR);
        }
    });
}

pub fn run() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .init();
    tracing::info!("ui-system starting");
    register_fonts();

    let ui = SystemUi::new()?;

    let texture = paper::generate(1920, 1080, 42);
    ui.set_paper_texture(texture);

    // Start IPC bridge to system daemon
    let ipc_cmd_tx = ipc_bridge::start(ui.as_weak());

    // Local uptime counter — smooth 1s ticks, no daemon dependency.
    let ui_uptime = ui.as_weak();
    let boot = std::time::Instant::now();
    let uptime_timer = slint::Timer::default();
    uptime_timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), move || {
        if let Some(ui) = ui_uptime.upgrade() {
            ui.set_uptime_secs(boot.elapsed().as_secs() as i32);
        }
    });
    std::mem::forget(uptime_timer);

    // Overlay close: return to main screen.
    let ui_close = ui.as_weak();
    ui.on_overlay_close(move || {
        if let Some(ui) = ui_close.upgrade() {
            ui.set_screen(screen::MAIN);
        }
    });

    // Overlay power actions: publish to the daemon.
    let tx_shutdown = ipc_cmd_tx.clone();
    ui.on_overlay_shutdown(move || {
        let _ = tx_shutdown.send(ipc_bridge::Cmd::Shutdown);
    });
    let tx_reboot = ipc_cmd_tx.clone();
    ui.on_overlay_reboot(move || {
        let _ = tx_reboot.send(ipc_bridge::Cmd::Reboot);
    });

    // Stop selected aipe (q on a selected aipe row).
    let tx_stop = ipc_cmd_tx.clone();
    ui.on_overlay_stop_aipe(move |id| {
        tracing::info!("overlay: stop aipe {id}");
        let _ = tx_stop.send(ipc_bridge::Cmd::StopAipe(id as u32));
    });

    let tx_log_level = ipc_cmd_tx.clone();
    ui.on_overlay_set_log_level(move |level| {
        let _ = tx_log_level.send(ipc_bridge::Cmd::SetLogLevel(level));
    });

    let tx_filter_logs = ipc_cmd_tx.clone();
    ui.on_overlay_refresh_logs(move |verbosity, target| {
        let _ = tx_filter_logs.send(ipc_bridge::Cmd::FilterLogs {
            verbosity,
            target: target.to_string(),
        });
    });

    // Installer callbacks.
    let tx_install = ipc_cmd_tx.clone();
    let ui_install = ui.as_weak();
    ui.on_install_confirm(move || {
        let Some(ui) = ui_install.upgrade() else { return };
        let disks = ui.get_install_disks();
        let sel = ui.get_install_selected_disk() as usize;
        let device = disks.row_data(sel)
            .map(|d| d.device.to_string())
            .unwrap_or_default();
        let _ = tx_install.send(ipc_bridge::Cmd::InstallRun { device });
    });
    let tx_install_done = ipc_cmd_tx.clone();
    ui.on_install_done(move || {
        let _ = tx_install_done.send(ipc_bridge::Cmd::InstallDone);
    });

    // Start callback — user pressed Enter on the Welcome screen
    let ui_start = ui.as_weak();
    ui.on_start(move || {
        let Some(ui) = ui_start.upgrade() else { return };
        ui.set_start_requested(true);
        try_enter_main(&ui);
    });

    // Command bar text editing.
    let ui_typed = ui.as_weak();
    ui.on_cmd_typed(move |text| {
        let Some(ui) = ui_typed.upgrade() else { return };
        let mut s = ui.get_cmd_input_text().to_string();
        s.push_str(text.as_str());
        ui.set_cmd_input_text(s.into());
    });
    let ui_back = ui.as_weak();
    ui.on_cmd_backspace(move || {
        let Some(ui) = ui_back.upgrade() else { return };
        let mut s = ui.get_cmd_input_text().to_string();
        s.pop();
        ui.set_cmd_input_text(s.into());
    });
    let ui_dismiss = ui.as_weak();
    ui.on_cmd_dismiss(move || {
        let Some(ui) = ui_dismiss.upgrade() else { return };
        ui.set_cmd_input_active(false);
        ui.set_cmd_input_text("".into());
        // Hand focus back to the Main FocusScope so kbd events
        // resume flowing into the embedded compositor.
        #[cfg(feature = "compositor")]
        ui.invoke_focus_main();
    });
    // Stage 3+ will wire suggestions / accept / select-prev /
    // select-next; today they are no-ops.
    ui.on_cmd_submit(|| {});
    ui.on_cmd_select_prev(|| {});
    ui.on_cmd_select_next(|| {});

    // Resize the embedded compositor when the Slint window is
    // resized by the host. We ignore the Slint callback's logical
    // pixel arguments and query the window's PHYSICAL size — on
    // HiDPI hosts the logical pixels would have the framebuffer
    // rendered at a fraction of the screen resolution, then Slint
    // upscaled the image, producing blur.
    #[cfg(feature = "compositor")]
    {
        let ui_resize = ui.as_weak();
        ui.on_window_resized(move |_, _| {
            let Some(ui) = ui_resize.upgrade() else { return };
            let size = ui.window().size();
            if size.width == 0 || size.height == 0 {
                return;
            }
            compositor::forward_input(compositor::InputCommand::Resize {
                width: size.width,
                height: size.height,
            });
        });
    }

    // Main-screen input forwarding — Slint window events → embedded
    // compositor seat. Used in dev (`just dev`) where Slint owns the
    // host window's focus; production hardware feeds the compositor
    // through the system daemon's input manager via the broker, so
    // these callbacks are wired but rarely fire.
    #[cfg(feature = "compositor")]
    {
        ui.on_main_key_pressed(move |text| {
            forward_key_text(&text, true);
        });
        ui.on_main_key_released(move |text| {
            forward_key_text(&text, false);
        });
        ui.on_main_pointer_moved(move |x, y| {
            compositor::forward_input(compositor::InputCommand::PointerMotion {
                x: x as f64,
                y: y as f64,
            });
        });
        ui.on_main_pointer_pressed(move |x, y| {
            compositor::forward_input(compositor::InputCommand::PointerMotion {
                x: x as f64,
                y: y as f64,
            });
            compositor::forward_input(compositor::InputCommand::PointerButton {
                button: 0x110, // BTN_LEFT
                pressed: true,
            });
        });
        ui.on_main_pointer_released(move |x, y| {
            compositor::forward_input(compositor::InputCommand::PointerMotion {
                x: x as f64,
                y: y as f64,
            });
            compositor::forward_input(compositor::InputCommand::PointerButton {
                button: 0x110,
                pressed: false,
            });
        });
    }

    #[cfg(feature = "compositor")]
    {
        // Start compositor after the first frame, when the window size is known.
        let ui_handle = ui.as_weak();
        let init_timer = slint::Timer::default();
        init_timer.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(0), move || {
            let Some(ui) = ui_handle.upgrade() else { return };
            // Slint reports 0x0 before the window is mapped (especially
            // under winit). Fall back to a sensible default; an
            // InputCommand::Resize will update once the actual size
            // is known.
            let mut width = ui.window().size().width;
            let mut height = ui.window().size().height;
            if width == 0 || height == 0 {
                width = 1280;
                height = 720;
            }
            tracing::info!("Starting compositor at {width}x{height}");

            let ui_handle = ui.as_weak();
            std::thread::Builder::new()
                .name("compositor-init".into())
                .spawn(move || {
                    let result = compositor::start(width, height);
                    let ui_handle2 = ui_handle.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_handle2.upgrade() {
                            match result {
                                Ok(handle) => {
                                    tracing::info!("Compositor ready: {}", handle.socket);

                                    // Stay on Welcome screen — main UI loads in the background.
                                    let socket = handle.socket.clone();
                                    let ui_launch = ui.as_weak();

                                    // Restart callback — re-launches planet-aipe from the error screen.
                                    let socket_restart = socket.clone();
                                    let ui_restart = ui.as_weak();
                                    ui.on_restart(move || {
                                        if let Some(ui) = ui_restart.upgrade() {
                                            ui.set_main_ready(false);
                                            ui.set_error_message(Default::default());
                                            ui.set_screen(screen::MAIN);
                                        }
                                        launch_main_ui(&socket_restart, ui_restart.clone());
                                    });

                                    launch_main_ui(&socket, ui_launch);

                                    let fb = handle.frame_buffer;
                                    let ui_weak = ui.as_weak();
                                    let timer = slint::Timer::default();
                                    timer.start(
                                        slint::TimerMode::Repeated,
                                        std::time::Duration::from_millis(16),
                                        move || {
                                            let Some(ui) = ui_weak.upgrade() else { return };
                                            // While the overlay is open, don't update the
                                            // viewport — the frozen snapshot is shown instead.
                                            if ui.get_screen() == screen::OVERLAY {
                                                return;
                                            }
                                            let mut fb = fb.lock().unwrap();
                                            if !fb.dirty {
                                                return;
                                            }
                                            fb.dirty = false;
                                            // Swap the pointer-sized handles. The old front
                                            // (which Slint may still hold a clone of via the
                                            // viewport property) becomes the new back; the
                                            // freshly written back becomes the front.
                                            let fb = &mut *fb;
                                            std::mem::swap(&mut fb.front, &mut fb.back);
                                            let front = fb.front.clone();
                                            ui.set_viewport(slint::Image::from_rgba8(front));

                                            if !ui.get_main_ready() {
                                                tracing::info!("compositor: first frame ready");
                                                ui.set_main_ready(true);
                                                try_enter_main(&ui);
                                            }
                                        },
                                    );
                                    std::mem::forget(timer);
                                }
                                Err(e) => {
                                    tracing::warn!("Compositor failed: {e}");
                                    ui.set_error_message(format!("compositor error: {e}").into());
                                    ui.set_screen(screen::ERROR);
                                }
                            }
                        }
                    });
                })
                .ok();
        });
        std::mem::forget(init_timer);
    }

    ui.run()
}
