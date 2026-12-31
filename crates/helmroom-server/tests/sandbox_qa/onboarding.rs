//! Setting up a sandbox with little typing: what the host already has, a check of settings that are not saved, and a profile that is saved only once its provider answered.
#![cfg(unix)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use helmroom_core::auth::Principal;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::SandboxProfileId;
use helmroom_core::types::{MissionId, WorkspaceId};
use helmroom_server::RuntimeMode;
use helmroom_server::sandbox::secrets::SANDBOX_KEY_FILE;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::daemon::{self, Daemon, contains_bytes, read_all_files};
use super::fake_rackbay::{self, FAKE_TOKEN};
use super::support::{MockReply, MockServer, mock_server, write_script};

const SECRET: &str = "rb_tok_ONBOARDING_SECRET_7c2d9e";
const BOAT_KEY: &str = "boat_live_ONBOARDING_KEY_41aa07";
const PREVIEW: &str = "/v1/sandboxes/profiles/probe-preview";
const PROFILES: &str = "/v1/sandboxes/profiles";
const DETECT: &str = "/v1/sandboxes/detect";

/// A driver program that answers `probe` with what it can do and logs every verb it was started with.
const PROBING_DRIVER: &str = r#"#!/bin/sh
dir=$(dirname "$0")
cat > /dev/null
printf '%s\n' "$1" >> "$dir/verbs.log"
case "$1" in
  probe) printf '{"ok":true,"protocol":1,"version":"mock 1.2.3","detail":"mock cloud reachable","capabilities":{"pause_resume":true,"fork":true,"expose_port":true}}\n' ;;
  *) printf '{"ok":false,"error":{"code":"unsupported","message":"only probe"}}\n' ;;
esac
"#;

/// A driver program that fails and repeats its token while doing so, as a careless one might.
const LEAKING_DRIVER: &str = r#"#!/bin/sh
cat > /dev/null
echo "boom: upstream said token=$HELMROOM_SANDBOX_TOKEN is bad" >&2
exit 3
"#;

/// A program that leaves a mark beside itself whenever it is started.
const MARKING_PROGRAM: &str = r#"#!/bin/sh
: > "$(dirname "$0")/was-started"
"#;

fn id_of(value: &Value) -> String {
    value["id"].as_str().expect("id").to_string()
}

/// Makes the daemon see exactly these variables as its own environment.
fn set_host_env(daemon: &Daemon, vars: &[(&str, &str)]) {
    let vars: HashMap<String, OsString> = vars
        .iter()
        .map(|(name, value)| ((*name).to_string(), OsString::from(*value)))
        .collect();
    daemon
        .state
        .sandboxes
        .set_host_env_lookup(Arc::new(move |name| vars.get(name).cloned()));
}

/// A stand-in boat API that accepts one key and repeats any other one it refuses.
async fn fake_boat() -> MockServer {
    mock_server(|request| {
        let auth = request.header("authorization").unwrap_or_default();
        if auth == format!("Bearer {BOAT_KEY}") {
            MockReply::json(200, &json!({ "sandboxes": [] }))
        } else {
            MockReply::json(
                401,
                &json!({ "error": format!("rejected credential {auth}") }),
            )
        }
    })
    .await
}

async fn profiles(daemon: &Daemon) -> Vec<Value> {
    let (status, list) = daemon.get(PROFILES).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list["profiles"].as_array().cloned().unwrap_or_default()
}

/// The actions in the audit log that concern sandboxes, oldest first.
async fn sandbox_audit(daemon: &Daemon) -> Vec<String> {
    let (status, audit) = daemon.get("/v1/audit").await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let mut entries: Vec<(i64, String)> = audit["entries"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            let action = entry["action"].as_str()?;
            action
                .starts_with("sandbox.")
                .then(|| (entry["seq"].as_i64().unwrap_or(0), action.to_string()))
        })
        .collect();
    entries.sort();
    entries.into_iter().map(|(_, action)| action).collect()
}

fn assert_nothing_stored(daemon: &Daemon, secret: &str) {
    assert!(
        !daemon.data_dir().join(SANDBOX_KEY_FILE).exists(),
        "no credential was sealed, so no key file was written"
    );
    for (path, bytes) in read_all_files(daemon.data_dir()) {
        assert!(
            !contains_bytes(&bytes, secret.as_bytes()),
            "{} holds the credential in the clear",
            path.display()
        );
    }
}

#[tokio::test]
async fn only_a_human_administrator_reaches_detection_and_previews() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let bin = tempfile::tempdir().expect("bin dir");
    write_script(bin.path(), "helmroom-sandbox-mycloud", MARKING_PROGRAM);
    set_host_env(
        &daemon,
        &[
            ("BOAT_API_KEY", BOAT_KEY),
            ("PATH", &bin.path().display().to_string()),
        ],
    );
    let boat = fake_boat().await;
    let mission = daemon.create_mission("Guarded", None).await;
    let mission_id = id_of(&mission);
    let worker = daemon
        .state
        .store
        .spawn_worker(
            &Principal::operator(WorkspaceId::default_workspace(), "operator"),
            &MissionId::parse(&mission_id).expect("mission id"),
            "Scout",
            "Look around",
            ProviderPlan::Claude,
        )
        .expect("spawn worker");
    let captain = daemon.mint(&mission_id, None).await;
    let crewmate = daemon.mint(&mission_id, Some(worker.id.as_str())).await;

    let attempts: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::GET, DETECT, None),
        (
            Method::POST,
            PREVIEW,
            Some(json!({ "kind": "boat", "endpoint_url": boat.url })),
        ),
        (
            Method::POST,
            PROFILES,
            Some(json!({
                "name": "Mine",
                "kind": "boat",
                "endpoint_url": boat.url,
                "verify_on_create": true,
            })),
        ),
    ];
    for (who, token) in [("Captain", &captain), ("crewmate", &crewmate)] {
        for (method, path, body) in &attempts {
            let (status, text) = daemon
                .call_raw(method.clone(), path, Some(token), body.as_ref())
                .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{who} {method} {path} must be refused: {text}"
            );
            for hidden in [BOAT_KEY, "BOAT_API_KEY", "helmroom-sandbox-mycloud"] {
                assert!(
                    !text.contains(hidden),
                    "a refusal says nothing about the host: {text}"
                );
            }
        }
    }
    assert!(
        boat.requests().is_empty(),
        "an agent can never make the daemon send its credential anywhere"
    );
    assert!(profiles(&daemon).await.is_empty());
}

#[tokio::test]
async fn detection_reports_what_is_there_without_values_and_without_starting_anything() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let bin = tempfile::tempdir().expect("bin dir");
    let more = tempfile::tempdir().expect("second bin dir");
    write_script(bin.path(), "boxd", MARKING_PROGRAM);
    write_script(bin.path(), "helmroom-sandbox-mycloud", MARKING_PROGRAM);
    write_script(more.path(), "helmroom-sandbox-acme", MARKING_PROGRAM);
    write_script(more.path(), "helmroom-sandbox-mycloud", MARKING_PROGRAM);
    // None of these is a driver a profile could name: no name after the prefix, a space, shell syntax, not executable.
    write_script(bin.path(), "helmroom-sandbox-", MARKING_PROGRAM);
    write_script(bin.path(), "helmroom-sandbox-my cloud", MARKING_PROGRAM);
    write_script(bin.path(), "helmroom-sandbox-x;reboot", MARKING_PROGRAM);
    std::fs::write(bin.path().join("helmroom-sandbox-notes"), "not a program").expect("write");
    let path = std::env::join_paths([bin.path(), more.path()]).expect("join PATH");
    set_host_env(
        &daemon,
        &[
            ("BOAT_API_KEY", BOAT_KEY),
            ("RACKBAY_TOKEN", SECRET),
            ("E2B_API_KEY", "   "),
            ("PATH", path.to_str().expect("utf-8 PATH")),
        ],
    );

    let (status, text) = daemon.call_raw(Method::GET, DETECT, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for value in [BOAT_KEY, SECRET] {
        assert!(!text.contains(value), "a value leaked: {text}");
    }
    let found: Value = serde_json::from_str(&text).expect("detect json");
    let providers = found["providers"].as_array().expect("providers");
    let kinds: Vec<&str> = providers
        .iter()
        .filter_map(|p| p["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "rackbay",
            "boxd",
            "boat",
            "e2b",
            "daytona",
            "fly_sprites",
            "custom_cli"
        ],
        "every kind but local, in the order the kinds are listed"
    );
    let of = |kind: &str| {
        providers
            .iter()
            .find(|p| p["kind"] == kind)
            .unwrap_or_else(|| panic!("{kind} is reported"))
    };
    assert_eq!(
        of("boat"),
        &json!({
            "kind": "boat",
            "auth_env_var": "BOAT_API_KEY",
            "auth_env_present": true,
            "cli_binary": "boat",
            "cli_installed": false,
            "discovered_clis": [],
            "ready_hint": "BOAT_API_KEY detected in daemon env",
        })
    );
    assert_eq!(
        of("boxd"),
        &json!({
            "kind": "boxd",
            "auth_env_var": "BOXD_TOKEN",
            "auth_env_present": false,
            "cli_binary": "boxd",
            "cli_installed": true,
            "discovered_clis": [],
            "ready_hint": "boxd CLI found on PATH",
        })
    );
    assert_eq!(of("rackbay")["auth_env_present"], true);
    assert_eq!(
        of("rackbay")["ready_hint"],
        "RACKBAY_TOKEN detected in daemon env"
    );
    assert_eq!(of("rackbay")["cli_binary"], Value::Null);
    assert_eq!(
        of("e2b")["auth_env_present"],
        false,
        "a blank variable is not a credential"
    );
    assert_eq!(of("e2b")["ready_hint"], "");
    assert_eq!(of("daytona")["auth_env_present"], false);
    assert_eq!(of("fly_sprites")["auth_env_var"], "SPRITES_TOKEN");
    assert_eq!(
        of("custom_cli")["discovered_clis"],
        json!(["helmroom-sandbox-acme", "helmroom-sandbox-mycloud"]),
        "sorted, each name once, and only names a profile could store"
    );
    assert_eq!(
        of("custom_cli")["ready_hint"],
        "2 custom drivers found on PATH"
    );
    for dir in [bin.path(), more.path()] {
        assert!(
            !dir.join("was-started").exists(),
            "detection looks at files and never starts one"
        );
    }

    // A host with nothing set up reports that plainly.
    set_host_env(&daemon, &[]);
    let (status, bare) = daemon.get(DETECT).await;
    assert_eq!(status, StatusCode::OK, "{bare}");
    for provider in bare["providers"].as_array().expect("providers") {
        assert_eq!(provider["auth_env_present"], false, "{provider}");
        assert_eq!(provider["cli_installed"], false, "{provider}");
        assert_eq!(provider["discovered_clis"], json!([]), "{provider}");
        assert_eq!(provider["ready_hint"], "", "{provider}");
    }
}

#[tokio::test]
async fn a_preview_reaches_the_provider_and_stores_nothing() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;

    let (status, good) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "rackbay", "endpoint_url": rack.url(), "secret_value": FAKE_TOKEN }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{good}");
    assert_eq!(good["ok"], true, "{good}");
    assert_eq!(good["kind"], "rackbay");
    assert_eq!(good["version"], "0.9.0-test");
    assert_eq!(good["capabilities"]["fork"], true);
    assert!(
        good.get("profile_id").is_none(),
        "there is no profile to name"
    );
    assert_eq!(rack.server.calls("GET", "/healthz").len(), 1);
    assert_eq!(
        rack.server
            .only("GET", "/v1/capacity")
            .header("authorization"),
        Some(format!("Bearer {FAKE_TOKEN}").as_str())
    );

    // The stand-in repeats the credential it refuses; the answer must not.
    let (status, bad_text) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&json!({ "kind": "rackbay", "endpoint_url": rack.url(), "secret_value": SECRET })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{bad_text}");
    let bad: Value = serde_json::from_str(&bad_text).expect("preview json");
    assert_eq!(bad["ok"], false, "{bad}");
    assert!(
        bad["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("401")),
        "the provider's refusal is reported: {bad}"
    );
    assert!(!bad_text.contains(SECRET), "{bad_text}");

    // A machine that does not answer is a failed check, not an error of the request.
    let (status, unreachable) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "rackbay", "endpoint_url": "http://127.0.0.1:9", "secret_value": SECRET }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{unreachable}");
    assert_eq!(unreachable["ok"], false, "{unreachable}");

    let (status, local) = daemon.post(PREVIEW, &json!({ "kind": "local" })).await;
    assert_eq!(status, StatusCode::OK, "{local}");
    assert_eq!(local["ok"], true);
    assert_eq!(
        local["detail"],
        "Runs on the Helmroom host, so there is nothing to reach."
    );

    assert!(profiles(&daemon).await.is_empty(), "nothing was saved");
    assert!(sandbox_audit(&daemon).await.is_empty());
    assert!(!daemon.state.sandboxes.has_profiles());
    assert_nothing_stored(&daemon, SECRET);
    assert_nothing_stored(&daemon, FAKE_TOKEN);
}

#[tokio::test]
async fn a_preview_without_a_credential_uses_the_daemons_own_variable() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let boat = fake_boat().await;

    set_host_env(&daemon, &[]);
    let (status, missing) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "boat", "endpoint_url": boat.url }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{missing}");
    assert_eq!(missing["ok"], false, "{missing}");
    assert!(
        boat.requests().is_empty(),
        "without a credential nothing is sent"
    );

    set_host_env(&daemon, &[("BOAT_API_KEY", BOAT_KEY)]);
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&json!({ "kind": "boat", "endpoint_url": boat.url })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let found: Value = serde_json::from_str(&text).expect("preview json");
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(
        found["detail"],
        "boat is reachable and accepted the API key."
    );
    assert!(!text.contains(BOAT_KEY));
    assert_eq!(
        boat.only("GET", "/sandboxes").header("authorization"),
        Some(format!("Bearer {BOAT_KEY}").as_str())
    );

    // A typed credential wins over the variable, and a variable under another name is used when the request names it.
    boat.clear();
    let (_, typed) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&json!({ "kind": "boat", "endpoint_url": boat.url, "secret_value": SECRET })),
        )
        .await;
    assert!(typed.contains("\"ok\":false"), "{typed}");
    assert!(!typed.contains(SECRET), "{typed}");
    set_host_env(&daemon, &[("TEAM_BOAT_KEY", BOAT_KEY)]);
    let (_, unnamed) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "boat", "endpoint_url": boat.url }),
        )
        .await;
    assert_eq!(unnamed["ok"], false, "{unnamed}");
    let (_, named) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "boat", "endpoint_url": boat.url, "auth_env_var": "TEAM_BOAT_KEY" }),
        )
        .await;
    assert_eq!(named["ok"], true, "{named}");
    assert!(profiles(&daemon).await.is_empty());
    assert_nothing_stored(&daemon, BOAT_KEY);
}

#[tokio::test]
async fn a_preview_of_an_edit_uses_the_stored_credential_unless_told_otherwise() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;
    // The saved profile points at a rack that does not exist; the edit under test points at the stand-in.
    let saved = daemon
        .create_profile(&json!({
            "name": "Rack",
            "kind": "rackbay",
            "endpoint_url": "https://rack.example.test:7610",
            "secret_value": FAKE_TOKEN,
        }))
        .await;
    let profile_id = id_of(&saved);
    let edit = |extra: Value| {
        let mut body = json!({
            "kind": "rackbay",
            "endpoint_url": rack.url(),
            "existing_profile_id": profile_id,
        });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    };
    let sent_tokens = || -> Vec<String> {
        rack.server
            .calls("GET", "/v1/capacity")
            .iter()
            .map(|call| call.header("authorization").unwrap_or_default().to_string())
            .collect()
    };

    let (status, stored) = daemon.post(PREVIEW, &edit(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(
        stored["ok"], true,
        "the stored credential is used: {stored}"
    );
    assert_eq!(sent_tokens(), [format!("Bearer {FAKE_TOKEN}")]);

    rack.server.clear();
    let (status, typed_text) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&edit(json!({ "secret_value": SECRET }))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{typed_text}");
    assert!(
        typed_text.contains("\"ok\":false"),
        "a typed credential replaces the stored one: {typed_text}"
    );
    assert!(!typed_text.contains(SECRET) && !typed_text.contains(FAKE_TOKEN));
    assert_eq!(sent_tokens(), [format!("Bearer {SECRET}")]);

    rack.server.clear();
    let (status, cleared) = daemon
        .post(PREVIEW, &edit(json!({ "clear_secret": true })))
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(
        cleared["ok"], false,
        "a cleared credential leaves none: {cleared}"
    );
    assert!(
        sent_tokens().is_empty(),
        "the stored credential is not sent once it is marked as cleared"
    );

    // With the stored credential cleared, the daemon's own variable is what is left.
    set_host_env(&daemon, &[("RACKBAY_TOKEN", FAKE_TOKEN)]);
    let (_, from_env) = daemon
        .post(PREVIEW, &edit(json!({ "clear_secret": true })))
        .await;
    assert_eq!(from_env["ok"], true, "{from_env}");
    set_host_env(&daemon, &[]);

    // A stored credential is never sent to another kind of provider.
    let boat = fake_boat().await;
    let (status, mismatch) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&json!({
                "kind": "boat",
                "endpoint_url": boat.url,
                "existing_profile_id": profile_id,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{mismatch}");
    assert!(mismatch.contains("E_INVALID_INPUT"), "{mismatch}");
    assert!(boat.requests().is_empty());

    let (status, unknown) = daemon
        .call_raw(
            Method::POST,
            PREVIEW,
            None,
            Some(&json!({
                "kind": "rackbay",
                "endpoint_url": rack.url(),
                "existing_profile_id": "sbx-0123456789ab",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");

    // None of this changed the saved profile.
    let (_, after) = daemon.get(&format!("{PROFILES}/{profile_id}")).await;
    assert_eq!(after, saved);
    assert_eq!(after["endpoint_url"], "https://rack.example.test:7610");
    assert_eq!(after["last_probe_ok"], Value::Null);
    assert_eq!(sandbox_audit(&daemon).await, ["sandbox.profile.create"]);
    let sealed = daemon
        .state
        .store
        .sandbox_profile_sealed_secret_internal(
            &WorkspaceId::default_workspace(),
            &SandboxProfileId::parse(&profile_id).expect("profile id"),
        )
        .expect("read sealed");
    assert!(sealed.is_some(), "the stored credential is still stored");
}

#[tokio::test]
async fn a_preview_checks_its_settings_like_a_saved_profile() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[("PATH", "/usr/bin:/bin")]);
    let boat = fake_boat().await;
    let refused = [
        (
            "plain http to a public host",
            json!({ "kind": "boat", "endpoint_url": "http://boat.example.test" }),
        ),
        (
            "an address that is not http",
            json!({ "kind": "boat", "endpoint_url": "file:///etc/passwd" }),
        ),
        ("a rack without an address", json!({ "kind": "rackbay" })),
        (
            "a program on an http kind",
            json!({ "kind": "boat", "endpoint_url": boat.url, "cli_command": "boat" }),
        ),
        (
            "a reserved variable",
            json!({ "kind": "boat", "endpoint_url": boat.url, "auth_env_var": "HELMROOM_TOKEN" }),
        ),
        (
            "a variable that is not a name",
            json!({ "kind": "boat", "endpoint_url": boat.url, "auth_env_var": "boat key" }),
        ),
        (
            "extra settings that are not an object",
            json!({ "kind": "boat", "endpoint_url": boat.url, "extra_config_json": "[1,2]" }),
        ),
        (
            "a credential over two lines",
            json!({ "kind": "boat", "endpoint_url": boat.url, "secret_value": "boat_\nkey" }),
        ),
        (
            "a credential that is too long",
            json!({ "kind": "boat", "endpoint_url": boat.url, "secret_value": "k".repeat(70_000) }),
        ),
        (
            "a custom driver without a program",
            json!({ "kind": "custom_cli" }),
        ),
        (
            "a custom driver that is a shell",
            json!({ "kind": "custom_cli", "cli_command": "/bin/sh" }),
        ),
        (
            "a custom driver with shell syntax",
            json!({ "kind": "custom_cli", "cli_command": "helmroom-sandbox-x; reboot" }),
        ),
        (
            "an address on the host itself",
            json!({ "kind": "local", "endpoint_url": boat.url }),
        ),
        ("a kind that does not exist", json!({ "kind": "docker" })),
    ];
    for (what, body) in &refused {
        let (status, text) = daemon
            .call_raw(Method::POST, PREVIEW, None, Some(body))
            .await;
        assert!(
            status.is_client_error(),
            "{what} must be refused, got {status}: {text}"
        );
    }
    assert!(
        boat.requests().is_empty(),
        "nothing is sent for settings that would never be saved"
    );
    assert!(profiles(&daemon).await.is_empty());
}

#[tokio::test]
async fn a_verified_create_saves_nothing_when_the_provider_does_not_answer() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;

    let (status, text) = daemon
        .call_raw(
            Method::POST,
            PROFILES,
            None,
            Some(&json!({
                "name": "Rack",
                "kind": "rackbay",
                "endpoint_url": rack.url(),
                "secret_value": SECRET,
                "verify_on_create": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    let refused: Value = serde_json::from_str(&text).expect("error json");
    assert_eq!(refused["error"]["code"], "E_PROVIDER_UNAVAILABLE");
    let message = refused["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("Checking the Rackbay credential failed") && message.contains("401"),
        "the provider's own answer is the message: {message}"
    );
    let hint = refused["error"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("Nothing was saved") && hint.contains("rack"),
        "{hint}"
    );
    assert!(!text.contains(SECRET), "{text}");

    // An address nothing listens on, and a provider without any credential, end the same way.
    let (status, unreachable) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "Rack",
                "kind": "rackbay",
                "endpoint_url": "http://127.0.0.1:9",
                "secret_value": SECRET,
                "verify_on_create": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{unreachable}");
    let boat = fake_boat().await;
    let (status, no_key) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "boat.dev",
                "kind": "boat",
                "endpoint_url": boat.url,
                "verify_on_create": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{no_key}");
    assert!(
        no_key["error"]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("boat api-key create")),
        "{no_key}"
    );
    assert!(boat.requests().is_empty());

    assert!(profiles(&daemon).await.is_empty(), "no profile row exists");
    assert!(sandbox_audit(&daemon).await.is_empty());
    assert!(!daemon.state.sandboxes.has_profiles());
    assert_nothing_stored(&daemon, SECRET);

    // The same name is free for the next try, which works once the credential is right.
    let (status, saved) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "Rack",
                "kind": "rackbay",
                "endpoint_url": rack.url(),
                "secret_value": FAKE_TOKEN,
                "verify_on_create": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
}

#[tokio::test]
async fn a_verified_create_is_refused_for_a_bad_field_before_the_provider_hears_of_it() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;
    daemon
        .create_profile(&json!({ "name": "Taken", "kind": "local" }))
        .await;
    let verified = |extra: Value| {
        let mut body = json!({
            "name": "Rack",
            "kind": "rackbay",
            "endpoint_url": rack.url(),
            "secret_value": FAKE_TOKEN,
            "verify_on_create": true,
        });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    };
    let refused = [
        (
            "a name that is taken",
            verified(json!({ "name": "taken" })),
            409,
        ),
        ("an empty name", verified(json!({ "name": "  " })), 400),
        (
            "a reserved variable",
            verified(json!({ "auth_env_var": "PATH" })),
            400,
        ),
        (
            "a program on an http kind",
            verified(json!({ "cli_command": "boxd" })),
            400,
        ),
        (
            "extra settings that are not an object",
            verified(json!({ "extra_config_json": "[1]" })),
            400,
        ),
        (
            "a size out of range",
            verified(json!({ "default_vcpu": 4096 })),
            400,
        ),
        (
            "a callback to a metadata address",
            verified(json!({ "callback_url": "http://169.254.169.254" })),
            400,
        ),
        (
            "a credential over two lines",
            verified(json!({ "secret_value": "rb_\ntok" })),
            400,
        ),
    ];
    for (what, body, expected) in &refused {
        let (status, text) = daemon
            .call_raw(Method::POST, PROFILES, None, Some(body))
            .await;
        assert_eq!(status.as_u16(), *expected, "{what}: {text}");
    }
    assert!(
        rack.server.requests().is_empty(),
        "a profile that could never be saved is never probed"
    );
    assert_eq!(profiles(&daemon).await.len(), 1);
    assert!(!daemon.data_dir().join(SANDBOX_KEY_FILE).exists());
}

#[tokio::test]
async fn a_verified_create_saves_the_profile_together_with_what_the_probe_found() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;

    let (status, text) = daemon
        .call_raw(
            Method::POST,
            PROFILES,
            None,
            Some(&json!({
                "name": "Rack",
                "kind": "rackbay",
                "endpoint_url": rack.url(),
                "secret_value": FAKE_TOKEN,
                "extra_config_json": "{\"cpu\":\"dedicated:2\"}",
                "verify_on_create": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert!(!text.contains(FAKE_TOKEN), "{text}");
    let saved: Value = serde_json::from_str(&text).expect("profile json");
    assert_eq!(saved["name"], "Rack");
    assert_eq!(saved["has_secret"], true);
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["last_probe_ok"], true);
    assert!(
        saved["last_probe_detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty()),
        "{saved}"
    );
    assert!(saved["last_probed_at"].is_number(), "{saved}");
    assert_eq!(saved["extra_config_json"], "{\"cpu\":\"dedicated:2\"}");
    assert!(
        saved.get("verify_on_create").is_none(),
        "the flag is a request, not a property of the profile"
    );
    assert_eq!(
        rack.server.calls("GET", "/healthz").len(),
        1,
        "one round-trip to the provider, not a create and then a probe"
    );
    assert_eq!(rack.server.calls("GET", "/v1/capacity").len(), 1);
    assert_eq!(
        sandbox_audit(&daemon).await,
        ["sandbox.profile.create", "sandbox.profile.probe"]
    );
    assert!(daemon.state.sandboxes.has_profiles());

    // What was returned is what is stored, and the sealed credential is the one that was checked.
    let (_, read_back) = daemon.get(&format!("{PROFILES}/{}", id_of(&saved))).await;
    assert_eq!(read_back, saved);
    let (status, probed) = daemon
        .post(&format!("{PROFILES}/{}/probe", id_of(&saved)), &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["ok"], true, "{probed}");
    for (path, bytes) in read_all_files(daemon.data_dir()) {
        assert!(
            !contains_bytes(&bytes, FAKE_TOKEN.as_bytes()),
            "{} holds the credential in the clear",
            path.display()
        );
    }

    // A credential that comes from the daemon's own variable is checked the same way and never stored.
    set_host_env(&daemon, &[("BOAT_API_KEY", BOAT_KEY)]);
    let boat = fake_boat().await;
    let (status, from_env) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "boat.dev",
                "kind": "boat",
                "endpoint_url": boat.url,
                "verify_on_create": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{from_env}");
    assert_eq!(from_env["has_secret"], false);
    assert_eq!(from_env["last_probe_ok"], true);
    assert_eq!(
        from_env["last_probe_detail"],
        "boat is reachable and accepted the API key."
    );
    assert_eq!(boat.calls("GET", "/sandboxes").len(), 1);
}

#[tokio::test]
async fn a_verified_custom_driver_is_saved_with_the_abilities_it_reported() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let bin = tempfile::tempdir().expect("driver dir");
    let good = write_script(bin.path(), "helmroom-sandbox-mock", PROBING_DRIVER);
    let leaking = write_script(bin.path(), "helmroom-sandbox-leaky", LEAKING_DRIVER);
    let verbs = |dir: &Path| -> Vec<String> {
        std::fs::read_to_string(dir.join("verbs.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    };

    let (status, saved) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "helmroom-sandbox-mock",
                "kind": "custom_cli",
                "cli_command": good.display().to_string(),
                "verify_on_create": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    assert_eq!(saved["last_probe_ok"], true);
    assert_eq!(saved["last_probe_detail"], "mock cloud reachable");
    let caps = &saved["capabilities"];
    assert_eq!(
        (
            &caps["pause_resume"],
            &caps["fork"],
            &caps["expose_port"],
            &caps["snapshot_restore"]
        ),
        (&json!(true), &json!(true), &json!(true), &json!(false)),
        "what the driver named is on and what it left out stays off: {caps}"
    );
    assert_eq!(verbs(bin.path()), ["probe"], "the driver was started once");
    let (_, read_back) = daemon.get(&format!("{PROFILES}/{}", id_of(&saved))).await;
    assert_eq!(read_back["capabilities"], saved["capabilities"]);

    // A preview reports the same abilities without saving them anywhere.
    let (status, preview) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "custom_cli", "cli_command": good.display().to_string() }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["version"], "mock 1.2.3");
    assert_eq!(preview["capabilities"], saved["capabilities"]);

    let (status, text) = daemon
        .call_raw(
            Method::POST,
            PROFILES,
            None,
            Some(&json!({
                "name": "Leaky",
                "kind": "custom_cli",
                "cli_command": leaking.display().to_string(),
                "secret_value": SECRET,
                "verify_on_create": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert!(text.contains("E_PROVIDER_UNAVAILABLE"), "{text}");
    assert!(text.contains("driver program"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
    assert_eq!(profiles(&daemon).await.len(), 1);
    assert_nothing_stored(&daemon, SECRET);
}

#[tokio::test]
async fn a_create_without_the_flag_and_a_local_profile_are_saved_as_before() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let rack = fake_rackbay::start().await;

    for (name, flag) in [("Unflagged", None), ("Flag off", Some(false))] {
        let mut body = json!({
            "name": name,
            "kind": "rackbay",
            "endpoint_url": rack.url(),
            "secret_value": SECRET,
        });
        if let Some(flag) = flag {
            body["verify_on_create"] = json!(flag);
        }
        let saved = daemon.create_profile(&body).await;
        assert_eq!(saved["has_secret"], true);
        assert_eq!(saved["last_probe_ok"], Value::Null, "{saved}");
        assert_eq!(saved["last_probe_detail"], "");
        assert_eq!(saved["last_probed_at"], Value::Null);
    }
    assert!(
        rack.server.requests().is_empty(),
        "a profile is saved without asking its provider unless the request says so"
    );

    let local = daemon
        .create_profile(
            &json!({ "name": "This machine", "kind": "local", "verify_on_create": true }),
        )
        .await;
    assert_eq!(
        local["last_probe_ok"],
        Value::Null,
        "a local profile has no provider to verify: {local}"
    );
    assert_eq!(
        sandbox_audit(&daemon).await,
        [
            "sandbox.profile.create",
            "sandbox.profile.create",
            "sandbox.profile.create"
        ]
    );
}

#[tokio::test]
async fn the_api_description_lists_the_onboarding_routes() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let (status, spec) = daemon.get("/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    let paths = &spec["paths"];
    assert!(
        paths[DETECT]["get"]["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("human administrator only"))
    );
    assert!(
        paths[PREVIEW]["post"]["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("nothing is stored"))
    );
    assert!(
        paths[PROFILES]["post"]["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("verify_on_create"))
    );
}

/// What a proxy in front of a provider answers while the provider is down.
const BAD_GATEWAY_PAGE: &str = "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>\r\n<center><h1>502 Bad Gateway</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

#[tokio::test]
async fn a_refused_profile_tells_a_bad_key_from_a_provider_that_is_down() {
    const WRONG_KEY: &str = "boat_live_WRONG_KEY_9f00c1";
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let attempt = |endpoint: &str| {
        json!({
            "name": "boat.dev",
            "kind": "boat",
            "endpoint_url": endpoint,
            "secret_value": WRONG_KEY,
            "verify_on_create": true,
        })
    };
    /// The two lines of a provider error: the words for a person, and the detail behind "Show details".
    fn lines(message: &Value) -> (String, String) {
        let text = message.as_str().expect("text");
        let mut lines = text.lines();
        let lead = lines.next().unwrap_or("").to_string();
        let detail = lines.next().unwrap_or("").to_string();
        assert!(lines.next().is_none(), "more than two lines: {text}");
        assert!(
            !lead.contains('<') && !lead.contains('{'),
            "the lead holds a wire format: {lead}"
        );
        (lead, detail)
    }

    // The provider refuses the key: that is what is said, and making a new key is the advice.
    let boat = fake_boat().await;
    let (status, text) = daemon
        .call_raw(Method::POST, PROFILES, None, Some(&attempt(&boat.url)))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert!(!text.contains(WRONG_KEY), "{text}");
    let refused: Value = serde_json::from_str(&text).expect("error json");
    let (lead, detail) = lines(&refused["error"]["message"]);
    assert_eq!(lead, "boat rejected this API key.");
    assert!(
        detail.starts_with("Checking the boat API key failed: HTTP 401 Unauthorized"),
        "{detail}"
    );
    let hint = refused["error"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("Nothing was saved") && hint.contains("boat api-key create helmroom"),
        "{hint}"
    );
    // A check of unsaved settings says the same, as a check that failed.
    let (status, preview) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "boat", "endpoint_url": boat.url, "secret_value": WRONG_KEY }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["ok"], false);
    assert_eq!(lines(&preview["detail"]).0, "boat rejected this API key.");

    // The provider is down behind its proxy: nobody is sent off to make a new key, and no page markup is shown.
    let down =
        mock_server(|_| MockReply::bytes(502, "text/html", BAD_GATEWAY_PAGE.as_bytes().to_vec()))
            .await;
    let (status, text) = daemon
        .call_raw(Method::POST, PROFILES, None, Some(&attempt(&down.url)))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    let lower = text.to_ascii_lowercase();
    for never in ["<html", "<title", "<center", "nginx", "api-key create"] {
        assert!(!lower.contains(never), "the answer holds {never:?}: {text}");
    }
    let outage: Value = serde_json::from_str(&text).expect("error json");
    assert_eq!(
        outage["error"]["message"],
        "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nChecking the boat API key failed: HTTP 502 Bad Gateway"
    );
    let hint = outage["error"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("Nothing was saved") && hint.contains("Your credential may be fine"),
        "{hint}"
    );
    let (_, preview) = daemon
        .post(
            PREVIEW,
            &json!({ "kind": "boat", "endpoint_url": down.url, "secret_value": WRONG_KEY }),
        )
        .await;
    assert_eq!(preview["ok"], false);
    assert_eq!(
        lines(&preview["detail"]).0,
        "boat is temporarily unavailable (HTTP 502). Try again in a moment."
    );

    // Nothing listens at the address: the address is what to check, not the key.
    let (status, dead) = daemon.post(PROFILES, &attempt("http://127.0.0.1:9")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{dead}");
    let (lead, detail) = lines(&dead["error"]["message"]);
    assert_eq!(lead, "Could not reach boat.");
    assert!(
        detail.starts_with("Checking the boat API key failed: "),
        "{detail}"
    );
    let hint = dead["error"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("Nothing was saved")
            && hint.contains("API address")
            && !hint.contains("api-key create"),
        "{hint}"
    );

    assert!(profiles(&daemon).await.is_empty(), "no profile row exists");
    assert_nothing_stored(&daemon, WRONG_KEY);
}

#[tokio::test]
async fn a_saved_profile_remembers_that_its_key_was_refused() {
    const REVOKED_KEY: &str = "boat_live_REVOKED_KEY_55d1e2";
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    set_host_env(&daemon, &[]);
    let boat = fake_boat().await;
    let (status, saved) = daemon
        .post(
            PROFILES,
            &json!({
                "name": "boat.dev",
                "kind": "boat",
                "endpoint_url": boat.url,
                "secret_value": REVOKED_KEY,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    let (status, probe) = daemon
        .post(&format!("{PROFILES}/{}/probe", id_of(&saved)), &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{probe}");
    assert_eq!(probe["ok"], false, "{probe}");
    // why: a card reads this to say "Key rejected" and not "Unreachable", so the refusal has to be told from a dead address by what is stored
    let listed = profiles(&daemon).await;
    assert_eq!(listed[0]["last_probe_ok"], false);
    let stored = listed[0]["last_probe_detail"].as_str().expect("detail");
    assert_eq!(stored.lines().next(), Some("boat rejected this API key."));
    assert!(
        stored
            .lines()
            .nth(1)
            .is_some_and(|detail| detail.contains("failed: HTTP 401 ")),
        "{stored}"
    );
    assert!(!stored.contains("REVOKED_KEY"), "{stored}");

    let (status, updated) = daemon
        .patch(
            &format!("{PROFILES}/{}", id_of(&saved)),
            &json!({ "endpoint_url": "http://127.0.0.1:9" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let (_, probe) = daemon
        .post(&format!("{PROFILES}/{}/probe", id_of(&saved)), &json!({}))
        .await;
    assert_eq!(probe["ok"], false, "{probe}");
    let listed = profiles(&daemon).await;
    let stored = listed[0]["last_probe_detail"].as_str().expect("detail");
    assert_eq!(stored.lines().next(), Some("Could not reach boat."));
    assert!(!stored.contains("HTTP 401"), "{stored}");
}
