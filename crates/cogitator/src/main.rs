use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use cogitator::gateway;
use cogitator::installer;
use cogitator::manager::{self, Manager};
use cogitator::sharing;
use cogitator_core::manifest::Manifest;
use cogitator_core::config::Config;
use cogitator_core::keys::{Class, GrantKind, KeyStore, Scope, ShareGrant, ShareModel};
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
    /// Write a config for this machine (and a launchd service file on macOS); needs no existing config.
    Init(InitArgs),
    /// Start Cogitator with the machine (Linux: a systemd unit that runs at boot, before anyone logs in).
    #[command(subcommand)]
    Service(ServiceCmd),
    /// Run the agent and gateway.
    Serve,
    /// Check the config file and exit.
    Check,
    /// Propose peer backups for engines that have none.
    #[command(subcommand)]
    Backups(BackupsCmd),
    #[command(subcommand)]
    Keys(KeysCmd),
    #[command(subcommand)]
    Share(ShareCmd),
    #[command(subcommand)]
    Engines(EnginesCmd),
    #[command(subcommand)]
    Models(ModelsCmd),
    /// Review and decide install requests from agents (needs a manage key in COGITATOR_KEY or COGITATOR_KEY_FILE).
    #[command(subcommand)]
    Installs(InstallsCmd),
    /// Run a program with memory borrowed from local models, and give it back when the program exits
    Lease(LeaseArgs),
    /// Serve the MCP tools over stdio using COGITATOR_KEY or COGITATOR_KEY_FILE.
    Mcp,
    /// Compare models on the same inputs: run a suite on a model, then read the comparison.
    #[command(subcommand)]
    Bench(BenchCmd),
}

#[derive(clap::Args)]
struct LeaseArgs {
    /// Video memory the program needs, in MB
    #[arg(long, default_value_t = 0)]
    vram_mb: u64,
    /// System memory that must be available, in MB
    #[arg(long, default_value_t = 0)]
    ram_mb: u64,
    /// Name shown for the lease [default: the program's file name]
    #[arg(long)]
    holder: Option<String>,
    /// What the memory is for, up to 200 characters
    #[arg(long)]
    reason: Option<String>,
    /// Time limit for the lease, in seconds [default: as long as the host allows]
    #[arg(long)]
    ttl_secs: Option<u64>,
    /// Seconds to keep trying for the memory before giving up
    #[arg(long, default_value_t = 0)]
    wait_secs: u64,
    /// The program to run and its arguments, after --
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

#[derive(Subcommand)]
enum BackupsCmd {
    /// Rank peer models and optionally insert the proposed backups into the config.
    Suggest {
        #[arg(long)]
        write: bool,
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(0..=2))]
        max: u8,
    },
}

#[derive(Subcommand)]
enum BenchCmd {
    /// List the suites and how many runs each has.
    Ls {
        /// The folder of suites: `<dir>/<type>/<suite>/suite.toml`.
        #[arg(long, default_value = "bench")]
        dir: PathBuf,
    },
    /// Send every input of a suite to one model and record the scores in the data folder's bench/results.jsonl.
    Run {
        suite: String,
        /// The model id to ask (any runner but command), or a name for the run (command).
        #[arg(long)]
        model: String,
        #[arg(long, default_value = "bench")]
        dir: PathBuf,
        /// For a command suite: a shell command that prints the answer, with {input} where the file path goes.
        #[arg(long)]
        command: Option<String>,
        /// Run a text suite with another runner: chat, or systemone for a decision model (the suite's [labels] are its options).
        #[arg(long)]
        runner: Option<String>,
        /// For a tts suite: the transcription model that listens to the speech.
        #[arg(long)]
        judge: Option<String>,
        /// The quant or precision, recorded with the run.
        #[arg(long)]
        quant: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Print the comparison table for a suite.
    Report {
        suite: String,
        #[arg(long, default_value = "bench")]
        dir: PathBuf,
    },
}

#[derive(clap::Args)]
struct InitArgs {
    /// Where Cogitator lives on this machine; defaults to the platform's per-user folder.
    #[arg(long)]
    home: Option<PathBuf>,
    /// This machine's name in the fleet.
    #[arg(long)]
    name: Option<String>,
    /// Address the gateway listens on; use 0.0.0.0:8470 for other machines to reach it.
    #[arg(long, default_value = "127.0.0.1:8470")]
    listen: String,
    /// Memory the ledger may account for, in MB; detected where the platform allows.
    #[arg(long)]
    ledger_total: Option<u64>,
    /// Memory kept free for the system and other programs, in MB; defaults to 60% of the total.
    #[arg(long)]
    ledger_floor: Option<u64>,
    /// Another Cogitator: `name,url` or `name,url,key_file`. Repeat for more.
    #[arg(long = "peer")]
    peers: Vec<String>,
    /// A role: `name=model,model@peer`, with `;refuse` at the end to forbid answering from a different model. Repeat for more.
    #[arg(long = "role")]
    roles: Vec<String>,
    /// A shared machine (someone else games on it): gate every engine so a running game empties the GPU and takes this machine off the fleet roster until the game exits.
    #[arg(long)]
    gated: bool,
    /// With --gated, an executable name that counts as a game. Steam launches are recognized on their own. Repeat for more.
    #[arg(long = "game")]
    games: Vec<String>,
    /// Replace an existing config.
    #[arg(long)]
    force: bool,
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Linux: install the systemd unit for this config, enable it and start it (run with sudo).
    Install {
        /// The account the service runs as, which defaults to the one that ran sudo.
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Subcommand)]
enum InstallsCmd {
    /// List install requests and their status.
    Ls,
    /// Approve a request: the download starts now.
    Approve { id: String },
    /// Deny a request.
    Deny { id: String },
}

#[derive(Subcommand)]
enum EnginesCmd {
    /// List the pinned engine builds this version can install.
    Ls,
    /// Download, verify and unpack a pinned engine build.
    Install {
        id: String,
        #[arg(long)]
        variant: Option<String>,
    },
    /// Show the engine builds installed on this machine, which engines run them, and with --upstream the newest release of each.
    Inventory {
        #[arg(long)]
        upstream: bool,
    },
    /// Download the newest release of one engine next to the build in use, check its hashes against the release feed, and smoke-test it. With --switch, also repoint this config at it (a backup is kept); restart the service afterwards.
    /// Stage and (with --switch) switch every engine this config uses; exit code 10 when a switch happened, so a wrapper can restart.
    Auto {
        #[arg(long)]
        switch: bool,
    },
    Stage {
        id: String,
        /// The hardware variant to stage; default is the one this machine runs now.
        #[arg(long)]
        variant: Option<String>,
        #[arg(long)]
        switch: bool,
    },
    /// Show what the newest upstream release of each pinned engine would change: which builds have a matching, digest-verified asset. Installs nothing.
    Updates {
        /// Print the catalog entry for this engine at the newest release (only the builds with a complete match), ready to paste into engines.toml.
        #[arg(long)]
        emit: Option<String>,
    },
}

#[derive(Subcommand)]
enum ModelsCmd {
    /// List downloaded models and how their hashes were established.
    Ls,
    /// Download a model file from Hugging Face at an exact commit.
    Hf {
        repo: String,
        file: String,
        #[arg(long)]
        revision: Option<String>,
    },
    /// List the pinned models this version knows.
    Catalog,
    /// Download a catalog model at its pinned commit and verify every file against the pin.
    Pull { id: String },
    /// Record a catalog model whose files are already in a folder, after checking each against the pin.
    Adopt { id: String, folder: PathBuf },
    /// Download a model file from a direct URL.
    Url {
        url: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        sha256: Option<String>,
    },
}

#[derive(Subcommand)]
enum KeysCmd {
    New {
        name: String,
        #[arg(long, default_value = "infer", value_parser = parse_scope)]
        scope: Scope,
        /// A low key waits instead of evicting; an interactive key may preempt automated work.
        #[arg(long, default_value = "normal", value_parser = parse_class, conflicts_with = "models")]
        class: Class,
        #[arg(long, value_delimiter = ',', value_parser = parse_share_model, required_if_eq("scope", "share"))]
        models: Vec<ShareModel>,
    },
    Ls,
    Revoke {
        id: String,
    },
}

#[derive(Subcommand)]
enum ShareCmd {
    /// Make a one-time invite for a device.
    Invite {
        person: String,
        #[arg(long, value_delimiter = ',', value_parser = parse_grant)]
        grants: Vec<ShareGrant>,
        #[arg(long)]
        url: Option<String>,
    },
    Add {
        name: String,
        #[arg(long, value_delimiter = ',', value_parser = parse_share_model, required = true)]
        models: Vec<ShareModel>,
        #[arg(long, default_value = "")]
        url: String,
    },
    List,
    Grant {
        person: String,
        #[arg(value_parser = parse_grant)]
        grant: ShareGrant,
    },
    Ungrant {
        person: String,
        #[arg(value_parser = parse_grant)]
        grant: ShareGrant,
    },
    Set {
        name_or_id: String,
        #[arg(long, value_delimiter = ',', value_parser = parse_share_model, required = true)]
        models: Vec<ShareModel>,
    },
    Revoke {
        name_or_id: String,
        #[arg(long)]
        device: Option<String>,
    },
    Requests,
    Approve {
        id: String,
        #[arg(long, default_value = "low", value_parser = parse_share_class)]
        class: Class,
        #[arg(long, value_parser = parse_grant)]
        grant: Option<ShareGrant>,
    },
    Deny {
        id: String,
        #[arg(long)]
        note: Option<String>,
    },
}

fn parse_share_class(class: &str) -> Result<Class, String> {
    match class {
        "low" => Ok(Class::Low),
        "normal" => Ok(Class::Normal),
        _ => Err("class must be low or normal".into()),
    }
}

fn parse_grant(value: &str) -> Result<ShareGrant, String> {
    let (id, class) = value.rsplit_once('=').map_or(Ok((value, Class::Low)), |(id, class)| {
        parse_share_class(class).map(|class| (id, class))
    })?;
    let (id, kind) = if let Some(id) = id.strip_prefix("model:") {
        (id, GrantKind::Model)
    } else {
        (id.strip_prefix("role:").unwrap_or(id), GrantKind::Role)
    };
    if !cogitator_core::keys::valid_share_text(id, 256) {
        return Err("invalid grant id".into());
    }
    Ok(ShareGrant { id: id.to_string(), kind, class })
}

fn parse_share_model(s: &str) -> Result<ShareModel, String> {
    let (id, class) = s.rsplit_once('=').ok_or("use id=low or id=normal")?;
    Ok(ShareModel { id: id.trim().to_string(), class: parse_class(class.trim())? })
}

fn parse_class(s: &str) -> Result<Class, String> {
    match s {
        "normal" => Ok(Class::Normal),
        "low" => Ok(Class::Low),
        "interactive" => Ok(Class::Interactive),
        _ => Err("class must be normal, low, or interactive".into()),
    }
}

fn parse_scope(s: &str) -> Result<Scope, String> {
    match s {
        "share" => Ok(Scope::Share),
        "infer" => Ok(Scope::Infer),
        "manage" => Ok(Scope::Manage),
        "admin" => Ok(Scope::Admin),
        _ => Err("scope must be share, infer, manage, or admin".into()),
    }
}

fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(concat!("cogitator/", env!("CARGO_PKG_VERSION"))).build()?)
}

fn show_progress(name: &str, done: u64, total: Option<u64>) {
    match total {
        Some(t) if t > 0 => eprint!("\r{name}: {} / {} MB ({}%)   ", done / 1_000_000, t / 1_000_000, done * 100 / t),
        _ => eprint!("\r{name}: {} MB   ", done / 1_000_000),
    }
}

/// The server logs to `<data_dir>/logs/cogitator.log` so it can run with no console; other commands log to the terminal.
fn init_logging(cfg: &Config, to_file: bool) {
    if to_file {
        let dir = cfg.data_dir.join("logs");
        let file = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(dir.join("cogitator.log")));
        if let Ok(f) = file {
            tracing_subscriber::fmt().with_ansi(false).with_writer(std::sync::Mutex::new(f)).init();
            return;
        }
    }
    tracing_subscriber::fmt::init();
}

/// Stages the newest build of one engine in the variant this machine runs, and with `switch` repoints the config at it.
/// Returns how many config paths changed.
async fn stage_engine(config: &std::path::Path, cfg: &cogitator_core::config::Config, client: &reqwest::Client, id: &str, variant: Option<String>, switch: bool) -> Result<usize> {
    let manifest = Manifest::bundled();
    let spec = manifest.engine(id)?;
    let release = cogitator::inventory::newest_release_cached(client, &cfg.data_dir, id).await.map_err(|why| anyhow::anyhow!(why))?;
    let found = cogitator::inventory::scan(&cfg.data_dir, &manifest, &cfg.engines);
    let in_use: Vec<&cogitator::inventory::Installed> = found.iter().filter(|i| i.engine == id && !i.used_by.is_empty()).collect();
    let variant = match variant.or_else(|| in_use.first().map(|i| i.variant.clone())) {
        Some(v) => v,
        None => cogitator_core::manifest::host_platform_first_variant(spec).ok_or_else(|| anyhow::anyhow!("{id} has no build for this machine"))?,
    };
    let staged = cogitator::updater::stage(client, &cfg.data_dir, spec, &release, &variant, &show_progress).await.map_err(|why| anyhow::anyhow!(why))?;
    eprintln!();
    println!("{} {} -> {} ({}): {}{}", staged.engine, staged.from, staged.to, staged.variant, staged.dir.display(), if staged.already { " (already on disk)" } else { "" });
    match &staged.smoke {
        Ok(line) => println!("smoke test passed: {line}"),
        Err(why) => println!("smoke test FAILED: {why}"),
    }
    let mut changed_total = 0;
    if switch {
        if staged.smoke.is_err() {
            anyhow::bail!("not switching: the staged build failed its smoke test");
        }
        let text = std::fs::read_to_string(config)?;
        let mut next = text.clone();
        let mut changed = 0;
        for old in in_use.iter().filter(|i| i.dir != staged.dir) {
            let (t, n) = cogitator::updater::repoint(&next, &old.dir.to_string_lossy(), &staged.dir.to_string_lossy());
            next = t;
            changed += n;
        }
        if changed == 0 {
            println!("nothing in {} points at an older build; nothing switched", config.display());
        } else {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
            let backup = config.with_extension(format!("toml.bak-{stamp}"));
            std::fs::write(&backup, &text)?;
            std::fs::write(config, next)?;
            changed_total = changed;
        println!("switched {changed} path(s); the old config is at {}. Restart the service to use the new build; to roll back, put that file back.", backup.display());
        }
    }
    Ok(changed_total)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Cmd::Init(args) = &cli.command {
        return run_init(args);
    }
    if let Cmd::Service(ServiceCmd::Install { user }) = &cli.command {
        return run_service_install(&cli.config, user.as_deref());
    }
    // A missing config file is fine here, because a lease needs only the gateway's address.
    if let Cmd::Lease(args) = &cli.command {
        let listen = if cli.config.exists() {
            Config::load(&cli.config).with_context(|| format!("loading {}", cli.config.display()))?.listen
        } else {
            "127.0.0.1:8470".to_string()
        };
        let gw = cogitator::client::Gateway::from_env(&listen)?;
        let plan = cogitator::lease_run::Plan {
            holder: args.holder.clone(),
            reason: args.reason.clone().unwrap_or_default(),
            vram_mb: args.vram_mb,
            ram_mb: args.ram_mb,
            ttl_secs: args.ttl_secs,
            wait_secs: args.wait_secs,
            command: args.command.clone(),
        };
        std::process::exit(cogitator::lease_run::run(&gw, plan).await?);
    }
    let cfg = Config::load(&cli.config).with_context(|| format!("loading {}", cli.config.display()))?;
    init_logging(&cfg, matches!(cli.command, Cmd::Serve));
    let keys_path = cfg.data_dir.join("keys.json");
    let is_role = |name: &str| cfg.roles.iter().any(|role| role.name == name);

    match cli.command {
        Cmd::Init(_) | Cmd::Service(_) | Cmd::Lease(_) => unreachable!("handled before the config loads"),
        Cmd::Backups(BackupsCmd::Suggest { write, max }) => {
            cogitator::suggest::run(&cli.config, &cfg, write, usize::from(max)).await?;
        }
        Cmd::Check => {
            for engine in &cfg.engines {
                if engine.backups.len() > 2 {
                    eprintln!("warning: engine {} lists {} backups; one or two are expected", engine.id, engine.backups.len());
                }
            }
            println!("config ok: {} engine(s)", cfg.engines.len());
        }
        Cmd::Keys(KeysCmd::New { name, scope, class, models }) => {
            let mut store = KeyStore::open(&keys_path)?;
            let secret = if scope == Scope::Share {
                store.create_share(&name, models)?
            } else {
                anyhow::ensure!(models.is_empty(), "--models requires --scope share");
                store.create_with_class(&name, scope, class)?
            };
            println!("{secret}");
            eprintln!("this key is shown once; store it now");
        }
        Cmd::Keys(KeysCmd::Ls) => {
            let store = KeyStore::open(&keys_path)?;
            for k in store.list() {
                println!("{}  {:<16} {:?}  {:?}  {}...{}", k.id, k.name, k.scope, k.class, k.prefix, if k.revoked { "  revoked" } else { "" });
            }
        }
        Cmd::Keys(KeysCmd::Revoke { id }) => {
            let mut store = KeyStore::open(&keys_path)?;
            if let Some(person) = store.list().iter().find(|key| key.id == id).and_then(|key| key.person.as_deref()) {
                let tokens = sharing::token_client(&cfg.sharing).ok().flatten();
                sharing::revoke(&keys_path, tokens.as_deref(), person, Some(&id)).await?;
            } else {
                store.revoke(&id)?;
            }
            println!("revoked {id}");
        }
        Cmd::Share(ShareCmd::Invite { person, grants, url }) => {
            let invite = sharing::issue_invite(&mut KeyStore::open(&keys_path)?,
                url.as_deref().or(cfg.sharing.public_base_url.as_deref()), &person, grants)?;
            println!("{}", invite.code);
            println!("augur share join {}", invite.code);
        }
        Cmd::Share(ShareCmd::Add { name, models, url }) => {
            let secret = KeyStore::open(&keys_path)?.create_share(&name, models.clone())?;
            println!("{}", serde_json::json!({"cogitator_share": 1, "url": url, "key": secret, "models": models}));
        }
        Cmd::Share(ShareCmd::List) => {
            let store = KeyStore::open(&keys_path)?;
            println!("{}", serde_json::to_string(&sharing::people(&store, is_role))?);
        }
        Cmd::Share(ShareCmd::Set { name_or_id, models }) => {
            let mut store = KeyStore::open(&keys_path)?;
            store.set_share_models(&name_or_id, models)?;
        }
        Cmd::Share(ShareCmd::Grant { person, grant }) => {
            KeyStore::open(&keys_path)?.edit_grant(&person, grant, false, is_role)?;
        }
        Cmd::Share(ShareCmd::Ungrant { person, grant }) => {
            KeyStore::open(&keys_path)?.edit_grant(&person, grant, true, is_role)?;
        }
        Cmd::Share(ShareCmd::Requests) => {
            let store = KeyStore::open(&keys_path)?;
            println!("{}", serde_json::to_string(&sharing::requests(&store))?);
        }
        Cmd::Share(ShareCmd::Approve { id, class, grant }) => {
            let request = KeyStore::open(&keys_path)?.decide(&id, Some((class, grant)), None, is_role)?;
            println!("{}", serde_json::to_string(&request)?);
        }
        Cmd::Share(ShareCmd::Deny { id, note }) => {
            let request = KeyStore::open(&keys_path)?.decide(&id, None, note, is_role)?;
            println!("{}", serde_json::to_string(&request)?);
        }
        Cmd::Share(ShareCmd::Revoke { name_or_id, device }) => {
            let tokens = sharing::token_client(&cfg.sharing).ok().flatten();
            sharing::revoke(&keys_path, tokens.as_deref(), &name_or_id, device.as_deref()).await?;
            println!("revoked");
        }
        Cmd::Engines(EnginesCmd::Ls) => {
            let manifest = Manifest::bundled();
            for e in &manifest.engines {
                for a in &e.artifacts {
                    let dir = installer::engine_dir(&cfg.data_dir, e, &a.variant);
                    let state = if dir.join(".installed.json").exists() { "installed" } else { "not installed" };
                    println!("{:<10} {:<8} {:<16} {:<14} {:>9} MB  {}", e.id, e.version, a.platform, a.variant, a.size / 1_000_000, state);
                }
            }
        }
        Cmd::Engines(EnginesCmd::Inventory { upstream }) => {
            let manifest = Manifest::bundled();
            let found = cogitator::inventory::scan(&cfg.data_dir, &manifest, &cfg.engines);
            let client = http_client()?;
            let mut newest: std::collections::HashMap<String, Result<String, String>> = std::collections::HashMap::new();
            if upstream {
                for engine in found.iter().map(|i| i.engine.clone()).collect::<std::collections::BTreeSet<_>>() {
                    let tag = cogitator::inventory::latest_upstream(&client, &cfg.data_dir, &engine).await;
                    newest.insert(engine, tag);
                }
            }
            println!("{:<15} {:<20} {:<12} {:<7} {:<22} {}", "engine", "version", "variant", "pinned", "used by", if upstream { "newest upstream" } else { "" });
            for i in &found {
                let used = if i.used_by.is_empty() { "-".to_string() } else { i.used_by.join(",") };
                let tag = newest.get(&i.engine).map(|t| t.clone().unwrap_or_else(|why| format!("unknown ({why})"))).unwrap_or_default();
                println!("{:<15} {:<20} {:<12} {:<7} {:<22} {}", i.engine, i.version, i.variant, if i.pinned { "yes" } else { "no" }, used, tag);
            }
        }
        Cmd::Engines(EnginesCmd::Stage { id, variant, switch }) => {
            let client = http_client()?;
            stage_engine(&cli.config, &cfg, &client, &id, variant, switch).await?;
        }
        Cmd::Engines(EnginesCmd::Auto { switch }) => {
            let manifest = Manifest::bundled();
            let client = http_client()?;
            let found = cogitator::inventory::scan(&cfg.data_dir, &manifest, &cfg.engines);
            let ids: std::collections::BTreeSet<String> = found.iter().filter(|i| !i.used_by.is_empty()).map(|i| i.engine.clone()).collect();
            let mut switched = 0;
            for id in ids {
                println!("== {id}");
                match stage_engine(&cli.config, &cfg, &client, &id, None, switch).await {
                    Ok(n) => switched += n,
                    Err(why) => println!("skipped: {why}"),
                }
            }
            if switched > 0 {
                println!("{switched} path(s) switched in total; restart the service to use the new builds.");
                std::process::exit(10);
            }
        }
        Cmd::Engines(EnginesCmd::Updates { emit }) => {
            let manifest = Manifest::bundled();
            let client = http_client()?;
            let platform = cogitator_core::manifest::host_platform();
            if let Some(id) = emit {
                let spec = manifest.engine(&id)?;
                let release = cogitator::inventory::newest_release_cached(&client, &cfg.data_dir, &id).await.map_err(|why| anyhow::anyhow!(why))?;
                let c = cogitator::updater::candidate(spec, &release);
                let builds: std::collections::BTreeSet<(String, String)> = c.matches.iter().map(|(p, _)| (p.platform.clone(), p.variant.clone())).collect();
                let mut moved = c.moved(spec);
                moved.artifacts.retain(|a| c.build_ready(&a.platform, &a.variant));
                eprintln!("{} builds pinned, {} moved to {}", builds.len(), moved.artifacts.len(), c.to);
                println!("{}", toml::to_string(&Manifest { engines: vec![moved] })?);
                return Ok(());
            }
            for spec in &manifest.engines {
                match cogitator::inventory::newest_release_cached(&client, &cfg.data_dir, &spec.id).await {
                    Err(why) => println!("{:<15} {:<20} cannot check: {why}", spec.id, spec.version),
                    Ok(release) => {
                        let c = cogitator::updater::candidate(spec, &release);
                        let kind = if c.prerelease { " (pre-release)" } else { "" };
                        if c.to == c.from {
                            println!("{:<15} {:<20} up to date", spec.id, spec.version);
                            continue;
                        }
                        println!("{:<15} {:<20} -> {}{kind}", spec.id, spec.version, c.to);
                        let mut seen = std::collections::BTreeSet::new();
                        for (pinned, _) in &c.matches {
                            if seen.insert((pinned.platform.clone(), pinned.variant.clone())) {
                                let here = if pinned.platform == platform { " (this machine)" } else { "" };
                                println!("    {:<18} {:<10} {}{here}", pinned.platform, pinned.variant, if c.build_ready(&pinned.platform, &pinned.variant) { "ready" } else { "no complete match" });
                            }
                        }
                    }
                }
            }
        }
        Cmd::Engines(EnginesCmd::Install { id, variant }) => {
            let client = http_client()?;
            let done = installer::install_engine(&client, &Manifest::bundled(), &cfg.data_dir, &id, variant.as_deref(), &show_progress).await?;
            eprintln!();
            println!("{} {}", if done.already { "already installed:" } else { "installed:" }, done.binary.display());
        }
        Cmd::Models(ModelsCmd::Ls) => {
            let lock = installer::ModelLock::load(&cfg.data_dir)?;
            for m in &lock.models {
                println!("{:<48} {:>8} MB  {:?}  {}", m.name, m.size / 1_000_000, m.trust, m.source);
            }
        }
        Cmd::Models(ModelsCmd::Catalog) => {
            let catalog = cogitator_core::catalog::Catalog::for_data(&cfg.data_dir);
            for m in &catalog.models {
                let mb: u64 = m.files.iter().map(|f| f.size).sum::<u64>() / 1_000_000;
                println!("{:<26} {:<10} {:>6} MB  {}", m.id, m.kind, mb, m.title);
                println!("    {}  {}  {}", m.source, m.license, m.provenance);
            }
        }
        Cmd::Models(ModelsCmd::Pull { id }) => {
            let catalog = cogitator_core::catalog::Catalog::for_data(&cfg.data_dir);
            let entry = catalog.get(&id)?;
            let client = http_client()?;
            let recs = installer::pull_catalog(&client, &cfg.data_dir, &installer::hf_endpoint(), entry, &show_progress).await?;
            eprintln!();
            for r in recs {
                println!("{} ({:?}, sha256 {})", r.path.display(), r.trust, r.sha256);
            }
        }
        Cmd::Models(ModelsCmd::Adopt { id, folder }) => {
            let catalog = cogitator_core::catalog::Catalog::for_data(&cfg.data_dir);
            let entry = catalog.get(&id)?;
            for r in installer::adopt_catalog(&cfg.data_dir, entry, &folder)? {
                println!("{} ({:?}, sha256 {})", r.path.display(), r.trust, r.sha256);
            }
        }
        Cmd::Models(ModelsCmd::Hf { repo, file, revision }) => {
            let client = http_client()?;
            let rec = installer::pull_hf(&client, &cfg.data_dir, &installer::hf_endpoint(), &repo, &file, revision.as_deref(), &show_progress).await?;
            eprintln!();
            println!("{} ({:?}, sha256 {})", rec.path.display(), rec.trust, rec.sha256);
        }
        Cmd::Models(ModelsCmd::Url { url, name, sha256 }) => {
            let client = http_client()?;
            let rec = installer::pull_url(&client, &cfg.data_dir, &url, name.as_deref(), sha256.as_deref(), &show_progress).await?;
            eprintln!();
            println!("{} ({:?}, sha256 {})", rec.path.display(), rec.trust, rec.sha256);
        }
        Cmd::Mcp => {
            let gw = cogitator::client::Gateway::from_env(&cfg.listen)?;
            cogitator::mcp::serve(gw).await?;
        }
        Cmd::Bench(BenchCmd::Ls { dir }) => {
            let records = cogitator::bench::load_records(&cfg.data_dir)?;
            for s in cogitator::bench::load_suites(&dir)? {
                let runs = records.iter().filter(|r| r.suite == s.name && r.suite_version == s.version).count();
                println!("{:<24} {:<10} v{:<3} {:>2} input(s)  {:>3} run(s)  {}", s.name, s.kind, s.version, s.inputs.len(), runs, s.description);
            }
        }
        Cmd::Bench(BenchCmd::Report { suite, dir }) => {
            let suite = cogitator::bench::find_suite(&dir, &suite)?;
            print!("{}", cogitator::bench::report(&suite, &cogitator::bench::load_records(&cfg.data_dir)?));
        }
        Cmd::Bench(BenchCmd::Run { suite, model, dir, command, runner, judge, quant, note }) => {
            let suite = cogitator::bench::find_suite(&dir, &suite)?;
            let gw = if command.is_some() { None } else { Some(cogitator::client::Gateway::from_env(&cfg.listen)?) };
            let opts = cogitator::bench::RunOptions { model, command, runner, judge, quant, note };
            let rec = cogitator::bench::run(&suite, &opts, gw.as_ref(), &cfg.data_dir).await?;
            for r in &rec.inputs {
                match &r.error {
                    Some(e) => println!("{:<20} failed: {e}", r.id),
                    None => println!("{:<20} {}  {:.1}s", r.id, r.scores.iter().map(|(k, v)| format!("{k} {v:.3}")).collect::<Vec<_>>().join("  "), r.seconds),
                }
            }
            println!("{}: {} in {:.1}s, {} failed", rec.model, rec.aggregate.iter().map(|(k, v)| format!("{k} {v:.3}")).collect::<Vec<_>>().join("  "), rec.seconds_total, rec.failed);
            println!("recorded in {}", cogitator::bench::results_path(&cfg.data_dir).display());
        }
        Cmd::Installs(cmd) => {
            let gw = cogitator::client::Gateway::from_env(&cfg.listen)?;
            match cmd {
                InstallsCmd::Ls => {
                    let list = gw.get("/v1/cogitator/installs").await?;
                    for r in list["requests"].as_array().into_iter().flatten() {
                        println!(
                            "{}  {:<9} {:<26} by {}  {}",
                            r["id"].as_str().unwrap_or(""),
                            r["status"].as_str().unwrap_or(""),
                            r["catalog_id"].as_str().unwrap_or(""),
                            r["requested_by"].as_str().unwrap_or(""),
                            r["error"].as_str().unwrap_or("")
                        );
                    }
                }
                InstallsCmd::Approve { id } => {
                    let r = gw.post(&format!("/api/v1/installs/{id}/approve"), &serde_json::json!({})).await?;
                    println!("{} is {}", r["catalog_id"].as_str().unwrap_or(&id), r["status"].as_str().unwrap_or("approved"));
                }
                InstallsCmd::Deny { id } => {
                    let r = gw.post(&format!("/api/v1/installs/{id}/deny"), &serde_json::json!({})).await?;
                    println!("{} is {}", r["catalog_id"].as_str().unwrap_or(&id), r["status"].as_str().unwrap_or("denied"));
                }
            }
        }
        Cmd::Serve => {
            let share_tokens = sharing::token_client(&cfg.sharing)?;
            if let Err(code) = cogitator::jobobject::adopt_self() {
                tracing::warn!(code, "could not join the engine job; engines may outlive the service if it is killed");
            }
            for id in cogitator::stale::reap(&cfg.data_dir) {
                tracing::warn!(engine = %id, "ended an engine the previous run left behind");
            }
            let manager = Manager::new(&cfg);
            manager.register_installed();
            manager::spawn_idle_sweeper(manager.clone());
            manager::spawn_gate_watch(manager.clone());
            manager::spawn_resident_watchdog(manager.clone());
            manager::spawn_warm_keeper(manager.clone());
            manager::spawn_lease_keeper(manager.clone());
            let fleet = std::sync::Arc::new(cogitator::fleet::Fleet::from_config(&cfg).map_err(anyhow::Error::msg)?);
            fleet.spawn_poller();
            let mut state = gateway::app_state(manager.clone(), keys_path)?.with_listen(&cfg.listen).with_fleet(fleet)
                .with_sharing(cfg.sharing.clone(), share_tokens);
            if let Some(access) = &cfg.access {
                state = state.with_access(std::sync::Arc::new(cogitator::access::Access::new(access)));
                tracing::info!(team = %access.team_domain, people = access.manage_emails.len(), "Cloudflare Access sign-in is on");
            }
            let doc = cogitator::discovery::build(&manager, &cfg.listen);
            cogitator::discovery::write(&cfg.data_dir, &doc).context("writing the discovery file")?;
            let listener = tokio::net::TcpListener::bind(&cfg.listen).await.with_context(|| format!("binding {}", cfg.listen))?;
            if cloudflare_client_ip_warning(cfg.sharing.trust_cloudflare_connecting_ip, listener.local_addr()?) {
                tracing::warn!(listen = %cfg.listen, "trust_cloudflare_connecting_ip is enabled on a non-loopback listener. Only loopback proxies can supply the client IP.");
            }
            let usage_state = state.clone();
            let usage_flusher = tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    interval.tick().await;
                    if usage_state.flush_share_usage(false).is_err() {
                        tracing::warn!("could not flush share usage");
                    }
                }
            });
            tracing::info!(listen = %cfg.listen, "cogitator is up");
            let result = axum::serve(
                listener,
                gateway::router(state.clone())
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await;
            manager.shutdown().await;
            usage_flusher.abort();
            let _ = usage_flusher.await;
            for attempt in 0..=3 {
                if state.flush_share_usage(true).is_ok() {
                    break;
                }
                if attempt == 3 {
                    tracing::warn!("could not flush share usage at shutdown");
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            result?;
        }
    }
    Ok(())
}

fn cloudflare_client_ip_warning(trust: bool, listen: std::net::SocketAddr) -> bool {
    trust && !listen.ip().to_canonical().is_loopback()
}

#[test]
fn cloudflare_client_ip_warning_requires_trust_and_a_non_loopback_address() {
    assert!(cloudflare_client_ip_warning(true, "0.0.0.0:0".parse().unwrap()));
    assert!(!cloudflare_client_ip_warning(false, "0.0.0.0:0".parse().unwrap()));
    assert!(!cloudflare_client_ip_warning(true, "127.0.0.1:0".parse().unwrap()));
    assert!(!cloudflare_client_ip_warning(true, "[::ffff:127.0.0.1]:0".parse().unwrap()));
}

fn run_init(args: &InitArgs) -> Result<()> {
    let home = args.home.clone().or_else(cogitator::init::default_home).context("no home folder found; pass --home")?;
    let total = args.ledger_total.or_else(cogitator::init::detect_memory_mb).unwrap_or(8192);
    let floor = args.ledger_floor.unwrap_or(total * 6 / 10);
    let peers = args.peers.iter().map(|p| cogitator::init::parse_peer(p)).collect::<Result<Vec<_>, _>>().map_err(anyhow::Error::msg)?;
    let roles = args.roles.iter().map(|r| cogitator::init::parse_role(r)).collect::<Result<Vec<_>, _>>().map_err(anyhow::Error::msg)?;
    let opts = cogitator::init::InitOptions {
        home: home.clone(),
        name: args.name.clone(),
        listen: args.listen.clone(),
        ledger_total_mb: total,
        ledger_floor_mb: floor,
        peers,
        roles,
        exe: std::env::current_exe().context("finding this executable")?,
        gated: args.gated,
        games: args.games.clone(),
    };
    let written = cogitator::init::write(&opts, args.force).map_err(anyhow::Error::msg)?;
    for f in &written {
        println!("wrote {}", f.display());
    }
    println!("ledger: {total} MB total, {floor} MB kept free, {} MB for models", total.saturating_sub(floor));
    println!("next: cogitator --config {} engines install llama-cpp, then models pull <id>, then keys new <name> --scope manage", home.join("cogitator.toml").display());
    if written.len() > 1 && std::env::consts::OS == "linux" {
        println!("then start it at boot: sudo {} --config {} service install", opts.exe.display(), home.join("cogitator.toml").display());
    } else if written.len() > 1 {
        println!("then start it at login: launchctl bootstrap gui/$(id -u) {}", written[1].display());
    }
    Ok(())
}

/// `service install` exists only for Linux so far. The other platforms still use what `init` printed.
fn run_service_install(config: &std::path::Path, user: Option<&str>) -> Result<()> {
    if std::env::consts::OS != "linux" {
        anyhow::bail!("service install is for Linux; on macOS use the launchd file `init` wrote, and on Windows the installer's scheduled task");
    }
    let config = std::fs::canonicalize(config).with_context(|| format!("finding {}", config.display()))?;
    let home = config.parent().context("the config has no folder")?.to_path_buf();
    let exe = std::env::current_exe().context("finding this executable")?;
    let sudo_user = std::env::var("SUDO_USER").ok();
    let user = user.map(str::to_string).or(sudo_user).context("pass --user: the account the service should run as")?;
    let unit = cogitator::init::install_systemd(&exe, &config, &home, Some(&user)).map_err(anyhow::Error::msg)?;
    println!("installed {} and started it; it now runs at boot as {user}", unit.display());
    Ok(())
}

/// Resolves on Ctrl-C, and on SIGTERM where it exists (launchd and systemd stop a service with it).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
