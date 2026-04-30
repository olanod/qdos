//! Bridge between the system daemon (async IPC) and the Slint UI thread.
//!
//! Spawns a tokio runtime on a dedicated thread, connects to
//! `/run/qdos/system.sock`, subscribes to events, and pushes updates
//! to Slint via `invoke_from_event_loop`.
//!
//! # Concurrency model
//!
//! The socket is **split** into a sender (write half) and a receiver
//! (read half) after the startup subscribe handshake. A dedicated
//! reader task owns the receiver and forwards every `ServerMsg` to a
//! tokio mpsc. The main task owns the sender and selects over the
//! command channel (`cmd_rx`) and the raw message channel. This
//! structure avoids a subtle cancel-safety bug: `AsyncReadExt::read_exact`
//! is **not** cancel-safe — bytes already drained from the kernel
//! socket buffer are silently lost when the future is dropped, and
//! wrapping `recv_msg` in `tokio::time::timeout` or putting it in a
//! `select!` arm would desync the length-prefixed framer on every
//! wakeup. `mpsc::Receiver::recv` is cancel-safe, so the `select!`
//! at the top level is safe.

use std::sync::OnceLock;

use qdos_system_api::msg::log::{self, Filter as LogFilter, Level};
use qdos_system_api::msg::{self, aipe as aipe_msg, space as space_msg, AipeId, ClientMsg, Envelope, Msg, ServerMsg};
use qdos_system_api::unix::UnixSender;
use qdos_system_api::{Transport, UnixTransport};

use slint::ComponentHandle;
use tokio::sync::mpsc as tmpsc;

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
    /// Set daemon ring+serial log level and re-query logs.
    /// 0=INFO, 1=DEBUG, 2=TRACE
    SetLogLevel(i32),
    /// Re-query logs with verbosity + target filter.
    FilterLogs { verbosity: i32, target: String },
    /// Request the list of installable disks.
    InstallListDisks,
    /// Run the install on a specific device.
    InstallRun { device: String },
    /// Install done — transition to welcome.
    InstallDone,
}

/// Shared sender so code running on the Slint thread (e.g. `dispatch_key`
/// when handling the overlay trigger) can enqueue work for the ipc thread.
///
/// Uses a tokio unbounded channel: its `send` method is non-blocking,
/// callable from any thread, AND wakes the receiver on the tokio runtime
/// — unlike `std::sync::mpsc` which doesn't integrate with tokio at all.
/// With std channels, a command enqueued while the ipc task was idle
/// (waiting on `raw_rx`) would never be picked up until some other event
/// woke the select loop.
static CMD_TX: OnceLock<tmpsc::UnboundedSender<Cmd>> = OnceLock::new();

/// Send a command to the ipc thread from any thread. No-op if the bridge
/// hasn't started yet or has been torn down.
pub fn send(cmd: Cmd) {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(cmd);
    }
}

/// Start the IPC bridge. Returns a sender for UI -> daemon commands.
/// If the daemon socket is unavailable, the bridge logs and returns normally
/// (the UI continues in disconnected/demo mode).
pub fn start(ui: slint::Weak<SystemUi>) -> tmpsc::UnboundedSender<Cmd> {
    let (cmd_tx, cmd_rx) = tmpsc::unbounded_channel::<Cmd>();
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
    mut cmd_rx: tmpsc::UnboundedReceiver<Cmd>,
) -> std::io::Result<()> {
    let socket = qdos_system_api::socket_path();

    let mut transport = match UnixTransport::connect(&socket).await {
        Ok(t) => {
            tracing::info!("ipc_bridge: connected to {socket}");
            t
        }
        Err(e) => {
            tracing::warn!("ipc_bridge: no system daemon at {socket}: {e} (demo mode)");
            tracing::info!("ipc_bridge: running in demo mode");
            return Ok(());
        }
    };

    // Do all subscribes on the full transport before splitting. At this
    // point we're synchronous and no task is racing us for the read half.
    transport.subscribe("system/*").await?;
    transport.subscribe("input/*").await?;
    transport.subscribe("space/*").await?;
    transport.subscribe("aipe/*").await?;
    transport.subscribe("log/*").await?;
    transport.subscribe("display/*").await?;
    transport.subscribe("install/*").await?;
    transport.subscribe("storage/*").await?;

    let (mut sender, mut receiver) = transport.split();

    // Reader task: own the UnixReceiver, forward every ServerMsg to a
    // channel. Exits on EOF or protocol error — `raw_tx` drop then signals
    // the main loop to shut down.
    let (raw_tx, mut raw_rx) = tmpsc::channel::<ServerMsg>(256);
    tokio::spawn(async move {
        let mut last_topic = String::new();
        loop {
            match receiver.recv().await {
                Ok(Some(msg)) => {
                    if let ServerMsg::Delivery(env) = &msg {
                        last_topic = env.topic.clone();
                    }
                    if raw_tx.send(msg).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    tracing::info!("ipc_bridge reader: daemon closed connection");
                    break;
                }
                Err(e) => {
                    tracing::warn!(
                        "ipc_bridge reader: {e} (last good topic: {last_topic})"
                    );
                    break;
                }
            }
        }
    });

    loop {
        tokio::select! {
            // Cmds from the Slint thread (overlay actions, etc.).
            // tokio mpsc recv is cancel-safe.
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    tracing::info!("ipc_bridge: cmd channel closed, exiting");
                    break;
                };
                if let Err(e) = handle_cmd(cmd, &mut sender, &mut raw_rx, &ui).await {
                    tracing::warn!("ipc_bridge: cmd handler error: {e}");
                }
            }
            // Broker deliveries forwarded by the reader task.
            msg = raw_rx.recv() => {
                let Some(msg) = msg else {
                    tracing::warn!("ipc_bridge: reader task exited");
                    break;
                };
                if let ServerMsg::Delivery(env) = msg {
                    handle_event(&ui, env);
                }
            }
        }
    }

    Ok(())
}

async fn handle_cmd(
    cmd: Cmd,
    sender: &mut UnixSender<ClientMsg>,
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    ui: &slint::Weak<SystemUi>,
) -> std::io::Result<()> {
    match cmd {
        Cmd::Shutdown => {
            send_publish(sender, "system/shutdown", msg::system::Event::Stopping.into()).await?;
        }
        Cmd::Reboot => {
            send_publish(sender, "system/reboot", msg::system::Event::Stopping.into()).await?;
        }
        Cmd::RefreshTree => {
            if let Err(e) = refresh_tree(sender, raw_rx, ui).await {
                tracing::warn!("ipc_bridge: tree refresh failed: {e}");
            }
        }
        Cmd::StopAipe(id) => {
            if let Err(e) = stop_aipe(sender, raw_rx, id).await {
                tracing::warn!("ipc_bridge: stop aipe {id} failed: {e}");
            }
            let _ = refresh_tree(sender, raw_rx, ui).await;
        }
        Cmd::RefreshLogs => {
            if let Err(e) = refresh_logs(sender, raw_rx, ui).await {
                tracing::warn!("ipc_bridge: log refresh failed: {e}");
            }
        }
        Cmd::SetLogLevel(verbosity) => {
            let filter = make_log_filter(verbosity, "");
            if let Err(e) = await_log_query(sender, raw_rx, ui, filter).await {
                tracing::warn!("ipc_bridge: log refresh failed: {e}");
            }
        }
        Cmd::FilterLogs { verbosity, target } => {
            let filter = make_log_filter(verbosity, &target);
            if let Err(e) = await_log_query(sender, raw_rx, ui, filter).await {
                tracing::warn!("ipc_bridge: log refresh failed: {e}");
            }
        }
        Cmd::InstallListDisks => {
            tracing::info!("ipc_bridge: sending install/request ListDisks");
            send_publish(
                sender,
                "install/request",
                Msg::Install(msg::install::Msg::Request(msg::install::Request::ListDisks)),
            ).await?;
            // Reliable request-response via await_response (bypasses broker drops).
            let disks = await_response(raw_rx, ui, |env| match &env.msg {
                Msg::Install(msg::install::Msg::Response(
                    msg::install::Response::Disks(d),
                )) => Some(d.clone()),
                _ => None,
            }).await?;
            tracing::info!("ipc_bridge: got {} disk(s)", disks.len());
            let handle = ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = handle.upgrade() else { return };
                let model: Vec<crate::InstallDisk> = disks
                    .into_iter()
                    .map(|d| crate::InstallDisk {
                        device: d.device.into(),
                        size_mb: d.size_mb as i32,
                        has_filesystem: d.has_filesystem,
                        recommended: d.recommended,
                    })
                    .collect();
                let rc = std::rc::Rc::new(slint::VecModel::from(model));
                ui.set_install_disks(slint::ModelRc::from(rc));
            });
        }
        Cmd::InstallRun { device } => {
            send_publish(
                sender,
                "install/request",
                Msg::Install(msg::install::Msg::Request(msg::install::Request::Install { device })),
            ).await?;
            // Wait for Installed response (direct response, not broker event).
            let _mount = await_response(raw_rx, ui, |env| match &env.msg {
                Msg::Install(msg::install::Msg::Response(
                    msg::install::Response::Installed { mount_point }
                )) => Some(mount_point.clone()),
                _ => None,
            }).await?;
            tracing::info!("ipc_bridge: install complete");
            let handle = ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = handle.upgrade() {
                    ui.set_storage_ready(true);
                    ui.set_screen(crate::screen::WELCOME);
                    // If user already pressed Start earlier (before install),
                    // transition to main immediately — they can't press again.
                    crate::try_enter_main(&ui);
                }
            });
        }
        Cmd::InstallDone => {
            // Install finished — mark storage ready, go back to welcome.
            let handle = ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = handle.upgrade() {
                    ui.set_storage_ready(true);
                    ui.set_screen(crate::screen::WELCOME);
                }
            });
        }
    }
    Ok(())
}

async fn send_publish(
    sender: &mut UnixSender<ClientMsg>,
    topic: &str,
    m: Msg,
) -> std::io::Result<()> {
    sender
        .send(&ClientMsg::Publish(Envelope::new(topic, m)))
        .await
}

/// Wait for the next ServerMsg that matches `extract`, dispatching every
/// non-matching `Delivery` through `handle_event` so normal broker traffic
/// keeps flowing. Skips `Ack` / `ContextSet` silently.
async fn await_response<T>(
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    ui: &slint::Weak<SystemUi>,
    mut extract: impl FnMut(&Envelope) -> Option<T>,
) -> std::io::Result<T> {
    loop {
        let Some(msg) = raw_rx.recv().await else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "ipc reader closed",
            ));
        };
        match msg {
            ServerMsg::Delivery(env) => {
                if let Some(val) = extract(&env) {
                    return Ok(val);
                }
                handle_event(ui, env);
            }
            ServerMsg::Error(e) => return Err(std::io::Error::other(e)),
            ServerMsg::Ack | ServerMsg::ContextSet(_) => {}
        }
    }
}

async fn refresh_tree(
    sender: &mut UnixSender<ClientMsg>,
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    ui: &slint::Weak<SystemUi>,
) -> std::io::Result<()> {
    // List spaces.
    send_publish(
        sender,
        "space/request",
        Msg::Space(space_msg::Msg::Request(space_msg::Request::List(None))),
    )
    .await?;
    let spaces = await_response(raw_rx, ui, |env| match &env.msg {
        Msg::Space(space_msg::Msg::Response(space_msg::Response::Listed(list))) => {
            Some(list.clone())
        }
        _ => None,
    })
    .await?;

    // List aipes. SpaceRegistry fans out to per-space AipeManagers and
    // aggregates results on the global broker.
    send_publish(
        sender,
        "aipe/request",
        Msg::Aipe(aipe_msg::Msg::Request(aipe_msg::Request::List(None))),
    )
    .await?;
    let aipes = await_response(raw_rx, ui, |env| match &env.msg {
        Msg::Aipe(aipe_msg::Msg::Response(aipe_msg::Response::Listed(list))) => {
            Some(list.clone())
        }
        _ => None,
    })
    .await?;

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
                format!(
                    "{} aipe{}",
                    children.len(),
                    if children.len() == 1 { "" } else { "s" }
                )
                .into()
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
        ui.set_tree_rows(slint::ModelRc::from(model));
    });
    Ok(())
}

async fn stop_aipe(
    sender: &mut UnixSender<ClientMsg>,
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    id: u32,
) -> std::io::Result<()> {
    send_publish(
        sender,
        "aipe/request",
        Msg::Aipe(aipe_msg::Msg::Request(aipe_msg::Request::Delete(AipeId(id)))),
    )
    .await?;
    // Wait for Deleted response; we don't care about the value.
    let noop = slint::Weak::<SystemUi>::default();
    let _: () = await_response(raw_rx, &noop, |env| match &env.msg {
        Msg::Aipe(aipe_msg::Msg::Response(aipe_msg::Response::Deleted)) => Some(()),
        _ => None,
    })
    .await?;
    Ok(())
}

fn make_log_filter(verbosity: i32, target: &str) -> LogFilter {
    let level = match verbosity {
        1 => Level::Debug,
        2 => Level::Trace,
        _ => Level::Info,
    };
    LogFilter {
        min_level: Some(level),
        target_contains: if target.is_empty() {
            None
        } else {
            Some(target.into())
        },
        since_ns: None,
        limit: 500,
    }
}

async fn refresh_logs(
    sender: &mut UnixSender<ClientMsg>,
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    ui: &slint::Weak<SystemUi>,
) -> std::io::Result<()> {
    let filter = LogFilter {
        min_level: Some(Level::Info),
        target_contains: None,
        since_ns: None,
        limit: 500,
    };
    await_log_query(sender, raw_rx, ui, filter).await
}

async fn await_log_query(
    sender: &mut UnixSender<ClientMsg>,
    raw_rx: &mut tmpsc::Receiver<ServerMsg>,
    ui: &slint::Weak<SystemUi>,
    filter: LogFilter,
) -> std::io::Result<()> {
    send_publish(
        sender,
        "log/request",
        Msg::Log(log::Msg::Request(log::Request::Query(filter))),
    )
    .await?;
    let entries = await_response(raw_rx, ui, |env| match &env.msg {
        Msg::Log(log::Msg::Response(log::Response::Entries(list))) => Some(list.clone()),
        _ => None,
    })
    .await?;

    let rows: Vec<LogRow> = entries
        .into_iter()
        .map(|e| {
            // Show last path segment: "qdos_system::hw::input" → "input"
            let short_target = e.target.rsplit("::").next().unwrap_or(&e.target);
            LogRow {
                time: format_time(e.ts_ns).into(),
                level: format_level(&e.level).into(),
                target: short_target.into(),
                message: e.message.into(),
            }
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

fn handle_event(ui: &slint::Weak<SystemUi>, envelope: Envelope) {
    // Storage root event: persistent partition found or install done.
    if envelope.topic == "storage/root" {
        let handle = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = handle.upgrade() {
                ui.set_storage_ready(true);
                crate::try_enter_main(&ui);
            }
        });
        return;
    }
    match envelope.msg {
        Msg::System(msg::system::Msg::Event(event)) => handle_system_event(ui, event),
        Msg::Input(msg::input::Msg::Event(event)) => handle_input_event(ui, event),
        Msg::Display(event) => handle_display_event(ui, event),
        Msg::Install(msg::install::Msg::Event(event)) => handle_install_event(ui, event),
        Msg::Install(msg::install::Msg::Response(resp)) => {
            tracing::info!("ipc_bridge: got install response: {resp:?}");
            handle_install_response(ui, resp);
        }
        Msg::Install(ref other) => {
            tracing::debug!("ipc_bridge: got install msg (not event/response): {other:?}");
        }
        ref other => {
            tracing::trace!("ipc_bridge: unhandled msg on topic={}", envelope.topic);
            let _ = other;
        }
    }
}

fn handle_install_event(ui: &slint::Weak<SystemUi>, event: msg::install::Event) {
    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = handle.upgrade() else { return };
        match event {
            msg::install::Event::Needed => {
                tracing::info!("ipc_bridge: install needed, showing wizard");
                ui.set_screen(crate::screen::INSTALLER);
                // Request disk list.
                send(Cmd::InstallListDisks);
            }
            msg::install::Event::Progress(text) => {
                ui.set_install_progress(text.into());
            }
            msg::install::Event::Complete => {
                tracing::info!("ipc_bridge: install complete, returning to welcome");
                ui.set_storage_ready(true);
                ui.set_screen(crate::screen::WELCOME);
                crate::try_enter_main(&ui);
            }
        }
    });
}

fn handle_install_response(ui: &slint::Weak<SystemUi>, resp: msg::install::Response) {
    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = handle.upgrade() else { return };
        match resp {
            msg::install::Response::Disks(disks) => {
                let model: Vec<crate::InstallDisk> = disks
                    .into_iter()
                    .map(|d| crate::InstallDisk {
                        device: d.device.into(),
                        size_mb: d.size_mb as i32,
                        has_filesystem: d.has_filesystem,
                        recommended: d.recommended,
                    })
                    .collect();
                let rc = std::rc::Rc::new(slint::VecModel::from(model));
                ui.set_install_disks(slint::ModelRc::from(rc));
            }
            msg::install::Response::Installed { .. } => {
                // Handled by await_response in InstallRun cmd handler.
            }
            msg::install::Response::Error(e) => {
                tracing::warn!("install error: {e}");
                ui.set_install_progress(format!("Error: {e}").into());
            }
        }
    });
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

/// Pending key events waiting to be dispatched on the next Slint event-loop
/// tick. Multiple rapid key events are coalesced into one render cycle.
static PENDING_KEYS: std::sync::Mutex<Vec<msg::input::KeyEvent>> =
    std::sync::Mutex::new(Vec::new());

fn dispatch_key(ui: &slint::Weak<SystemUi>, key: msg::input::KeyEvent) {
    PENDING_KEYS.lock().unwrap().push(key);

    // Schedule a single drain on the Slint event loop. If multiple keys
    // arrive between renders, the first closure to run processes them all;
    // subsequent closures find an empty queue and return immediately.
    let handle = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let keys: Vec<_> = PENDING_KEYS.lock().unwrap().drain(..).collect();
        if keys.is_empty() {
            return;
        }
        let Some(ui) = handle.upgrade() else { return };

        for key in keys {
            dispatch_single_key(&ui, key);
        }
    });
}

fn dispatch_single_key(ui: &SystemUi, key: msg::input::KeyEvent) {
    use slint::platform::WindowEvent;

    if is_overlay_trigger(&key) {
        let screen = ui.get_screen();
        if screen == crate::screen::MAIN {
            ui.set_viewport_frozen(ui.get_viewport());
            ui.set_screen(crate::screen::OVERLAY);
            send(Cmd::RefreshTree);
            send(Cmd::RefreshLogs);
        } else if screen == crate::screen::OVERLAY {
            ui.set_screen(crate::screen::MAIN);
        }
        return;
    }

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
}

fn handle_display_event(ui: &slint::Weak<SystemUi>, event: msg::display::Event) {
    if let msg::display::Event::ConnectorChanged(info) = event {
        if !info.connected {
            return;
        }
        let Some(mode_str) = info.preferred_mode else {
            return;
        };
        // Parse "1920x1080" → (1920, 1080)
        let Some((w, h)) = mode_str.split_once('x') else {
            return;
        };
        let Ok(w) = w.parse::<u32>() else { return };
        let Ok(h) = h.parse::<u32>() else { return };

        tracing::info!(
            "display: connector {} changed to {w}x{h}",
            info.name
        );

        // Resize Slint window.
        let handle = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = handle.upgrade() else { return };
            let window = ui.window();
            let current = window.size();
            if current.width != w || current.height != h {
                tracing::info!("display: resizing window from {}x{} to {w}x{h}",
                    current.width, current.height);
                window.set_size(slint::PhysicalSize::new(w, h));
            }
        });

        // Resize embedded compositor output + framebuffer.
        #[cfg(feature = "compositor")]
        crate::compositor::forward_input(
            crate::compositor::InputCommand::Resize { width: w, height: h },
        );
    }
}

fn handle_system_event(_ui: &slint::Weak<SystemUi>, _event: msg::system::Event) {
    // Uptime is computed locally via a Slint timer (smooth, no flicker).
    // Status events are available for future use (device/module counts).
}

fn format_time(ts_ns: u64) -> String {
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

