use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};

fn run(config: &Path, args: &[&str]) -> Output {
    command(config, args).output().unwrap()
}

fn command(config: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cogitator"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.arg("--config").arg(config).args(args);
    command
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

#[test]
fn share_cli_manages_invites_grants_and_requests() {
    use base64::Engine as _;
    use cogitator_core::keys::{Class, GrantKind, KeyStore, ShareGrant};
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("cogitator.toml");
    let path = dir.path().join("keys.json");
    let data_dir = dir.path().to_string_lossy().replace('\\', "/");
    std::fs::write(
        &config,
        format!(
            "data_dir = {}\npublic_base_url = 'https://share.example.invalid'\n",
            json!(data_dir)
        ),
    )
    .unwrap();
    let invite = run(
        &config,
        &[
            "share",
            "invite",
            "guest",
            "--grants",
            "chat,images=low,model:gemma-4-12b=normal",
        ],
    );
    assert!(invite.status.success());
    let stdout = std::str::from_utf8(&invite.stdout).unwrap();
    let mut lines = stdout.lines();
    let code = lines.next().unwrap();
    assert!(
        lines
            .next()
            .is_some_and(|line| line.strip_prefix("augur share join ") == Some(code))
    );
    assert!(lines.next().is_none());
    let rejected = run(&config, &["share", "invite", "guest", "--grants", "chat"]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("existing_person_grants"));
    assert!(run(&config, &["share", "invite", "guest"]).status.success());
    let override_invite = run(
        &config,
        &[
            "share",
            "invite",
            "other",
            "--url",
            "https://override.example.invalid",
        ],
    );
    assert!(override_invite.status.success());
    let stdout = std::str::from_utf8(&override_invite.stdout).unwrap();
    let host = stdout.lines().next().unwrap().split('.').nth(1).unwrap();
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(host)
            .unwrap(),
        b"https://override.example.invalid"
    );

    let mut store = KeyStore::open(&path).unwrap();
    let claim = store.claim_invite(code).unwrap();
    assert_eq!(claim.url, "https://share.example.invalid");
    let secret = store.add_device(&claim.person_id, "desktop", None).unwrap();
    let device = store.verify(&secret).unwrap().id.clone();
    let grant = ShareGrant {
        id: "embed".into(),
        kind: GrantKind::Role,
        class: Class::Low,
    };
    let approve = store
        .request(
            &claim.person_id,
            &device,
            "embed".into(),
            None,
            Some(grant),
            |_| false,
        )
        .unwrap();
    let deny = store
        .request(
            &claim.person_id,
            &device,
            "free text".into(),
            None,
            None,
            |_| false,
        )
        .unwrap();
    assert!(
        run(&config, &["share", "grant", "guest", "model:foo"])
            .status
            .success()
    );
    assert!(
        run(&config, &["share", "ungrant", "guest", "images"])
            .status
            .success()
    );
    let requests = run(&config, &["share", "requests"]);
    assert!(requests.status.success());
    let requests: Value = serde_json::from_slice(&requests.stdout).unwrap();
    assert_eq!(requests[0]["id"], approve.id);
    let approved = run(
        &config,
        &["share", "approve", &approve.id, "--class", "normal"],
    );
    assert!(approved.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&approved.stdout).unwrap()["grant"]["class"],
        "normal"
    );
    let denied = run(&config, &["share", "deny", &deny.id, "--note", "later"]);
    assert!(denied.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&denied.stdout).unwrap()["owner_note"],
        "later"
    );
    let people = run(&config, &["share", "list"]);
    assert!(people.status.success());
    let people: Value = serde_json::from_slice(&people.stdout).unwrap();
    let guest = people
        .as_array()
        .unwrap()
        .iter()
        .find(|person| person["name"] == "guest")
        .unwrap();
    assert_eq!(
        guest["grants"],
        json!([
            {"id": "chat", "kind": "role", "class": "low"},
            {"id": "gemma-4-12b", "kind": "model", "class": "normal"},
            {"id": "foo", "kind": "model", "class": "low"},
            {"id": "embed", "kind": "role", "class": "normal"},
        ])
    );
    assert!(
        run(&config, &["share", "revoke", "guest", "--device", &device])
            .status
            .success()
    );
    let store = KeyStore::open(&path).unwrap();
    assert!(store.verify(&secret).is_none());
    assert!(store.person(&claim.person_id).is_some());
}

#[test]
fn serve_warns_once_when_trusting_cloudflare_ip_on_a_non_loopback_listener() {
    use std::time::{Duration, Instant};

    for (listen, trust, expected) in [
        ("0.0.0.0:0", true, 1),
        ("127.0.0.1:0", true, 0),
        ("0.0.0.0:0", false, 0),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("cogitator.toml");
        let data_dir = dir.path().to_string_lossy().replace('\\', "/");
        let log = dir.path().join("logs/cogitator.log");
        std::fs::write(
            &config,
            format!(
                "data_dir = {}\nlisten = '{listen}'\ntrust_cloudflare_connecting_ip = {trust}\n",
                json!(data_dir)
            ),
        )
        .unwrap();
        let mut child = command(&config, &["serve"]).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let output = loop {
            let output = std::fs::read_to_string(&log).unwrap_or_default();
            if output.contains("cogitator is up")
                || Instant::now() >= deadline
                || child.try_wait().unwrap().is_some()
            {
                break output;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let _ = child.kill();
        child.wait().unwrap();
        assert!(output.contains("cogitator is up"));
        assert_eq!(
            output
                .matches("trust_cloudflare_connecting_ip is enabled")
                .count(),
            expected
        );
    }
}
