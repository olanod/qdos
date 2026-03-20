//! CLI testing tool for aipex — runs pipelines against a local aipex process.
//!
//! Usage:
//!   aipex-cli run <script>        — one-shot pipeline execution
//!   aipex-cli shell               — interactive REPL (future)
//!
//! Reads `aipe.toml` from the current directory for configuration.

use std::path::PathBuf;

use aipex::client::{AipexClient, AipexConfig};
use qdos_system_api::aipex::ResolvedWireStage;
use qdos_system_api::msg::skill::SkillSource;
use qdos_system_api::pipeline;
use tokio::io;

/// Configuration loaded from `aipe.toml`.
struct CliConfig {
    id: u32,
    db_path: PathBuf,
    skills: Vec<String>,
}

impl Default for CliConfig {
    fn default() -> Self {
        CliConfig {
            id: 1,
            db_path: PathBuf::from("./aipex-state.db"),
            skills: Vec::new(),
        }
    }
}

fn load_config() -> CliConfig {
    // TODO: Parse aipe.toml when available. For now use defaults.
    let mut config = CliConfig::default();

    if let Ok(content) = std::fs::read_to_string("aipe.toml") {
        // Minimal key=value parsing for MVP
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with("name") {
                // [aipe] name — informational only
            } else if line.starts_with("path") {
                if let Some(val) = extract_toml_string(line) {
                    config.db_path = PathBuf::from(val);
                }
            }
        }
    }

    config
}

fn extract_toml_string(line: &str) -> Option<&str> {
    let val = line.split('=').nth(1)?.trim();
    val.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::WARN.into()),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();

    if args.len() < 2 {
        eprintln!("usage: aipex-cli run <script>");
        eprintln!("       aipex-cli shell");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "run" => {
            if args.len() < 3 {
                eprintln!("usage: aipex-cli run <script>");
                std::process::exit(1);
            }
            let script = args[2..].join(" ");
            cmd_run(&script).await?;
        }
        "shell" => {
            eprintln!("interactive shell not yet implemented");
            std::process::exit(1);
        }
        other => {
            eprintln!("unknown command: {other}");
            eprintln!("usage: aipex-cli run <script>");
            std::process::exit(1);
        }
    }

    Ok(())
}

async fn cmd_run(script: &str) -> io::Result<()> {
    let config = load_config();

    // Parse the script
    let stages = pipeline::parse(script)
        .map_err(|e| io::Error::other(format!("parse error: {e}")))?;

    // Resolve stages — for CLI, all skills are treated as inline
    let resolved: Vec<ResolvedWireStage> = stages
        .into_iter()
        .map(|s| ResolvedWireStage {
            name: s.skill.clone(),
            source: SkillSource::Inline(s.skill),
            args: s.args,
        })
        .collect();

    // Spawn aipex process
    let client = AipexClient::spawn(AipexConfig {
        id: config.id,
        db_path: config.db_path,
    })
    .await?;

    // Execute
    let exec_id = 1;
    let mut handle = client.exec(exec_id, resolved, 10_000_000).await;

    // Stream events
    while let Some(evt) = handle.next().await {
        use aipex::client::ExecEvent;
        match evt {
            ExecEvent::Log { source, content } => {
                eprintln!("[{source}] {content}");
            }
            ExecEvent::Emit { source, data } => {
                eprintln!("[{source}] emit: {} bytes", data.len());
            }
            ExecEvent::Done { output, gas_used } => {
                if !output.is_empty() {
                    match std::str::from_utf8(&output) {
                        Ok(s) => print!("{s}"),
                        Err(_) => {
                            eprintln!("({} bytes binary output)", output.len());
                        }
                    }
                }
                eprintln!("gas used: {gas_used}");
                break;
            }
            ExecEvent::Error(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }

    client.shutdown();
    Ok(())
}
