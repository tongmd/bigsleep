mod analyst;
mod bench;
mod engine;
mod history;
mod install;
mod memory;
mod service;
mod store;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{io, path::PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "BigSleep • Periodic memory for registered agent components"
)]
struct Cli {
    #[arg(long, global = true, env = "BIGSLEEP_WORKSPACE")]
    workspace: Option<PathBuf>,
    #[arg(long, global = true, env = "BIGSLEEP_SEEDMEM_URL")]
    seedmem_url: Option<String>,
    #[arg(long, global = true)]
    sync_seedmem: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Memory(memory::Command),
    Init {
        #[arg(long)]
        adapter_command: Option<String>,
        #[arg(long, default_value_t = 90)]
        timeout: u64,
    },
    Observe {
        #[arg(long, allow_hyphen_values = true)]
        text: String,
        #[arg(long, default_value = "correction")]
        kind: String,
    },
    Dream {
        #[arg(long)]
        demo: bool,
        #[arg(long)]
        prepare_only: bool,
    },
    Propose {
        #[arg(long)]
        snapshot: Option<String>,
        #[arg(long)]
        proposal: Option<PathBuf>,
    },
    Wake,
    Feedback {
        #[arg(long)]
        hypothesis: String,
        #[arg(long)]
        decision: String,
        #[arg(long, allow_hyphen_values = true)]
        text: String,
    },
    Status,
    #[command(alias = "evaluate")]
    Gate {
        #[arg(long)]
        candidate: Option<PathBuf>,
        #[arg(long)]
        cycle: Option<String>,
        #[arg(long)]
        report: PathBuf,
    },
    Promote {
        #[arg(long)]
        candidate: Option<PathBuf>,
        #[arg(long)]
        cycle: Option<String>,
        #[arg(long)]
        report: PathBuf,
        #[arg(long)]
        user_approved: bool,
        #[arg(long)]
        seedmem_rules: Option<PathBuf>,
    },
    Rollback {
        #[arg(long)]
        revision: String,
    },
    Mcp {
        #[arg(long)]
        http: Option<std::net::SocketAddr>,
    },
    Install {
        #[arg(long, default_value = "all")]
        targets: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        no_mcp: bool,
        /// Add a local prompt hook to the selected Codex or Claude clients.
        #[arg(long)]
        hooks: bool,
    },
    BenchConcurrency {
        #[arg(long, default_value_t = 48)]
        rounds: usize,
    },
    #[command(hide = true)]
    ServeWorkspace,
}

fn read_json(file: Option<PathBuf>) -> Result<Value> {
    match file {
        Some(path) => service::read_json(std::fs::File::open(path)?),
        None => service::read_json(io::stdin().lock()),
    }
}

fn candidate(path: Option<PathBuf>, cycle: Option<String>, report: PathBuf) -> Result<Value> {
    ensure!(
        path.is_some() ^ cycle.is_some(),
        "Supply exactly one of --candidate or --cycle"
    );
    Ok(
        json!({"candidate_harness":path.map(|path| service::read_text(std::fs::File::open(path)?)).transpose()?,"cycle":cycle,"report":read_json(Some(report))?}),
    )
}

fn run(cli: Cli) -> Result<Option<Value>> {
    let workspace = std::path::absolute(match cli.workspace {
        Some(path) => path,
        None => PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?)
            .join(".bigsleep/workspace"),
    })?;
    let client = service::Client::new(
        workspace,
        cli.seedmem_url
            .or_else(|| cli.sync_seedmem.then(|| "http://127.0.0.1:19504".into())),
    );
    let (method, args) = match cli.command {
        Command::Memory(cmd) => return memory::dispatch(&client.root, cmd),
        Command::Init {
            adapter_command,
            timeout,
        } => (
            "init",
            json!({"adapter_command":adapter_command.map(|cmd| serde_json::from_str::<Value>(&cmd)).transpose()?,"timeout":timeout}),
        ),
        Command::Observe { text, kind } => ("observe", json!({"text":text,"kind":kind})),
        Command::Dream { demo, prepare_only } => {
            ("dream", json!({"demo":demo,"prepare_only":prepare_only}))
        }
        Command::Propose { snapshot, proposal } => {
            let input = read_json(proposal)?;
            (
                "propose",
                if let Some(snapshot) = snapshot {
                    json!({"snapshot_sha256":snapshot,"proposal":input})
                } else {
                    input
                },
            )
        }
        Command::Wake => ("wake", json!({})),
        Command::Feedback {
            hypothesis,
            decision,
            text,
        } => (
            "feedback",
            json!({"hypothesis":hypothesis,"decision":decision,"text":text}),
        ),
        Command::Status => ("status", json!({})),
        Command::Gate {
            candidate: path,
            cycle,
            report,
        } => ("evaluate", candidate(path, cycle, report)?),
        Command::Promote {
            candidate: path,
            cycle,
            report,
            user_approved,
            seedmem_rules,
        } => {
            let mut args = candidate(path, cycle, report)?;
            args["user_approved"] = json!(user_approved);
            if let Some(path) = seedmem_rules {
                args["seedmem_rules"] = read_json(Some(path))?;
            }
            ("promote", args)
        }
        Command::Rollback { revision } => ("rollback", json!({"revision":revision})),
        Command::Mcp { http } => {
            service::mcp(client, http)?;
            return Ok(None);
        }
        Command::Install {
            targets,
            dry_run,
            no_mcp,
            hooks,
        } => {
            return Ok(Some(install::run(
                &client.root,
                &targets,
                dry_run,
                no_mcp,
                hooks,
            )?));
        }
        Command::BenchConcurrency { rounds } => return Ok(Some(bench::run(rounds)?)),
        Command::ServeWorkspace => {
            service::serve(&client.root)?;
            return Ok(None);
        }
    };
    Ok(Some(
        client
            .call(method, args)
            .with_context(|| format!("{method} failed"))?,
    ))
}

fn main() {
    let cli = Cli::parse();
    let protocol_only = matches!(cli.command, Command::Mcp { .. } | Command::ServeWorkspace);
    match run(cli) {
        Ok(Some(output)) => println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("serialize result")
        ),
        Ok(None) => (),
        Err(error) => {
            if protocol_only {
                eprintln!("BigSleep: {error:#}");
            } else {
                println!(
                    "{}",
                    json!({"status":"error","reason":format!("{error:#}")})
                );
            }
            std::process::exit(2);
        }
    }
}
