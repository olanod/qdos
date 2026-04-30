use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::backend::egl::context::{GlAttributes, PixelFormatRequirements};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, ExportMem, Frame, ImportDma, Offscreen, Renderer, Texture};
use smithay::utils::{Buffer as BufferCoord, Physical, Rectangle, Size};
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
use smithay::wayland::dmabuf::{DmabufState, get_dmabuf};
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::{self, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use tracing::{info, warn};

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
    PointerMotion { x: f64, y: f64 },
    PointerButton { button: u32, pressed: bool },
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

/// Find a DRM render node — returns (path, dev_t).
fn find_render_node() -> Option<(String, u64)> {
    for i in 128..136 {
        let path = format!("/dev/dri/renderD{i}");
        if let Ok(meta) = std::fs::metadata(&path) {
            return Some((path, meta.rdev()));
        }
    }
    None
}

/// Set up a GBM-backed EGL display + GlesRenderer.
///
/// We open the render node as a regular fd, wrap it in a `gbm::Device`
/// (which implements smithay's `EGLNativeDisplay` for the GBM platform
/// path), and use that for `EGLDisplay::new`. GBM advertises configs
/// with `WINDOW_BIT` surface type, so `choose_config` finds matching
/// pixel formats and we can request OpenGL ES 3.0 explicitly. The
/// previously-tried surfaceless / EGLDevice paths fall back to GLES
/// 2.0 in smithay's configless context creation, and Mesa's GLES 2
/// rejects RGBA8 as an FBO color attachment, so the off-screen target
/// bind fails ("FBO incomplete: color attachment incomplete").
fn init_dmabuf_renderer(render_node_path: &str) -> Option<GlesRenderer> {
    let file = match std::fs::OpenOptions::new()
        .read(true).write(true)
        .open(render_node_path)
    {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("DMA-BUF: failed to open {render_node_path}: {e}");
            return None;
        }
    };
    let gbm_device = match gbm::Device::new(file) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("DMA-BUF: gbm::Device::new failed: {e}");
            return None;
        }
    };
    let display = match unsafe { EGLDisplay::new(gbm_device) } {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("DMA-BUF: EGLDisplay::new(gbm) failed: {e}");
            return None;
        }
    };
    let attrs = GlAttributes {
        version: (3, 0),
        profile: None,
        debug: false,
        vsync: false,
    };
    let reqs = PixelFormatRequirements {
        hardware_accelerated: Some(true),
        color_bits: Some(24),
        alpha_bits: Some(8),
        depth_bits: None,
        stencil_bits: None,
        multisampling: None,
        float_color_buffer: false,
    };
    let context = match EGLContext::new_with_config(&display, attrs, reqs) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("DMA-BUF: EGLContext::new_with_config(ES 3.0) failed: {e}");
            return None;
        }
    };
    match unsafe { GlesRenderer::new(context) } {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!("DMA-BUF: GlesRenderer::new failed: {e}");
            None
        }
    }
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

    /// GL renderer used to import and read back dmabuf-backed client
    /// buffers. `None` when no DRM render node is available (qemu) — in
    /// that mode the compositor doesn't advertise dmabuf and clients use
    /// wl_shm exclusively. When `Some`, every dmabuf the compositor
    /// imports is cached in `dmabuf_textures` for reuse.
    pub renderer: Option<GlesRenderer>,
    pub dmabuf_textures: HashMap<WeakDmabuf, GlesTexture>,
    /// Off-screen render target for dmabuf read-back. We use a texture
    /// (not a renderbuffer) because GLES2 doesn't accept RGBA8 as
    /// renderbuffer storage — texture attachments are more permissive.
    /// Re-allocated when the framebuffer resizes.
    pub dmabuf_target: Option<GlesTexture>,
    pub dmabuf_target_size: (u32, u32),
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

    // Advertise linux-dmabuf if a DRM render node is available, and set
    // up an EGL/GLES renderer so we can actually import the dmabufs that
    // clients commit. Without this, hardware-accelerated clients (Bevy/
    // wgpu Vulkan) panic in WSI because the surface has no compatible
    // formats; with the import stubbed they'd commit buffers we never
    // read and the framebuffer would stay blank. QEMU has no render
    // node, so neither advertise nor renderer is set up there — clients
    // fall through to wl_shm, which `read_surfaces_to_framebuffer`
    // handles via the SHM path.
    let mut dmabuf_state = DmabufState::new();
    let mut renderer: Option<GlesRenderer> = None;
    if let Some((render_path, render_dev)) = find_render_node() {
        match init_dmabuf_renderer(&render_path) {
            Some(r) => {
                info!("DMA-BUF: GlesRenderer ready (GBM via {render_path})");
                renderer = Some(r);

                let dmabuf_formats = [Fourcc::Argb8888, Fourcc::Xrgb8888].into_iter().map(|code| {
                    smithay::backend::allocator::Format { code, modifier: Modifier::Linear }
                });
                let feedback = smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(render_dev, dmabuf_formats)
                    .build()
                    .expect("dmabuf feedback");
                let _dmabuf_global = dmabuf_state
                    .create_global_with_default_feedback::<WaylandState>(&dh, &feedback);
                info!("DMA-BUF: advertising render node (dev {render_dev})");
            }
            None => warn!("DMA-BUF: renderer init failed; not advertising — clients will use wl_shm"),
        }
    } else {
        info!("DMA-BUF: no render node found, clients will use wl_shm");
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
            InputCommand::PointerMotion { x, y } => {
                let Some(pointer) = data.state.seat.get_pointer() else { return };
                // Move pointer focus to the topmost surface at (x, y), if any.
                let pos: smithay::utils::Point<f64, smithay::utils::Logical> = (x, y).into();
                let under = data
                    .state
                    .space
                    .element_under(pos)
                    .map(|(w, p)| (w.toplevel().unwrap().wl_surface().clone().into(), p.to_f64()));
                let serial = SERIAL_COUNTER.next_serial();
                let time = data.state.start_time.elapsed().as_millis() as u32;
                pointer.motion(
                    &mut data.state,
                    under,
                    &smithay::input::pointer::MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                pointer.frame(&mut data.state);
            }
            InputCommand::PointerButton { button, pressed } => {
                let Some(pointer) = data.state.seat.get_pointer() else { return };
                let state = if pressed {
                    smithay::backend::input::ButtonState::Pressed
                } else {
                    smithay::backend::input::ButtonState::Released
                };
                let serial = SERIAL_COUNTER.next_serial();
                let time = data.state.start_time.elapsed().as_millis() as u32;
                pointer.button(
                    &mut data.state,
                    &smithay::input::pointer::ButtonEvent {
                        button,
                        state,
                        serial,
                        time,
                    },
                );
                pointer.frame(&mut data.state);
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
        renderer,
        dmabuf_textures: HashMap::new(),
        dmabuf_target: None,
        dmabuf_target_size: (0, 0),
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
            read_surfaces_to_framebuffer(&mut data.state, &data.frame_buffer);
        }
        data.state.space.refresh();
        let _ = data.display_handle.flush_clients();
    })?;

    Ok(())
}

/// Read the topmost client surface's buffer into the shared frame buffer.
///
/// Supports two paths:
///
/// - **shm**: client wrote pixels into a wl_shm pool. We walk the bytes
///   row-by-row, swapping BGRA→RGBA for ARGB/XRGB formats. CPU only.
///
/// - **dmabuf**: client handed us a GPU buffer via linux-dmabuf. The
///   `DmabufHandler` already imported it as a `GlesTexture`; here we
///   render that texture into an off-screen renderbuffer and read the
///   pixels back via `glReadPixels` into the same `fb.back`. Slower
///   than shm but avoids the wgpu/Vulkan WSI panics that hit when the
///   compositor fails to import dmabuf.
fn read_surfaces_to_framebuffer(state: &mut WaylandState, fb: &Arc<Mutex<FrameBuffer>>) {
    use smithay::wayland::compositor::BufferAssignment;

    let Some(window) = state.space.elements().last().cloned() else {
        return;
    };
    let surface = window.toplevel().unwrap().wl_surface().clone();

    // Pull the buffer out of the surface state. We need to dispatch on
    // dmabuf vs shm without holding the SurfaceAttributes guard across
    // the renderer call (which would borrow `state` again).
    let buffer = compositor::with_states(&surface, |states| {
        let mut guard = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        match &guard.current().buffer {
            Some(BufferAssignment::NewBuffer(b)) => Some(b.clone()),
            _ => None,
        }
    });
    let Some(buffer) = buffer else { return };

    if let Ok(dmabuf) = get_dmabuf(&buffer) {
        if read_dmabuf_to_framebuffer(state, &dmabuf, fb).is_err() {
            // Fall through to shm as a best-effort; if the buffer truly
            // is a dmabuf, with_buffer_contents will return Err and the
            // frame is dropped.
            read_shm_to_framebuffer(&buffer, fb);
        }
    } else {
        read_shm_to_framebuffer(&buffer, fb);
    }
}

fn read_shm_to_framebuffer(
    buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    fb: &Arc<Mutex<FrameBuffer>>,
) {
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
    });
}

fn read_dmabuf_to_framebuffer(
    state: &mut WaylandState,
    dmabuf: &Dmabuf,
    fb: &Arc<Mutex<FrameBuffer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::allocator::Buffer as _;
    let renderer = state.renderer.as_mut().ok_or("no renderer")?;

    // Look up the imported texture (cached by DmabufHandler). If the
    // client committed without going through dmabuf_imported (rare),
    // import on the fly.
    let texture = match state.dmabuf_textures.get(&dmabuf.weak()) {
        Some(t) => t.clone(),
        None => {
            let t = renderer.import_dmabuf(dmabuf, None)?;
            state.dmabuf_textures.insert(dmabuf.weak(), t.clone());
            t
        }
    };

    let (fb_w, fb_h) = {
        let f = fb.lock().unwrap();
        (f.width, f.height)
    };
    let target_size: Size<i32, BufferCoord> = (fb_w as i32, fb_h as i32).into();

    // (Re-)create the off-screen target texture if dimensions changed.
    // Abgr8888 = RGBA byte order in memory; using a texture target
    // (not a renderbuffer) because GLES2 rejects RGBA8 as renderbuffer
    // storage but accepts it as a texture attachment.
    if state.dmabuf_target.is_none() || state.dmabuf_target_size != (fb_w, fb_h) {
        state.dmabuf_target = Some(<GlesRenderer as Offscreen<GlesTexture>>::create_buffer(renderer, Fourcc::Abgr8888, target_size)?);
        state.dmabuf_target_size = (fb_w, fb_h);
    }
    let target_buf = state.dmabuf_target.as_mut().unwrap();
    let mut target = renderer.bind(target_buf)?;

    let src_size = dmabuf.size();
    let src_rect: Rectangle<f64, BufferCoord> = Rectangle::from_size((src_size.w as f64, src_size.h as f64).into());
    let dst_rect: Rectangle<i32, Physical> = Rectangle::from_size((fb_w as i32, fb_h as i32).into());
    {
        let mut frame = renderer.render(&mut target, (fb_w as i32, fb_h as i32).into(), Transform::Normal)?;
        frame.render_texture_from_to(
            &texture,
            src_rect,
            dst_rect,
            &[dst_rect],
            &[],
            Transform::Normal,
            1.0,
            None,
            &[],
        )?;
        let _ = frame.finish()?;
    }

    let region: Rectangle<i32, BufferCoord> = Rectangle::from_size(target_size);
    let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Abgr8888)?;
    let bytes = renderer.map_texture(&mapping)?;
    drop(target);

    // bytes is RGBA (Abgr8888 = little-endian RGBA), already in
    // screen-space top-down because render_texture_from_to applies
    // smithay's Transform::Normal which accounts for GL's bottom-left
    // origin during the render pass.
    let mut fb_locked = fb.lock().unwrap();
    let dst = fb_locked.back.make_mut_bytes();
    let stride = (fb_w as usize) * 4;
    let height = fb_h as usize;
    if bytes.len() < stride * height || dst.len() < stride * height {
        return Err("undersized buffers in dmabuf read-back".into());
    }
    dst[..stride * height].copy_from_slice(&bytes[..stride * height]);
    fb_locked.dirty = true;
    fb_locked.frame_count += 1;
    Ok(())
}
