use std::path::PathBuf;
use std::sync::mpsc;

use tracing::{error, info};

mod host_abi;
mod ipc;
mod loader;
mod pipeline;
mod scheduler;
mod store;

use store::Store;
use store::spawn_store_worker;

struct Args {
    id: u32,
    db: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut id = None;
    let mut db = None;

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
            "--db" => {
                i += 1;
                db = Some(PathBuf::from(
                    args.get(i).ok_or("--db requires a value")?,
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
        db: db.ok_or("--db is required")?,
    })
}

fn main() {
    // Log to stderr — stdout is reserved for IPC with the daemon.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("aipex: {e}");
            eprintln!("usage: aipex --id <N> --db <path> [--key <hex>]");
            std::process::exit(1);
        }
    };

    info!("aipex starting (id={}, db={})", args.id, args.db.display());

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
        let store = match Store::open(&args.db).await {
            Ok(s) => s,
            Err(e) => {
                error!("failed to open database: {e}");
                return 1;
            }
        };

        // Spawn store worker — handles DB ops from the scheduler thread
        let (store_tx, store_rx) = spawn_store_worker(store);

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

        // Open a second Store connection for IPC state persistence fallback
        let ipc_store = match Store::open(&args.db).await {
            Ok(s) => s,
            Err(e) => {
                error!("failed to open IPC database: {e}");
                return 1;
            }
        };

        // IPC over stdin/stdout — the sandbox maps a socketpair to these FDs.
        let result = match ipc::run_ipc_stdio(ipc_store, pvm_tx, evt_rx, None).await {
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
