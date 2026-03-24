use std::sync::Arc;
use std::time::Instant;

use smithay::desktop::{Space, Window};
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as WlMode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::Transform;
use smithay::wayland::compositor::CompositorState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::socket::ListeningSocketSource;
use tracing::info;

use super::handlers::ClientState;

const SOCKET_NAME: &str = "wayland-0";
const SOCKET_DIR: &str = "/run/qdos";

/// Calloop shared state.
pub struct CalloopData {
    pub state: WaylandState,
    pub display_handle: DisplayHandle,
}

/// Wayland protocol state — headless, no DRM.
/// Client surfaces are tracked in the Space and read by the Slint UI thread.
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
    #[allow(dead_code)]
    pub seat: Seat<Self>,

    pub output_mode: Option<WlMode>,
}

/// Start the Wayland compositor on a dedicated thread.
/// Returns the socket path for clients to connect to.
pub fn start(width: u32, height: u32) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let socket_path = format!("{SOCKET_DIR}/{SOCKET_NAME}");
    let socket_path_clone = socket_path.clone();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    std::thread::Builder::new()
        .name("compositor".into())
        .spawn(move || {
            if let Err(e) = run(width, height, &socket_path_clone, &ready_tx) {
                let _ = ready_tx.send(Err(format!("{e}")));
            }
        })
        .map_err(|e| format!("spawn compositor thread: {e}"))?;

    ready_rx
        .recv()
        .map_err(|_| "compositor thread died")?
        .map_err(|e| e)?;

    Ok(socket_path)
}

fn run(
    width: u32,
    height: u32,
    socket_path: &str,
    ready_tx: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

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

    // Virtual output matching the Slint viewport size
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

    // -- Wayland socket --
    std::fs::create_dir_all(SOCKET_DIR).ok();
    let _ = std::fs::remove_file(socket_path);

    let listening_socket = ListeningSocketSource::with_name(socket_path)?;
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
    };

    info!("Wayland compositor ready: {socket_path}");
    let _ = ready_tx.send(Ok(()));

    // -- Main loop --
    event_loop.run(None, &mut data, |data| {
        let elapsed = data.state.start_time.elapsed();
        let output = data
            .state
            .space
            .outputs()
            .next()
            .cloned();
        if let Some(output) = &output {
            data.state.space.elements().for_each(|window| {
                window.send_frame(
                    output,
                    elapsed,
                    Some(std::time::Duration::ZERO),
                    |_, _| Some(output.clone()),
                );
            });
        }
        data.state.space.refresh();
        let _ = data.display_handle.flush_clients();
    })?;

    Ok(())
}
