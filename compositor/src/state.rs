use std::os::unix::io::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, GbmBufferedSurface};
use smithay::backend::egl::EGLDisplay;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{damage::OutputDamageTracker, Bind};
use smithay::desktop::{Space, Window};
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as WlMode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::drm::control::{connector, ModeTypeFlags};
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{DeviceFd, Transform};
use smithay::wayland::compositor::CompositorState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay_drm_extras::drm_scanner::DrmScanner;
use tracing::{error, info, warn};

use crate::handlers::ClientState;

/// Boot splash color — qdos blue.
const CLEAR_COLOR: [f32; 4] = [0.2, 0.4, 0.6, 1.0];

const SOCKET_NAME: &str = "wayland-0";
const SOCKET_DIR: &str = "/run/qdos";

type Surface = GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>;

/// Calloop shared state — holds everything the event loop callbacks need.
pub struct CalloopData {
    pub state: WaylandState,
    pub display_handle: DisplayHandle,
    pub renderer: GlesRenderer,
    pub gbm_surface: Surface,
    pub damage_tracker: OutputDamageTracker,
    pub output: Output,
}

/// Wayland protocol state.
pub struct WaylandState {
    pub start_time: Instant,
    pub display_handle: DisplayHandle,
    pub space: Space<Window>,
    #[allow(dead_code)] // used later for shutdown
    pub loop_signal: smithay::reexports::calloop::LoopSignal,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub _output_manager_state: smithay::wayland::output::OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub data_device_state: DataDeviceState,
    #[allow(dead_code)] // used later for input
    pub seat: Seat<Self>,

    pub output_mode: Option<WlMode>,
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // -- Open DRM --
    let (card_path, device_fd) = open_drm_device()?;
    let (mut drm, drm_notifier) = DrmDevice::new(device_fd.clone(), true)?;
    info!("Opened DRM device: {card_path}");

    // -- GBM + EGL + Renderer --
    let gbm = GbmDevice::new(device_fd.clone())?;
    let egl_display = unsafe { EGLDisplay::new(gbm.clone())? };
    let egl_context = smithay::backend::egl::context::EGLContext::new(&egl_display)?;
    let renderer = unsafe { GlesRenderer::new(egl_context)? };
    let gbm_allocator =
        GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);

    // -- Find connected output --
    let mut scanner: DrmScanner = DrmScanner::new();
    let scan_result = scanner.scan_connectors(&drm)?;

    let (connector_info, crtc) = scan_result
        .connected
        .into_iter()
        .find_map(|(info, crtc)| {
            if info.state() == connector::State::Connected {
                crtc.map(|c| (info, c))
            } else {
                None
            }
        })
        .ok_or("no connected output")?;

    let modes = connector_info.modes().to_vec();
    let mode = modes
        .iter()
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or(modes.first())
        .copied()
        .ok_or("no display mode")?;

    let connector_name = format!(
        "{:?}-{}",
        connector_info.interface(),
        connector_info.interface_id()
    );
    let mode_name = mode.name().to_string_lossy().into_owned();
    let (w, h) = (mode.size().0 as i32, mode.size().1 as i32);
    info!("Output: {connector_name} @ {mode_name} ({w}x{h})");

    // -- DRM surface --
    let drm_surface = drm.create_surface(crtc, mode, &[connector_info.handle()])?;
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let color_formats = [Fourcc::Argb8888, Fourcc::Xrgb8888];
    let gbm_surface: Surface =
        GbmBufferedSurface::new(drm_surface, gbm_allocator, &color_formats, render_formats)?;

    // -- Calloop event loop --
    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    // DRM events (vblank / page-flip)
    loop_handle.insert_source(drm_notifier, |event, _metadata, data| match event {
        DrmEvent::VBlank(_crtc) => {
            let _ = data.gbm_surface.frame_submitted();
        }
        DrmEvent::Error(e) => error!("DRM error: {e}"),
    })?;

    // -- Wayland display --
    let display: Display<WaylandState> = Display::new()?;
    let dh = display.handle();

    let compositor_state = CompositorState::new::<WaylandState>(&dh);
    let xdg_shell_state = XdgShellState::new::<WaylandState>(&dh);
    let shm_state = ShmState::new::<WaylandState>(&dh, vec![]);
    let output_manager_state =
        smithay::wayland::output::OutputManagerState::new_with_xdg_output::<WaylandState>(&dh);
    let mut seat_state = SeatState::new();
    let data_device_state = DataDeviceState::new::<WaylandState>(&dh);

    let mut seat: Seat<WaylandState> = seat_state.new_wl_seat(&dh, "qdos");
    seat.add_keyboard(Default::default(), 200, 25)?;
    seat.add_pointer();

    // Wayland output
    let wl_output = Output::new(
        connector_name.clone(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "qdos".into(),
            model: connector_name.clone(),
        },
    );
    let wl_mode = WlMode {
        size: (w, h).into(),
        refresh: (mode.vrefresh() * 1000) as i32,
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

    // -- Wayland socket --
    std::fs::create_dir_all(SOCKET_DIR).ok();
    let socket_path = format!("{SOCKET_DIR}/{SOCKET_NAME}");
    let _ = std::fs::remove_file(&socket_path);

    let listening_socket = ListeningSocketSource::with_name(&socket_path)?;
    loop_handle.insert_source(listening_socket, |client_stream, _, data| {
        data.display_handle
            .insert_client(client_stream, Arc::new(ClientState::default()))
            .unwrap();
        info!("Wayland client connected");
    })?;

    // Display dispatch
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
    let damage_tracker = OutputDamageTracker::from_output(&wl_output);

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
        seat,
        output_mode: Some(wl_mode),
    };

    let mut data = CalloopData {
        state,
        display_handle: dh,
        renderer,
        gbm_surface,
        damage_tracker,
        output: wl_output,
    };

    info!("Wayland socket: {socket_path}");

    // -- Input --
    crate::input::init_libinput(&mut event_loop)?;

    // Render initial frame
    render_frame(&mut data);

    // -- Main loop --
    info!("Entering event loop");
    event_loop.run(None, &mut data, |data| {
        render_frame(data);

        let elapsed = data.state.start_time.elapsed();
        let output = &data.output;
        data.state.space.elements().for_each(|window| {
            window.send_frame(output, elapsed, Some(std::time::Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        });

        data.state.space.refresh();
        let _ = data.display_handle.flush_clients();
    })?;

    Ok(())
}

fn render_frame(data: &mut CalloopData) {
    let (mut dmabuf, _age) = match data.gbm_surface.next_buffer() {
        Ok(buf) => buf,
        Err(_) => return,
    };

    let mut framebuffer = match data.renderer.bind(&mut dmabuf) {
        Ok(fb) => fb,
        Err(_) => return,
    };

    let result = smithay::desktop::space::render_output::<
        _,
        WaylandSurfaceRenderElement<GlesRenderer>,
        _,
        _,
    >(
        &data.output,
        &mut data.renderer,
        &mut framebuffer,
        1.0,
        0,
        [&data.state.space],
        &[],
        &mut data.damage_tracker,
        CLEAR_COLOR,
    );

    drop(framebuffer);

    match result {
        Ok(_) => {
            let _ = data.gbm_surface.queue_buffer(None, None, ());
        }
        Err(e) => warn!("Render error: {e:?}"),
    }
}

/// Find and open the first available DRM card device.
fn open_drm_device() -> Result<(String, DrmDeviceFd), Box<dyn std::error::Error>> {
    for entry in std::fs::read_dir("/dev/dri/")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("card") {
            continue;
        }
        let path = entry.path();
        let fd = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)?;
        let device_fd = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(fd)));
        return Ok((path.display().to_string(), device_fd));
    }
    Err("no DRM card found in /dev/dri/".into())
}
