use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use cogitator::gateway;
use cogitator::manager::{self, Manager};
use cogitator_core::config::Config;
use cogitator_core::keys::{KeyStore, Scope};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "cogitator", version)]
struct Cli {
    #[arg(long, global = true, default_value = "cogitator.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the agent and gateway.
    Serve,
    /// Check the config file and exit.
    Check,
    #[command(subcommand)]
    Keys(KeysCmd),
}

#[derive(Subcommand)]
enum KeysCmd {
    New {
        name: String,
        #[arg(long, default_value = "infer", value_parser = parse_scope)]
        scope: Scope,
    },
    Ls,
    Revoke {
        id: String,
    },
}

fn parse_scope(s: &str) -> Result<Scope, String> {
    match s {
        "infer" => Ok(Scope::Infer),
        "manage" => Ok(Scope::Manage),
        "admin" => Ok(Scope::Admin),
        _ => Err("scope must be infer, manage or admin".into()),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();
    let cfg = Config::load(&cli.config).with_context(|| format!("loading {}", cli.config.display()))?;
    let keys_path = cfg.data_dir.join("keys.json");

    match cli.command {
        Cmd::Check => println!("config ok: {} engine(s)", cfg.engines.len()),
        Cmd::Keys(KeysCmd::New { name, scope }) => {
            let mut store = KeyStore::open(&keys_path)?;
            let secret = store.create(&name, scope)?;
            println!("{secret}");
            eprintln!("this key is shown once; store it now");
        }
        Cmd::Keys(KeysCmd::Ls) => {
            let store = KeyStore::open(&keys_path)?;
            for k in store.list() {
                println!("{}  {:<16} {:?}  {}...{}", k.id, k.name, k.scope, k.prefix, if k.revoked { "  revoked" } else { "" });
            }
        }
        Cmd::Keys(KeysCmd::Revoke { id }) => {
            KeyStore::open(&keys_path)?.revoke(&id)?;
            println!("revoked {id}");
        }
        Cmd::Serve => {
            let manager = Manager::new(&cfg);
            manager::spawn_idle_sweeper(manager.clone());
            let state = gateway::app_state(manager.clone(), keys_path)?;
            let listener = tokio::net::TcpListener::bind(&cfg.listen).await.with_context(|| format!("binding {}", cfg.listen))?;
            tracing::info!(listen = %cfg.listen, "cogitator is up");
            axum::serve(listener, gateway::router(state))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
            manager.shutdown().await;
        }
    }
    Ok(())
}
