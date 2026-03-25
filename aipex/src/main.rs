use std::path::PathBuf;
use std::sync::mpsc;

use tracing::{error, info};

mod host_abi;
mod ipc;
mod loader;
mod scheduler;
mod store;

use store::{Store, spawn_store_worker};

/// Re-exec ourselves through litebox with syscall interception.
/// Strips `--sandbox` from args so the inner invocation runs normally.
#[cfg(target_arch = "x86_64")]
fn sandbox_exec() -> ! {
    use clap::Parser;

    let exe = std::env::current_exe().expect("cannot resolve own path");
    // Forward all args except --sandbox
    let inner_args: Vec<String> = std::env::args().filter(|a| a != "--sandbox").collect();

    let cli_args = litebox_runner_linux_userland::CliArgs::parse_from(
        ["litebox", "-Z", "unstable", "--interception-backend", "rewriter", "--"]
            .into_iter()
            .map(String::from)
            .chain(std::iter::once(exe.to_string_lossy().into_owned()))
            .chain(inner_args.into_iter().skip(1)), // skip argv[0]
    );
    // stdin/stdout are already a socketpair from the daemon — litebox passes them through
    let _ = litebox_runner_linux_userland::run(cli_args);
    std::process::exit(1);
}

struct Args {
    id: u32,
    root: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut id = None;
    let mut root = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--id" => {
                i += 1;
                id = Some(
                    args.get(i)
                        .ok_or("--id requires a value")?
                        .parse::<u32>()
                        .map_err(|e| format!("invalid --id: {e}"))?,
                );
            }
            "--root" => {
                i += 1;
                root = Some(PathBuf::from(
                    args.get(i).ok_or("--root requires a value")?,
                ));
            }
            "--key" => {
                i += 1; // consume but ignore for MVP
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    Ok(Args {
        id: id.ok_or("--id is required")?,
        root: root.ok_or("--root is required")?,
    })
}

fn main() {
    // On x86_64 the daemon invokes `aipex --sandbox --id N --root /path`.
    // We strip --sandbox and re-exec ourselves through litebox for syscall
    // interception. The second invocation (without --sandbox) runs normally.
    #[cfg(target_arch = "x86_64")]
    if std::env::args().any(|a| a == "--sandbox") {
        sandbox_exec();
    }

    // Log to stderr — stdout is reserved for IPC with the daemon.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::WARN.into()),
        )
        .init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("aipex: {e}");
            eprintln!("usage: aipex --id <N> --root <path> [--key <hex>]");
            std::process::exit(1);
        }
    };

    info!("aipex starting (id={}, root={})", args.id, args.root.display());

    // DB lives inside the aipe's private volume
    let db_path = args.root.join("state.db");

    // Channels between IPC and PVM threads
    let (pvm_tx, pvm_rx) = mpsc::channel();
    let (evt_tx, evt_rx) = mpsc::channel();

    // Run tokio runtime for IPC on main thread
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to create tokio runtime");

    let exit_code = rt.block_on(async {
        // Open database (async)
        let store = match Store::open(&db_path).await {
            Ok(s) => s,
            Err(e) => {
                error!("failed to open database: {e}");
                return 1;
            }
        };

        // Spawn store worker — handles DB ops from both scheduler and IPC
        let (store_tx, store_rx) = spawn_store_worker(store);
        let ipc_store_tx = store_tx.clone();

        // Spawn PVM thread with store worker handles
        let pvm_handle = std::thread::Builder::new()
            .name("pvm".into())
            .spawn(move || {
                scheduler::run_scheduler_with_store(
                    pvm_rx,
                    evt_tx,
                    Some(store_tx),
                    Some(store_rx),
                );
            })
            .expect("failed to spawn PVM thread");

        // IPC over stdin/stdout — the sandbox maps a socketpair to these FDs.
        let result = match ipc::run_ipc_stdio(pvm_tx, evt_rx, ipc_store_tx).await {
            Ok(()) => {
                info!("IPC loop exited cleanly");
                0
            }
            Err(e) => {
                error!("IPC error: {e}");
                1
            }
        };

        info!("Waiting for PVM thread...");
        let _ = pvm_handle.join();

        result
    });

    info!("aipex exiting (code={exit_code})");
    std::process::exit(exit_code);
}
