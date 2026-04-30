use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use smithay::desktop::{Space, Window};
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as WlMode, Output, PhysicalProperties, Subpixel};
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::reexports::calloop::channel::{channel, Event as ChannelEvent};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::utils::SERIAL_COUNTER;
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::Transform;
use smithay::wayland::compositor::{self, CompositorState};
use smithay::wayland::dmabuf::DmabufState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::{self, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use tracing::info;

use super::handlers::ClientState;

use std::os::unix::fs::MetadataExt;

const SOCKET_NAME: &str = "wayland-0";
const DEFAULT_SOCKET_DIR: &str = "/run/qdos";

/// Where the embedded compositor's Wayland listening socket lives.
/// Production initrd uses the default `/run/qdos`; dev `winit-compositor`
/// builds override via `QDOS_COMPOSITOR_SOCKET_DIR` so they don't clash
/// with the host compositor's `/run/user/$UID/wayland-0`.
fn socket_dir() -> String {
    std::env::var("QDOS_COMPOSITOR_SOCKET_DIR")
        .unwrap_or_else(|_| DEFAULT_SOCKET_DIR.to_string())
}

/// Keyboard/pointer events forwarded from the system daemon into the
/// compositor event loop. The compositor injects them into its `Seat`
/// so they reach the focused Wayland client (e.g. planet-aipe).
pub enum InputCommand {
    Key { code: u16, pressed: bool },
    /// Resize the compositor output and framebuffer.
    Resize { width: u32, height: u32 },
}

/// Global handle so `ipc_bridge` can push events without plumbing a
/// sender through the UI. Set once when the compositor starts.
static INPUT_TX: OnceLock<smithay::reexports::calloop::channel::Sender<InputCommand>> =
    OnceLock::new();

/// Forward a key event to the compositor. No-op if the compositor
/// hasn't started yet.
pub fn forward_input(cmd: InputCommand) {
    if let Some(tx) = INPUT_TX.get() {
        let _ = tx.send(cmd);
    }
}

/// Find a DRM render node and return its dev_t for dmabuf feedback.
fn find_render_node() -> Option<u64> {
    for i in 128..136 {
        let path = format!("/dev/dri/renderD{i}");
        if let Ok(meta) = std::fs::metadata(&path) {
            return Some(meta.rdev());
        }
    }
    None
}

/// Shared frame buffer between compositor thread and Slint UI thread.
///
/// Double-buffered: the compositor writes BGRA→RGBA pixels into `back`,
/// Slint swaps `front`/`back` and displays `front`. The swap is just a
/// pointer exchange — no memcpy. Two buffers are enough because Slint
/// always replaces the previous viewport image when it sets a new one,
/// dropping its hold on the old front before the next compositor write.
pub struct FrameBuffer {
    pub front: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    pub back: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    pub width: u32,
    pub height: u32,
    /// Set by the compositor after a buffer copy; cleared by Slint after swap.
    pub dirty: bool,
    /// Set by `commit` when a client buffer attaches; cleared after the
    /// event-loop callback reads the surface.
    pub needs_read: bool,
    /// Number of frames committed by the client.
    pub frame_count: u32,
}

impl FrameBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        FrameBuffer {
            front: slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height),
            back: slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height),
            width,
            height,
            dirty: false,
            needs_read: false,
            frame_count: 0,
        }
    }
}

/// Calloop shared state.
pub struct CalloopData {
    pub state: WaylandState,
    pub display_handle: DisplayHandle,
    pub frame_buffer: Arc<Mutex<FrameBuffer>>,
}

/// Wayland protocol state — headless, no DRM.
pub struct WaylandState {
    pub start_time: Instant,
    pub display_handle: DisplayHandle,
    pub space: Space<Window>,
    #[allow(dead_code)]
    pub loop_signal: smithay::reexports::calloop::LoopSignal,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub _output_manager_state: smithay::wayland::output::OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub data_device_state: DataDeviceState,
    pub dmabuf_state: DmabufState,
    #[allow(dead_code)]
    pub seat: Seat<Self>,

    pub output_mode: Option<WlMode>,

    /// Shared with the event-loop callback and the Slint thread.
    /// `commit` sets `needs_read` here so the surface read only runs when
    /// a new client buffer arrived.
    pub frame_buffer: Arc<Mutex<FrameBuffer>>,
}

/// Start result — socket path + shared frame buffer handle.
pub struct CompositorHandle {
    pub socket: String,
    pub frame_buffer: Arc<Mutex<FrameBuffer>>,
}

/// Start the Wayland compositor on a dedicated thread.
pub fn start(width: u32, height: u32) -> Result<CompositorHandle, Box<dyn std::error::Error + Send + Sync>> {
    let dir = socket_dir();
    let socket_path = format!("{dir}/{SOCKET_NAME}");
    let socket_path_clone = socket_path.clone();
    let frame_buffer = Arc::new(Mutex::new(FrameBuffer::new(width, height)));
    let fb_clone = frame_buffer.clone();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    std::thread::Builder::new()
        .name("compositor".into())
        .spawn(move || {
            if let Err(e) = run(width, height, &socket_path_clone, fb_clone, &ready_tx) {
                let _ = ready_tx.send(Err(format!("{e}")));
            }
        })
        .map_err(|e| format!("spawn compositor thread: {e}"))?;

    ready_rx
        .recv()
        .map_err(|_| "compositor thread died")?
        .map_err(|e| e)?;

    Ok(CompositorHandle {
        socket: socket_path,
        frame_buffer,
    })
}

fn run(
    width: u32,
    height: u32,
    socket_path: &str,
    frame_buffer: Arc<Mutex<FrameBuffer>>,
    ready_tx: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    let display: Display<WaylandState> = Display::new()?;
    let dh = display.handle();

    let compositor_state = CompositorState::new::<WaylandState>(&dh);
    let xdg_shell_state = XdgShellState::new::<WaylandState>(&dh);
    let shm_state = ShmState::new::<WaylandState>(&dh, vec![]);
    let output_manager_state =
        smithay::wayland::output::OutputManagerState::new_with_xdg_output::<WaylandState>(&dh);
    let mut seat_state = SeatState::new();
    let data_device_state = DataDeviceState::new::<WaylandState>(&dh);

    // Advertise linux-dmabuf with render node so EGL clients can initialize.
    // Skipped when QDOS_NO_DMABUF=1 — our DmabufHandler currently stubs the
    // import (see compositor::handlers), so any client that takes the
    // dmabuf path commits buffers we never read. Forcing the advertise off
    // makes wgpu/Bevy fall back to wl_shm, which `read_surfaces_to_framebuffer`
    // does handle. Set it for `just dev` on host hardware where a render
    // node exists; production qemu has no /dev/dri/renderD* so this is a
    // no-op there.
    let mut dmabuf_state = DmabufState::new();
    let no_dmabuf = std::env::var_os("QDOS_NO_DMABUF").is_some();
    if no_dmabuf {
        info!("DMA-BUF: disabled via QDOS_NO_DMABUF — clients will use shm");
    } else if let Some(render_node) = find_render_node() {
        let dmabuf_formats = [Fourcc::Argb8888, Fourcc::Xrgb8888].into_iter().map(|code| {
            smithay::backend::allocator::Format { code, modifier: Modifier::Linear }
        });
        let feedback = smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(render_node, dmabuf_formats)
            .build()
            .expect("dmabuf feedback");
        let _dmabuf_global = dmabuf_state
            .create_global_with_default_feedback::<WaylandState>(&dh, &feedback);
        info!("DMA-BUF: advertising render node (dev {})", render_node);
    } else {
        info!("DMA-BUF: no render node found, EGL clients may fail");
    }

    let mut seat: Seat<WaylandState> = seat_state.new_wl_seat(&dh, "qdos");
    let xkb = smithay::input::keyboard::XkbConfig {
        layout: "us",
        variant: "colemak_dh",
        ..Default::default()
    };
    seat.add_keyboard(xkb, 200, 25)?;
    seat.add_pointer();

    let wl_output = Output::new(
        "slint".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "qdos".into(),
            model: "system-ui".into(),
        },
    );
    let wl_mode = WlMode {
        size: (width as i32, height as i32).into(),
        refresh: 60_000,
    };
    let _global = wl_output.create_global::<WaylandState>(&dh);
    wl_output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    wl_output.set_preferred(wl_mode);

    let mut space = Space::default();
    space.map_output(&wl_output, (0, 0));

    if let Some(parent) = std::path::Path::new(socket_path).parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let _ = std::fs::remove_file(socket_path);

    let listening_socket = ListeningSocketSource::with_name(socket_path)?;
    loop_handle.insert_source(listening_socket, |client_stream, _, data| {
        data.display_handle
            .insert_client(client_stream, Arc::new(ClientState::default()))
            .unwrap();
        info!("Wayland client connected");
    })?;

    // Input channel: daemon → compositor.
    let (input_tx, input_rx) = channel::<InputCommand>();
    let _ = INPUT_TX.set(input_tx);
    loop_handle.insert_source(input_rx, |event, _, data| {
        let ChannelEvent::Msg(cmd) = event else { return };
        match cmd {
            InputCommand::Key { code, pressed } => {
                let Some(keyboard) = data.state.seat.get_keyboard() else { return };
                let state = if pressed {
                    smithay::backend::input::KeyState::Pressed
                } else {
                    smithay::backend::input::KeyState::Released
                };
                let serial = SERIAL_COUNTER.next_serial();
                let time = data.state.start_time.elapsed().as_millis() as u32;
                let keycode = Keycode::new(code as u32 + 8);
                keyboard.input::<(), _>(
                    &mut data.state,
                    keycode,
                    state,
                    serial,
                    time,
                    |_, _, _| FilterResult::Forward,
                );
            }
            InputCommand::Resize { width, height } => {
                let new_mode = WlMode {
                    size: (width as i32, height as i32).into(),
                    refresh: 60_000,
                };
                // Update the output's advertised mode.
                if let Some(output) = data.state.space.outputs().next().cloned() {
                    output.change_current_state(
                        Some(new_mode),
                        None,
                        None,
                        None,
                    );
                    output.set_preferred(new_mode);
                }
                data.state.output_mode = Some(new_mode);
                // Resize the shared framebuffer (re-allocate both buffers).
                let mut fb = data.frame_buffer.lock().unwrap();
                fb.front = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height);
                fb.back = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height);
                fb.width = width;
                fb.height = height;
                fb.dirty = true;
                tracing::info!("compositor: resized to {width}x{height}");
            }
        }
    })?;

    loop_handle.insert_source(
        Generic::new(display, Interest::READ, Mode::Level),
        |_, display, data| {
            unsafe {
                display
                    .get_mut()
                    .dispatch_clients(&mut data.state)
                    .unwrap();
            }
            Ok(PostAction::Continue)
        },
    )?;

    let loop_signal = event_loop.get_signal();

    let state = WaylandState {
        start_time: Instant::now(),
        display_handle: dh.clone(),
        space,
        loop_signal,
        compositor_state,
        xdg_shell_state,
        shm_state,
        _output_manager_state: output_manager_state,
        seat_state,
        data_device_state,
        dmabuf_state,
        seat,
        output_mode: Some(wl_mode),
        frame_buffer: frame_buffer.clone(),
    };

    let mut data = CalloopData {
        state,
        display_handle: dh,
        frame_buffer,
    };

    // ~60 fps presentation cadence. Frame callbacks are gated by a calloop
    // timer so the client (e.g. software-rendered Bevy) renders at ~60 Hz
    // instead of flat-out. The previous code passed `Duration::ZERO` as the
    // throttle hint and called `send_frame` on every event-loop wake-up,
    // which drove an unthrottled render loop.
    const FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(16_666);
    loop_handle.insert_source(Timer::from_duration(FRAME_INTERVAL), |_, _, data| {
        if let Some(output) = data.state.space.outputs().next().cloned() {
            let elapsed = data.state.start_time.elapsed();
            data.state.space.elements().for_each(|window| {
                window.send_frame(
                    &output,
                    elapsed,
                    Some(FRAME_INTERVAL),
                    |_, _| Some(output.clone()),
                );
            });
            let _ = data.display_handle.flush_clients();
        }
        TimeoutAction::ToDuration(FRAME_INTERVAL)
    })?;

    info!("Wayland compositor ready: {socket_path}");
    let _ = ready_tx.send(Ok(()));

    event_loop.run(None, &mut data, move |data| {
        // Only re-read surfaces when a client actually committed a new buffer.
        let needs_read = {
            let mut fb = data.frame_buffer.lock().unwrap();
            let v = fb.needs_read;
            fb.needs_read = false;
            v
        };
        if needs_read {
            read_surfaces_to_framebuffer(&data.state.space, &data.frame_buffer);
        }
        data.state.space.refresh();
        let _ = data.display_handle.flush_clients();
    })?;

    Ok(())
}

/// Read the topmost client surface's shm buffer into the shared frame buffer.
fn read_surfaces_to_framebuffer(space: &Space<Window>, fb: &Arc<Mutex<FrameBuffer>>) {
    use smithay::wayland::compositor::BufferAssignment;

    let Some(window) = space.elements().last() else {
        return;
    };
    let surface = window.toplevel().unwrap().wl_surface().clone();

    compositor::with_states(&surface, |states| {
        let mut guard = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        let attrs = guard.current();
        let Some(BufferAssignment::NewBuffer(ref buffer)) = attrs.buffer else {
            return;
        };

        let _ = shm::with_buffer_contents(buffer, |ptr, len, data| {
            let src = unsafe { std::slice::from_raw_parts(ptr, len) };
            let mut fb = fb.lock().unwrap();
            let src_stride = data.stride as usize;
            let fb_width = fb.width;
            let fb_height = fb.height;
            let dst_stride = (fb_width * 4) as usize;
            let h = fb_height.min(data.height as u32) as usize;
            let w = fb_width.min((data.stride / 4) as u32) as usize;
            let format = data.format;
            let dst = fb.back.make_mut_bytes();

            for y in 0..h {
                let src_off = y * src_stride;
                let dst_off = y * dst_stride;
                if src_off + w * 4 > src.len() || dst_off + w * 4 > dst.len() {
                    break;
                }
                let src_row = &src[src_off..src_off + w * 4];
                let dst_row = &mut dst[dst_off..dst_off + w * 4];

                match format {
                    wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888 => {
                        // BGRA → RGBA
                        for x in 0..w {
                            let si = x * 4;
                            dst_row[si] = src_row[si + 2];     // R
                            dst_row[si + 1] = src_row[si + 1]; // G
                            dst_row[si + 2] = src_row[si];     // B
                            dst_row[si + 3] = 255;              // A
                        }
                    }
                    _ => {
                        dst_row[..w * 4].copy_from_slice(&src_row[..w * 4]);
                    }
                }
            }
            fb.dirty = true;
            fb.frame_count += 1;
        })
        .ok();
    });
}
