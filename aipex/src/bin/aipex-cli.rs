//! CLI testing tool for aipex — runs pipelines against a local aipex process.
//!
//! Usage:
//!   aipex-cli run <skill> <method> [args...]   — execute a skill method
//!   aipex-cli run <script>                     — pipeline (skill | skill)
//!   aipex-cli shell                            — interactive REPL (future)
//!
//! Reads `aipe.toml` for skill definitions. Skills listed by path are read as
//! RISC-V ELF binaries and transpiled to PVM bytecode in memory.

use std::collections::HashMap;
use std::path::Path;

use aipex::client::{AipexClient, AipexConfig};
use aipex::config::{self, LoadedSkill};
use aipex::message;
use qdos_system_api::aipex::ResolvedWireStage;
use qdos_system_api::msg::skill::SkillSource;
use qdos_system_api::pipeline;
use tokio::io;
use tracing::info;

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
        eprintln!("usage: aipex-cli run <skill> <method> [args...]");
        eprintln!("       aipex-cli shell");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "run" => {
            if args.len() < 3 {
                eprintln!("usage: aipex-cli run <skill> <method> [args...]");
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
            eprintln!("usage: aipex-cli run <skill> <method> [args...]");
            std::process::exit(1);
        }
    }

    Ok(())
}

fn print_available_skills(skills: &[LoadedSkill]) {
    eprintln!("\navailable skills:");
    for skill in skills {
        if let Some(schema) = &skill.schema {
            eprintln!("  {} v{}", skill.name, schema.version);
            for msg in &schema.messages {
                let params: Vec<String> = msg
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, p.ty))
                    .collect();
                if params.is_empty() {
                    eprintln!("    {} → {}", msg.name, msg.returns);
                } else {
                    eprintln!("    {} ({}) → {}", msg.name, params.join(", "), msg.returns);
                }
            }
        } else {
            eprintln!("  {} (no schema)", skill.name);
        }
    }
}

fn print_skill_methods(skill: &LoadedSkill) {
    if let Some(schema) = &skill.schema {
        eprintln!("\n{} v{} methods:", skill.name, schema.version);
        for msg in &schema.messages {
            let params: Vec<String> = msg
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty))
                .collect();
            if params.is_empty() {
                eprintln!("  {} → {}", msg.name, msg.returns);
            } else {
                eprintln!("  {} ({}) → {}", msg.name, params.join(", "), msg.returns);
            }
        }
    }
}

async fn cmd_run(script: &str) -> io::Result<()> {
    let config_path = Path::new("aipe.toml");
    let (cfg, skills) = if config_path.exists() {
        config::load_and_transpile(config_path).map_err(io::Error::other)?
    } else {
        (
            config::AipeConfig {
                store: Default::default(),
                skills: Default::default(),
            },
            Vec::new(),
        )
    };

    // Build skill lookup table: name → index.
    let skill_index: HashMap<&str, usize> = skills
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.as_str(), i))
        .collect();

    // Parse the script into pipeline stages.
    let stages =
        pipeline::parse(script).map_err(|e| io::Error::other(format!("parse error: {e}")))?;

    // Resolve each stage — look up the skill name in loaded skills.
    let mut resolved: Vec<ResolvedWireStage> = Vec::with_capacity(stages.len());
    for s in stages {
        let Some(&idx) = skill_index.get(s.skill.as_str()) else {
            eprintln!("error: unknown skill '{}'", s.skill);
            print_available_skills(&skills);
            std::process::exit(1);
        };

        let skill = &skills[idx];

        // If the skill has a schema, validate method and build serialized message.
        let serialized_msg = if let Some(schema) = &skill.schema {
            if s.args.is_empty() {
                eprintln!("error: skill '{}' requires a method", s.skill);
                print_skill_methods(skill);
                std::process::exit(1);
            }
            let method = &s.args[0];
            if !schema.messages.iter().any(|m| m.name == *method) {
                eprintln!("error: '{}' has no method '{method}'", s.skill);
                print_skill_methods(skill);
                std::process::exit(1);
            }
            let method_args = &s.args[1..];
            match message::build_message(schema, method, method_args) {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        } else {
            None
        };

        resolved.push(ResolvedWireStage {
            name: s.skill,
            source: SkillSource::Pvm(skill.pvm_blob.clone()),
            args: s.args,
            message: serialized_msg,
        });
    }

    info!("spawning aipex process");

    // Spawn aipex process.
    let client = AipexClient::spawn(AipexConfig {
        id: 1,
        db_path: cfg.store.path,
    })
    .await?;

    // Keep stage metadata for decoding output.
    let resolved_stages: Vec<_> = resolved
        .iter()
        .map(|s| (s.name.clone(), s.args.clone()))
        .collect();

    // Execute.
    let exec_id = 1;
    let mut handle = client.exec(exec_id, resolved, 1_000_000_000).await;

    // Stream events.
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
                    // Output is a rkyv-serialized reply enum (AlignedVec<16>).
                    // Layout: [padding...][variant_tag: u32 LE][payload...]
                    // The archived data sits at the END of the aligned buffer.
                    // For a reply enum with a primitive payload, we can extract
                    // the value from the last bytes.
                    let return_type = resolved_stages
                        .first()
                        .and_then(|(name, args)| {
                            let skill = skills.iter().find(|sk| &sk.name == name)?;
                            let schema = skill.schema.as_ref()?;
                            let method = args.first()?;
                            let msg = schema.messages.iter().find(|m| m.name == *method)?;
                            Some(msg.returns.as_str())
                        });

                    eprintln!("output ({} bytes): {:02x?}", output.len(), &output);
                    eprintln!("return_type: {:?}", return_type);
                    match message::decode_reply(&output, return_type) {
                        Some(text) => println!("{text}"),
                        None => eprintln!("({} bytes binary output)", output.len()),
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
