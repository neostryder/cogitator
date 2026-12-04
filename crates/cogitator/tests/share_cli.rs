use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};

fn run(config: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cogitator"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn share_cli_mints_lists_updates_and_revokes() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("cogitator.toml");
    let data_dir = dir.path().to_string_lossy().replace('\\', "/");
    std::fs::write(&config, format!("data_dir = {}\n", json!(data_dir))).unwrap();

    let public_url = "https://example.invalid";
    let added = run(
        &config,
        &[
            "share",
            "add",
            "guest",
            "--models",
            "chat=normal,embed=low",
            "--url",
            public_url,
        ],
    );
    assert!(added.status.success());
    let stdout = std::str::from_utf8(&added.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    let bundle: Value = serde_json::from_str(stdout).expect("valid join bundle");
    let secret = bundle["key"].as_str().expect("join bundle key");
    assert!(secret.starts_with("cog_"));
    assert_eq!(stdout.matches(secret).count(), 1);
    assert!(!String::from_utf8_lossy(&added.stderr).contains(secret));
    assert_eq!(bundle["cogitator_share"], 1);
    assert_eq!(bundle["url"], public_url);
    assert_eq!(
        bundle["models"],
        json!([{"id": "chat", "class": "normal"}, {"id": "embed", "class": "low"}])
    );

    let listed = run(&config, &["share", "list"]);
    assert!(listed.status.success());
    let stdout = std::str::from_utf8(&listed.stdout).unwrap();
    assert!(!stdout.contains(secret));
    assert!(!stdout.contains("hash"));
    let list: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["name"], "guest");
    assert_eq!(
        list[0]["grants"],
        json!([
            {"id": "chat", "kind": "model", "class": "normal"},
            {"id": "embed", "kind": "model", "class": "low"},
        ])
    );
    let id = list[0]["id"].as_str().unwrap();

    assert!(
        run(&config, &["share", "set", "guest", "--models", "chat=low"])
            .status
            .success()
    );
    assert!(run(&config, &["share", "revoke", id]).status.success());
    let store = cogitator_core::keys::KeyStore::open(&dir.path().join("keys.json")).unwrap();
    assert!(store.verify(secret).is_none());
    assert!(store.person(id).is_none());
}

#[test]
fn both_share_creation_commands_require_valid_models() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("cogitator.toml");
    let data_dir = dir.path().to_string_lossy().replace('\\', "/");
    std::fs::write(&config, format!("data_dir = {}\n", json!(data_dir))).unwrap();

    for args in [
        &["keys", "new", "guest", "--scope", "share"][..],
        &["share", "add", "guest"][..],
        &["share", "add", "guest", "--models", "chat=interactive"][..],
        &[
            "keys",
            "new",
            "guest",
            "--scope",
            "share",
            "--models",
            "chat=low",
            "--class",
            "interactive",
        ][..],
    ] {
        let failed = run(&config, args);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
    }

    let keyed = run(
        &config,
        &[
            "keys", "new", "guest", "--scope", "share", "--models", "chat=low",
        ],
    );
    assert!(keyed.status.success());
    let stdout = std::str::from_utf8(&keyed.stdout).unwrap();
    let secret = stdout.trim();
    assert!(secret.starts_with("cog_"));
    assert_eq!(stdout.lines().count(), 1);
    let store = cogitator_core::keys::KeyStore::open(&dir.path().join("keys.json")).unwrap();
    let key = store.verify(secret).expect("valid share key");
    assert_eq!(key.scope, cogitator_core::keys::Scope::Share);
    let person = store.person(key.person.as_deref().unwrap()).unwrap();
    assert_eq!(
        person.grants(|_| false)[0].class,
        cogitator_core::keys::Class::Low
    );
}
