//! Minimal Wayland shm test client — draws a solid magenta window.
//! Run with: WAYLAND_DISPLAY=/run/qdos/wayland-0 qdos-ui-system --test-client

use std::os::unix::io::AsFd;

use wayland_client::protocol::{wl_buffer, wl_compositor, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    configured: bool,
    width: u32,
    height: u32,
}

pub fn run_test_client() {
    eprintln!("test-client: connecting to Wayland");
    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland");
    let display = conn.display();

    let mut event_queue = conn.new_event_queue();
    let qh = event_queue.handle();

    display.get_registry(&qh, ());

    let mut state = State {
        compositor: None,
        shm: None,
        wm_base: None,
        configured: false,
        width: 640,
        height: 480,
    };

    // Roundtrip to get globals
    event_queue.roundtrip(&mut state).unwrap();

    let compositor = state.compositor.clone().expect("no wl_compositor");
    let shm = state.shm.clone().expect("no wl_shm");
    let wm_base = state.wm_base.clone().expect("no xdg_wm_base");

    // Create surface
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    drop(wm_base);
    let _toplevel = xdg_surface.get_toplevel(&qh, ());
    surface.commit();

    // Wait for configure
    while !state.configured {
        event_queue.blocking_dispatch(&mut state).unwrap();
    }

    // Create shm buffer with solid magenta
    let stride = state.width * 4;
    let size = (stride * state.height) as usize;

    let file = rustix::fs::memfd_create(c"shm-buffer", rustix::fs::MemfdFlags::CLOEXEC)
        .expect("memfd_create");
    rustix::fs::ftruncate(&file, size as u64).expect("ftruncate");

    let data = unsafe {
        rustix::mm::mmap(
            std::ptr::null_mut(),
            size,
            rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
            rustix::mm::MapFlags::SHARED,
            file.as_fd(),
            0,
        )
        .expect("mmap") as *mut u8
    };

    // Fill with magenta (ARGB8888: 0xFFFF00FF)
    let pixels = unsafe { std::slice::from_raw_parts_mut(data, size) };
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[0] = 0xFF; // B
        chunk[1] = 0x00; // G
        chunk[2] = 0xFF; // R
        chunk[3] = 0xFF; // A
    }

    let pool = shm.create_pool(file.as_fd(), size as i32, &qh, ());
    let buffer = pool.create_buffer(
        0,
        state.width as i32,
        state.height as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        &qh,
        (),
    );

    surface.attach(Some(&buffer), 0, 0);
    surface.commit();

    eprintln!("test-client: submitted {}x{} magenta frame", state.width, state.height);

    // Keep running to maintain the surface
    loop {
        event_queue.blocking_dispatch(&mut state).unwrap();
    }
}

// -- Dispatch implementations --

impl Dispatch<wayland_client::protocol::wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wayland_client::protocol::wl_registry::WlRegistry,
        event: wayland_client::protocol::wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor =
                        Some(registry.bind::<wl_compositor::WlCompositor, _, _>(name, version, qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(name, version, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base =
                        Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(name, version, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore xdg_toplevel::XdgToplevel);
