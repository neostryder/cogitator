//! `cogitator init`: writes a config for this machine (and a launchd service file on macOS), so a new host
//! is one command, not a hand-written file. Engine paths come from the pinned manifest for this platform.

use cogitator_core::config::{Config, Degrade, LedgerConfig, PeerConfig, RegisterTemplate, RoleConfig};
use cogitator_core::manifest::{Manifest, host_platform};
use std::path::{Path, PathBuf};

pub struct InitOptions {
    pub home: PathBuf,
    pub name: Option<String>,
    pub listen: String,
    pub ledger_total_mb: u64,
    pub ledger_floor_mb: u64,
    pub peers: Vec<PeerConfig>,
    pub roles: Vec<RoleConfig>,
    /// The `cogitator` executable the service runs; `cogitator-asr` is expected beside it.
    pub exe: PathBuf,
}

/// The standard per-user folder for this platform.
pub fn default_home() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    match std::env::consts::OS {
        "windows" => env("LOCALAPPDATA").map(|p| p.join("Cogitator")),
        "macos" => env("HOME").map(|p| p.join("Library/Application Support/Cogitator")),
        _ => env("XDG_DATA_HOME").or_else(|| env("HOME").map(|p| p.join(".local/share"))).map(|p| p.join("cogitator")),
    }
}

/// Installed memory in MB where the platform tells us cheaply; `None` otherwise.
pub fn detect_memory_mb() -> Option<u64> {
    match std::env::consts::OS {
        "macos" => {
            let out = std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output().ok()?;
            String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok().map(|b| b / 1_048_576)
        }
        "linux" => {
            let text = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kb = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches("kB").trim().parse::<u64>().ok()?;
            Some(kb / 1024)
        }
        _ => None,
    }
}

/// `name=model,model@peer,...`, optionally `name=...;refuse` to forbid answering from a different model.
pub fn parse_role(text: &str) -> Result<RoleConfig, String> {
    let (name, rest) = text.split_once('=').ok_or_else(|| format!("role {text:?} needs the form name=model,model"))?;
    let (chain, degrade) = match rest.strip_suffix(";refuse") {
        Some(c) => (c, Degrade::Refuse),
        None => (rest, Degrade::Ok),
    };
    let chain: Vec<String> = chain.split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect();
    if name.trim().is_empty() || chain.is_empty() {
        return Err(format!("role {text:?} needs a name and at least one model"));
    }
    Ok(RoleConfig { name: name.trim().to_string(), chain, degrade, spread: false })
}

/// `name,url` or `name,url,key_file`.
pub fn parse_peer(text: &str) -> Result<PeerConfig, String> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    match parts.as_slice() {
        [name, url] => Ok(PeerConfig { name: name.to_string(), url: url.to_string(), key: None, key_file: None }),
        [name, url, key_file] => Ok(PeerConfig { name: name.to_string(), url: url.to_string(), key: None, key_file: Some(slashes(Path::new(key_file))) }),
        _ => Err(format!("peer {text:?} needs the form name,url or name,url,key_file")),
    }
}

/// Config files and service files use forward slashes, which every platform accepts.
fn slashes(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().replace('\\', "/"))
}

fn engine_file(manifest: &Manifest, data_dir: &Path, id: &str) -> Result<(PathBuf, String), String> {
    let spec = manifest.engine(id).map_err(|e| e.to_string())?;
    let set = spec.select(&host_platform(), None).map_err(|e| e.to_string())?;
    let variant = set[0].variant.clone();
    let dir = crate::installer::engine_dir(data_dir, spec, &variant);
    Ok((slashes(&dir.join(spec.binary_name())), variant))
}

pub fn build_config(opts: &InitOptions) -> Result<Config, String> {
    let manifest = Manifest::bundled();
    let data_dir = slashes(&opts.home.join("data"));
    let (llama, _) = engine_file(&manifest, &data_dir, "llama-cpp")?;
    let (transcribe_lib, speech_variant) = engine_file(&manifest, &data_dir, "transcribe-cpp")?;
    let transcribe_dir = transcribe_lib.parent().map(Path::to_path_buf).unwrap_or_default();
    let asr = slashes(&opts.exe.with_file_name(cogitator_core::manifest::binary_file_name("cogitator-asr", std::env::consts::OS)));
    let strs = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    let chat_args = strs(&[
        "-m", "${MODEL}", "${MMPROJ_ARGS}", "--host", "127.0.0.1", "--port", "${PORT}", "-ngl", "99", "-c", "16384", "-np", "1", "--jinja",
        "--cache-type-k", "q8_0", "--cache-type-v", "q8_0",
    ]);
    // On a CUDA host the embedder stays on the CPU so it never costs VRAM; unified-memory and other hosts offload it.
    let embed_layers = if speech_variant.starts_with("cuda") { "0" } else { "99" };
    let embedding_args = strs(&[
        "-m", "${MODEL}", "--host", "127.0.0.1", "--port", "${PORT}", "--embeddings", "--pooling", "mean", "-ngl", embed_layers, "-c", "2048", "-b",
        "2048", "-ub", "2048", "-np", "1",
    ]);
    let speech_args = |extra: &[&str]| {
        let mut a = strs(&["--port", "${PORT}", "--lib", &transcribe_dir.to_string_lossy(), "--model", "${MODEL}"]);
        a.extend(strs(extra));
        a
    };
    let template = |command: &PathBuf, args: Vec<String>, priority: u8, idle: u64, startup: u64| RegisterTemplate {
        command: command.clone(),
        args,
        priority,
        idle_ttl_secs: idle,
        health_path: "/health".into(),
        startup_timeout_secs: startup,
        gated: false,
    };
    let mut register = std::collections::HashMap::new();
    register.insert("text".to_string(), template(&llama, chat_args.clone(), 0, 120, 300));
    register.insert("vision".to_string(), template(&llama, chat_args, 0, 120, 300));
    register.insert("embedding".to_string(), template(&llama, embedding_args, 1, 600, 60));
    register.insert("speech".to_string(), template(&asr, speech_args(&["--chunk-secs", "30"]), 1, 300, 120));
    register.insert("speech-diarize".to_string(), template(&asr, speech_args(&["--diarize", "--chunk-secs", "1200"]), 1, 300, 120));

    let cfg = Config {
        listen: opts.listen.clone(),
        name: opts.name.clone(),
        peers: opts.peers.clone(),
        data_dir,
        ledger: LedgerConfig { total_mb: opts.ledger_total_mb, floor_mb: opts.ledger_floor_mb, ..Default::default() },
        engines: Vec::new(),
        roles: opts.roles.clone(),
        register,
        register_port_base: 18200,
        gate: None,
        media: None,
    };
    cfg.validate().map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A per-user launchd job: starts at login, restarts if it exits, logs under the data folder.
pub fn launchd_plist(exe: &Path, config: &Path, home: &Path) -> String {
    let logs = home.join("data/logs");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.cogitator.agent</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--config</string>
    <string>{config}</string>
    <string>serve</string>
  </array>
  <key>WorkingDirectory</key><string>{home}</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>{logs}/launchd.out</string>
  <key>StandardErrorPath</key><string>{logs}/launchd.err</string>
</dict>
</plist>
"#,
        exe = xml(&exe.to_string_lossy()),
        config = xml(&config.to_string_lossy()),
        home = xml(&home.to_string_lossy()),
        logs = xml(&logs.to_string_lossy()),
    )
}

/// Writes `cogitator.toml` (and on macOS the launchd plist) under `opts.home`. Returns the files written.
pub fn write(opts: &InitOptions, force: bool) -> Result<Vec<PathBuf>, String> {
    let cfg = build_config(opts)?;
    let config_path = opts.home.join("cogitator.toml");
    if config_path.exists() && !force {
        return Err(format!("{} already exists; pass --force to replace it", config_path.display()));
    }
    std::fs::create_dir_all(opts.home.join("data/logs")).map_err(|e| e.to_string())?;
    let text = toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    std::fs::write(&config_path, format!("# Written by `cogitator init`. Engines for installed models register themselves from the [register.*] templates.\n# The [ledger] preempt_drain_secs setting defaults to 20 seconds before interactive work cuts automated requests; 0 cuts immediately. Victims reload on demand.\n{text}"))
        .map_err(|e| e.to_string())?;
    let mut written = vec![config_path.clone()];
    if std::env::consts::OS == "macos" {
        let plist = opts.home.join("com.cogitator.agent.plist");
        std::fs::write(&plist, launchd_plist(&opts.exe, &config_path, &opts.home)).map_err(|e| e.to_string())?;
        written.push(plist);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(home: &Path) -> InitOptions {
        InitOptions {
            home: home.to_path_buf(),
            name: Some("bilbo".into()),
            listen: "0.0.0.0:8470".into(),
            ledger_total_mb: 16384,
            ledger_floor_mb: 9500,
            peers: vec![parse_peer("eru,http://192.168.2.100:8470,/keys/eru.key").unwrap()],
            roles: vec![parse_role("describe=gemma-4-e4b-it-qat,gemma-4-e4b-it-qat@eru").unwrap(), parse_role("embed=nomic-embed-text-v1.5;refuse").unwrap()],
            exe: PathBuf::from(if cfg!(windows) { "C:/bin/cogitator.exe" } else { "/opt/cogitator/cogitator" }),
        }
    }

    #[test]
    fn the_generated_config_validates_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        // The bundled manifest has no build for some platforms (plain Linux), where init reports it rather than guessing.
        let Ok(cfg) = build_config(&options(dir.path())) else { return };
        assert_eq!(cfg.name.as_deref(), Some("bilbo"));
        assert_eq!(cfg.register.len(), 5);
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        back.validate().unwrap();
        assert_eq!(back.peers[0].name, "eru");
        assert_eq!(back.roles[1].degrade, Degrade::Refuse);
        assert!(!text.contains("\\\\"), "paths use forward slashes: {text}");
    }

    #[test]
    fn roles_and_peers_parse_from_flags() {
        let r = parse_role("main=gemma@far, e4b ;refuse").unwrap();
        assert_eq!((r.name.as_str(), r.chain.len(), r.degrade), ("main", 2, Degrade::Refuse));
        assert!(parse_role("nochain").is_err());
        assert!(parse_role("x=").is_err());
        assert!(parse_peer("only-a-name").is_err());
        let p = parse_peer("far,http://x:1").unwrap();
        assert!(p.key_file.is_none());
    }

    #[test]
    fn a_second_init_needs_force_and_the_plist_names_the_service() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options(dir.path());
        if build_config(&opts).is_err() {
            return;
        }
        let files = write(&opts, false).unwrap();
        assert!(files[0].exists());
        assert!(write(&opts, false).is_err());
        assert!(write(&opts, true).is_ok());
        let plist = launchd_plist(&opts.exe, &files[0], dir.path());
        assert!(plist.contains("com.cogitator.agent"));
        assert!(plist.contains("<string>serve</string>"));
        assert!(plist.contains("<key>KeepAlive</key><true/>"));
    }
}
