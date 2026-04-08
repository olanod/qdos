//! Bridge between the system daemon (async IPC) and the Slint UI thread.
//!
//! Spawns a tokio runtime on a dedicated thread, connects to
//! `/run/qdos/system.sock`, subscribes to events, and pushes updates
//! to Slint via `invoke_from_event_loop`.

use std::sync::{mpsc, OnceLock};

use qdos_system_api::msg::log::{Filter as LogFilter, Level};
use qdos_system_api::msg::{self, AipeId, Envelope, Msg};
use qdos_system_api::{AipeApi, LogApi, SpaceApi, Transport, UnixTransport};

use slint::{ComponentHandle, Model};

use crate::{LogRow, SystemUi, TreeRow};

/// Commands the UI can send to the daemon.
pub enum Cmd {
    Shutdown,
    Reboot,
    /// Re-query spaces and aipes and push them to the overlay tree view.
    RefreshTree,
    /// Delete (stop) the aipe with the given id, then refresh the tree.
    StopAipe(u32),
    /// Query the log store and push the result to the overlay.
    RefreshLogs,
}

/// Start the IPC bridge. Returns a sender for UI -> daemon commands.
/// If the daemon socket is unavailable, the bridge logs and returns normally
/// (the UI continues in disconnected/demo mode).
/// Shared sender so code running on the Slint thread (e.g. `dispatch_key`
/// when handling the overlay trigger) can enqueue work for the ipc thread.
static CMD_TX: OnceLock<mpsc::Sender<Cmd>> = OnceLock::new();

/// Send a command to the ipc thread from any thread. No-op if the bridge
/// hasn't started yet or has been torn down.
pub fn send(cmd: Cmd) {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(cmd);
    }
}

pub fn start(ui: slint::Weak<SystemUi>) -> mpsc::Sender<Cmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let _ = CMD_TX.set(cmd_tx.clone());

    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");

            rt.block_on(async move {
                if let Err(e) = run(ui, cmd_rx).await {
                    tracing::warn!("IPC bridge exited: {e}");
                }
            });
        })
        .expect("spawn ipc thread");

    cmd_tx
}

async fn run(
    ui: slint::Weak<SystemUi>,
    cmd_rx: mpsc::Receiver<Cmd>,
) -> std::io::Result<()> {
    let socket = qdos_system_api::socket_path();

    let mut transport = match qdos_system_api::UnixTransport::connect(&socket).await {
        Ok(t) => {
            tracing::info!("ipc_bridge: connected to {socket}");
            t
        }
        Err(e) => {
            tracing::warn!("ipc_bridge: no system daemon at {socket}: {e} (demo mode)");
            set_status(&ui, "demo mode");
            return Ok(());
        }
    };

    transport.subscribe("system/*").await?;
    transport.subscribe("input/*").await?;
    // Subscribe to response topics the overlay queries (spaces, aipes, logs).
    // The daemon publishes responses on these topics via the broker.
    transport.subscribe("space/*").await?;
    transport.subscribe("aipe/*").await?;
    transport.subscribe("log/*").await?;

    loop {
        // Check for UI commands (non-blocking)
        match cmd_rx.try_recv() {
            Ok(Cmd::Shutdown) => {
                transport
                    .publish("system/shutdown", msg::system::Event::Stopping.into())
                    .await?;
            }
            Ok(Cmd::Reboot) => {
                transport
                    .publish("system/reboot", msg::system::Event::Stopping.into())
                    .await?;
            }
            Ok(Cmd::RefreshTree) => {
                if let Err(e) = refresh_tree(&mut transport, &ui).await {
                    tracing::warn!("ipc_bridge: tree refresh failed: {e}");
                }
            }
            Ok(Cmd::StopAipe(id)) => {
                if let Err(e) = transport.delete_aipe(AipeId(id)).await {
                    tracing::warn!("ipc_bridge: stop aipe {id} failed: {e}");
                }
                let _ = refresh_tree(&mut transport, &ui).await;
            }
            Ok(Cmd::RefreshLogs) => {
                if let Err(e) = refresh_logs(&mut transport, &ui).await {
                    tracing::warn!("ipc_bridge: log refresh failed: {e}");
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => break,
        }

        // Receive next daemon event (with timeout so we can check commands)
        let msg = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            transport.recv_msg(),
        )
        .await;

        match msg {
            Ok(Ok(Some(envelope))) => handle_event(&ui, envelope),
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                tracing::warn!("IPC recv error: {e}");
                break;
            }
            Err(_) => {} // timeout, expected when idle
        }
    }

    Ok(())
}

fn handle_event(ui: &slint::Weak<SystemUi>, envelope: Envelope) {
    match envelope.msg {
        Msg::System(msg::system::Msg::Event(event)) => handle_system_event(ui, event),
        Msg::Input(msg::input::Msg::Event(event)) => handle_input_event(ui, event),
        _ => {}
    }
}

fn handle_input_event(ui: &slint::Weak<SystemUi>, event: msg::input::Event) {
    match event {
        msg::input::Event::Key(key) => dispatch_key(ui, key),
        msg::input::Event::DeviceAdded(info) => {
            tracing::debug!("ipc_bridge: device added {} ({:?})", info.name, info.kind);
        }
        msg::input::Event::DeviceRemoved(id) => {
            tracing::debug!("ipc_bridge: device removed {}", id.0);
        }
    }
}

/// Linux evdev keycodes we care about for system hotkeys.
const KEY_ESC: u16 = 1;
const KEY_DELETE: u16 = 111;

/// Returns true if this key event is the overlay trigger:
/// Ctrl+Alt+Del (mnemonic) or Super+Esc (Colemak-friendly).
fn is_overlay_trigger(key: &msg::input::KeyEvent) -> bool {
    if !matches!(key.state, msg::input::KeyState::Pressed) {
        return false;
    }
    let m = key.mods;
    let ctrl_alt = (m & msg::input::MOD_CTRL != 0) && (m & msg::input::MOD_ALT != 0);
    let has_super = m & msg::input::MOD_META != 0;
    (ctrl_alt && key.code == KEY_DELETE) || (has_super && key.code == KEY_ESC)
}

fn dispatch_key(ui: &slint::Weak<SystemUi>, key: msg::input::KeyEvent) {
    use slint::platform::WindowEvent;

    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = handle.upgrade() else { return };

        // Overlay trigger: freezes the viewport, swaps to the OVERLAY screen.
        // Works from MAIN only — we don't want Ctrl+Alt+Del to pop the overlay
        // on the Welcome screen.
        if is_overlay_trigger(&key) && ui.get_screen() == crate::screen::MAIN {
            ui.set_viewport_frozen(ui.get_viewport());
            ui.set_screen(crate::screen::OVERLAY);
            send(Cmd::RefreshTree);
            send(Cmd::RefreshLogs);
            return;
        }

        // On the main screen, forward raw key events to the embedded
        // compositor so they reach the focused Wayland client (planet-aipe).
        // Otherwise, keys go to Slint (Welcome, overlays, etc.).
        #[cfg(feature = "compositor")]
        if ui.get_screen() == crate::screen::MAIN {
            let pressed = matches!(
                key.state,
                msg::input::KeyState::Pressed | msg::input::KeyState::Repeat
            );
            crate::compositor::forward_input(
                crate::compositor::InputCommand::Key { code: key.code, pressed },
            );
            return;
        }

        if key.text.is_empty() {
            return;
        }
        let text = slint::SharedString::from(key.text.as_str());
        let event = match key.state {
            msg::input::KeyState::Pressed => WindowEvent::KeyPressed { text },
            msg::input::KeyState::Repeat => WindowEvent::KeyPressRepeated { text },
            msg::input::KeyState::Released => WindowEvent::KeyReleased { text },
        };
        ui.window().dispatch_event(event);
    });
}

fn handle_system_event(ui: &slint::Weak<SystemUi>, event: msg::system::Event) {
    match event {
        msg::system::Event::Ready => set_status(ui, "system ready"),
        msg::system::Event::Stopping => set_status(ui, "shutting down..."),
        msg::system::Event::Status(status) => {
            let text = format!(
                "devices: {} | modules: {} | up {}s",
                status.device_count, status.module_count, status.uptime_secs
            );
            set_status(ui, &text);
        }
    }
}

/// Query spaces and aipes from the daemon, flatten into a tree-row model,
/// and push it to the overlay's `tree-rows` property on the Slint thread.
async fn refresh_tree(
    transport: &mut UnixTransport,
    ui: &slint::Weak<SystemUi>,
) -> std::io::Result<()> {
    let spaces = transport.list_spaces(None).await?;
    let aipes = transport.list_aipes(None).await?;

    let mut rows: Vec<TreeRow> = Vec::new();
    for space in &spaces {
        let children: Vec<_> = aipes.iter().filter(|a| a.space == space.cell).collect();
        rows.push(TreeRow {
            depth: 0,
            kind: "space".into(),
            label: format_space(space).into(),
            status: if children.is_empty() {
                "empty".into()
            } else {
                format!("{} aipe{}", children.len(), if children.len() == 1 { "" } else { "s" }).into()
            },
            id: 0,
        });
        for aipe in children {
            rows.push(TreeRow {
                depth: 1,
                kind: "aipe".into(),
                label: aipe.username.clone().into(),
                status: format_status(&aipe.status).into(),
                id: aipe.id.0 as i32,
            });
        }
    }
    // Orphan aipes (parent space not in the list).
    for aipe in aipes
        .iter()
        .filter(|a| !spaces.iter().any(|s| s.cell == a.space))
    {
        rows.push(TreeRow {
            depth: 0,
            kind: "aipe".into(),
            label: aipe.username.clone().into(),
            status: format_status(&aipe.status).into(),
            id: aipe.id.0 as i32,
        });
    }

    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = handle.upgrade() else { return };
        let model = std::rc::Rc::new(slint::VecModel::from(rows));
        let len = model.row_count() as i32;
        ui.set_tree_rows(slint::ModelRc::from(model));
        // Clamp selection in case rows were removed.
        // The overlay is only a child of the SystemUi root via the `tree-rows`
        // property; it owns its own `tree-selected`, so we can't poke it from
        // here. A fresh overlay open always re-instantiates with selection 0,
        // which is good enough for now.
        let _ = len;
    });
    Ok(())
}

/// Query the daemon's structured log store and push a flat row list to the
/// overlay's `log-rows` property.
async fn refresh_logs(
    transport: &mut UnixTransport,
    ui: &slint::Weak<SystemUi>,
) -> std::io::Result<()> {
    let filter = LogFilter {
        min_level: Some(Level::Debug),
        target_contains: None,
        since_ns: None,
        limit: 500,
    };
    let entries = transport.query_logs(filter).await?;

    let rows: Vec<LogRow> = entries
        .into_iter()
        .map(|e| LogRow {
            time: format_time(e.ts_ns).into(),
            level: format_level(&e.level).into(),
            target: e.target.into(),
            message: e.message.into(),
        })
        .collect();

    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = handle.upgrade() else { return };
        let model = std::rc::Rc::new(slint::VecModel::from(rows));
        ui.set_log_rows(slint::ModelRc::from(model));
    });
    Ok(())
}

fn format_time(ts_ns: u64) -> String {
    // HH:MM:SS.mmm in UTC — no chrono dependency; compute manually from the
    // nanosecond timestamp. Day boundary wrap is intentional: we only show
    // time-of-day for a compact row.
    let secs = (ts_ns / 1_000_000_000) % 86_400;
    let millis = (ts_ns / 1_000_000) % 1_000;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}.{millis:03}")
}

fn format_level(level: &Level) -> &'static str {
    match level {
        Level::Error => "ERROR",
        Level::Warn => "WARN",
        Level::Info => "INFO",
        Level::Debug => "DEBUG",
        Level::Trace => "TRACE",
    }
}

fn format_space(space: &msg::space::SpaceInfo) -> String {
    // H3 cells are 64-bit ints; show a short hex tail + kind.
    let tail = space.cell.0 & 0xFFFF;
    format!("{:?} · {:04x}", space.kind, tail)
}

fn format_status(status: &msg::aipe::AipeStatus) -> &'static str {
    use msg::aipe::AipeStatus::*;
    match status {
        Idle => "idle",
        Working => "working",
        WaitingUser => "waiting user",
        WaitingMachine => "waiting machine",
        Failure => "failure",
    }
}

fn set_status(_ui: &slint::Weak<SystemUi>, text: &str) {
    // No status UI yet — log only. Will be wired into the overlay panel in Phase 2.
    tracing::debug!("status: {text}");
}
