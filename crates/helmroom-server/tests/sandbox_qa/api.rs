//! The sandbox HTTP API and MCP tool: what is stored, who may call what, how assignments are inherited, and which input is refused.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

use helmroom_core::auth::Principal;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::{SandboxInstanceId, SandboxKind, SandboxProfileId, SandboxState};
use helmroom_core::types::{MissionId, WorkerId, WorkspaceId};
use helmroom_server::RuntimeMode;
use helmroom_server::sandbox::SecretSealer;
use helmroom_server::sandbox::secrets::SANDBOX_KEY_FILE;
use helmroom_store::NewSandboxInstance;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::daemon::{self, Daemon, contains_bytes, read_all_files};
use super::fake_rackbay::{self, FAKE_TOKEN};

const SECRET: &str = "rb_tok_SUPER_SECRET_4f9c1d2e7a";
const SECOND_SECRET: &str = "rb_tok_ROTATED_SECRET_8b3e6f";

fn rackbay_profile(name: &str, endpoint: &str, secret: &str) -> Value {
    json!({
        "name": name,
        "kind": "rackbay",
        "endpoint_url": endpoint,
        "secret_value": secret,
    })
}

fn operator() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "operator")
}

fn id_of(value: &Value) -> String {
    value["id"].as_str().expect("id").to_string()
}

/// Asserts that no file the daemon keeps, and none of the given texts, holds `secret` in the clear.
fn assert_secret_nowhere(daemon: &Daemon, secret: &str, texts: &[(&str, &str)]) {
    for (label, text) in texts {
        assert!(
            !text.contains(secret),
            "{label} leaks the credential: {text}"
        );
    }
    for (path, bytes) in read_all_files(daemon.data_dir()) {
        assert!(
            !contains_bytes(&bytes, secret.as_bytes()),
            "{} holds the credential in the clear",
            path.display()
        );
    }
}

fn insert_instance(
    daemon: &Daemon,
    profile_id: &str,
    mission_id: &str,
    worker_id: Option<&str>,
    vm: &str,
) -> SandboxInstanceId {
    daemon
        .state
        .store
        .insert_sandbox_instance(&NewSandboxInstance {
            workspace_id: WorkspaceId::default_workspace(),
            profile_id: SandboxProfileId::parse(profile_id).expect("profile id"),
            mission_id: MissionId::parse(mission_id).expect("mission id"),
            worker_id: worker_id.map(|raw| WorkerId::parse(raw).expect("worker id")),
            provider_kind: SandboxKind::Rackbay,
            provider_vm_id: vm.to_string(),
            provider_vm_name: vm.to_string(),
            state: SandboxState::Running,
            preview_url: None,
            vcpu: Some(2),
            memory_mib: Some(2048),
            disk_gib: Some(10),
            forked_from: None,
            detached: false,
        })
        .expect("insert instance")
        .id
}

#[tokio::test]
async fn a_credential_is_sealed_at_rest_and_never_comes_back() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let key_path = daemon.data_dir().join(SANDBOX_KEY_FILE);
    assert!(
        !key_path.exists(),
        "a daemon that stores no sandbox credential writes no key file"
    );

    let (status, created_text) = daemon
        .call_raw(
            Method::POST,
            "/v1/sandboxes/profiles",
            None,
            Some(&rackbay_profile(
                "Rack one",
                "https://rack.example.test:7610",
                SECRET,
            )),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created_text}");
    let created: Value = serde_json::from_str(&created_text).expect("profile json");
    assert_eq!(created["has_secret"], true);
    assert_eq!(created["kind"], "rackbay");
    assert!(created.get("secret_value").is_none());
    assert!(created.get("secret_sealed").is_none());
    let profile_id = id_of(&created);

    let key = std::fs::read(&key_path).expect("key file written with the first credential");
    assert_eq!(key.len(), 32);
    let mode = std::fs::metadata(&key_path)
        .expect("key meta")
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o600,
        "only the daemon's user may read the key"
    );

    let id = SandboxProfileId::parse(&profile_id).expect("id");
    let sealed = daemon
        .state
        .store
        .sandbox_profile_sealed_secret_internal(&WorkspaceId::default_workspace(), &id)
        .expect("read sealed")
        .expect("a sealed credential is stored");
    assert!(!contains_bytes(&sealed, SECRET.as_bytes()));
    let sealer = SecretSealer::in_dir(daemon.data_dir());
    assert_eq!(sealer.open(&id, &sealed).expect("open").as_str(), SECRET);
    let other = SandboxProfileId::parse("sbx-000000000000").expect("id");
    assert!(
        sealer.open(&other, &sealed).is_err(),
        "a sealed credential only opens for the profile it was stored on"
    );

    let (_, list_text) = daemon
        .call_raw(Method::GET, "/v1/sandboxes/profiles", None, None)
        .await;
    let (_, one_text) = daemon
        .call_raw(
            Method::GET,
            &format!("/v1/sandboxes/profiles/{profile_id}"),
            None,
            None,
        )
        .await;
    let (_, audit_text) = daemon.call_raw(Method::GET, "/v1/audit", None, None).await;
    let (_, events_text) = daemon
        .call_raw(Method::GET, "/v1/events/recent", None, None)
        .await;
    assert!(
        audit_text.contains("sandbox.profile.create"),
        "{audit_text}"
    );
    assert_secret_nowhere(
        &daemon,
        SECRET,
        &[
            ("create response", &created_text),
            ("profile list", &list_text),
            ("profile read", &one_text),
            ("audit log", &audit_text),
            ("event feed", &events_text),
        ],
    );

    // A refused request must not echo the credential it carried.
    let (status, refused) = daemon
        .call_raw(
            Method::POST,
            "/v1/sandboxes/profiles",
            None,
            Some(&rackbay_profile(
                "Rack two",
                "http://rack.example.test:7610",
                SECOND_SECRET,
            )),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_secret_nowhere(&daemon, SECOND_SECRET, &[("refusal", &refused)]);

    // Rotating replaces the stored value; an empty value removes it.
    let (status, rotated_text) = daemon
        .call_raw(
            Method::PATCH,
            &format!("/v1/sandboxes/profiles/{profile_id}"),
            None,
            Some(&json!({ "secret_value": SECOND_SECRET })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rotated_text}");
    let resealed = daemon
        .state
        .store
        .sandbox_profile_sealed_secret_internal(&WorkspaceId::default_workspace(), &id)
        .expect("read sealed")
        .expect("still sealed");
    assert_eq!(
        sealer.open(&id, &resealed).expect("open").as_str(),
        SECOND_SECRET
    );
    let (_, audit_text) = daemon.call_raw(Method::GET, "/v1/audit", None, None).await;
    assert_secret_nowhere(
        &daemon,
        SECOND_SECRET,
        &[
            ("rotate response", &rotated_text),
            ("audit log", &audit_text),
        ],
    );

    let (status, cleared) = daemon
        .patch(
            &format!("/v1/sandboxes/profiles/{profile_id}"),
            &json!({ "secret_value": "" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["has_secret"], false);
    assert!(
        daemon
            .state
            .store
            .sandbox_profile_sealed_secret_internal(&WorkspaceId::default_workspace(), &id)
            .expect("read sealed")
            .is_none()
    );
}

#[tokio::test]
async fn a_probe_reports_reachability_without_repeating_the_credential() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let rack = fake_rackbay::start().await;

    let good = daemon
        .create_profile(&rackbay_profile("Good rack", rack.url(), FAKE_TOKEN))
        .await;
    let (status, probe) = daemon
        .post(
            &format!("/v1/sandboxes/profiles/{}/probe", id_of(&good)),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probe}");
    assert_eq!(probe["ok"], true, "{probe}");
    assert_eq!(probe["kind"], "rackbay");
    assert_eq!(probe["version"], "0.9.0-test");
    assert_eq!(probe["capabilities"]["fork"], true);

    // The stand-in echoes the credential it refuses, as a careless provider might.
    let bad = daemon
        .create_profile(&rackbay_profile("Bad rack", rack.url(), SECRET))
        .await;
    let (status, probe_text) = daemon
        .call_raw(
            Method::POST,
            &format!("/v1/sandboxes/profiles/{}/probe", id_of(&bad)),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probe_text}");
    let probe: Value = serde_json::from_str(&probe_text).expect("probe json");
    assert_eq!(probe["ok"], false, "{probe}");
    let (_, list_text) = daemon
        .call_raw(Method::GET, "/v1/sandboxes/profiles", None, None)
        .await;
    let (_, audit_text) = daemon.call_raw(Method::GET, "/v1/audit", None, None).await;
    assert!(list_text.contains("last_probe_detail"));
    assert_secret_nowhere(
        &daemon,
        SECRET,
        &[
            ("probe response", &probe_text),
            ("profile list", &list_text),
            ("audit log", &audit_text),
        ],
    );
}

#[tokio::test]
async fn only_a_human_administrator_reaches_profiles() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let profile = daemon
        .create_profile(&rackbay_profile(
            "Rack",
            "https://rack.example.test",
            SECRET,
        ))
        .await;
    let profile_id = id_of(&profile);
    let mission = daemon.create_mission("Guarded", Some(&profile_id)).await;
    let mission_id = id_of(&mission);
    let other_mission = daemon.create_mission("Elsewhere", None).await;
    let other_mission_id = id_of(&other_mission);
    let worker = daemon
        .state
        .store
        .spawn_worker(
            &operator(),
            &MissionId::parse(&mission_id).expect("mission id"),
            "Scout",
            "Look around",
            ProviderPlan::Claude,
        )
        .expect("spawn worker");
    let worker_id = worker.id.as_str().to_string();
    let captain = daemon.mint(&mission_id, None).await;
    let crewmate = daemon.mint(&mission_id, Some(&worker_id)).await;

    let one = format!("/v1/sandboxes/profiles/{profile_id}");
    let probe = format!("/v1/sandboxes/profiles/{profile_id}/probe");
    let new_profile = json!({
        "name": "Mine",
        "kind": "custom_cli",
        "cli_command": "helmroom-sandbox-mine",
    });
    let attempts: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::GET, "/v1/sandboxes/profiles", None),
        (Method::GET, one.as_str(), None),
        (Method::POST, "/v1/sandboxes/profiles", Some(new_profile)),
        (
            Method::PATCH,
            one.as_str(),
            Some(json!({ "cli_command": "sh" })),
        ),
        (
            Method::PATCH,
            one.as_str(),
            Some(json!({ "enabled": false })),
        ),
        (Method::DELETE, one.as_str(), None),
        (Method::POST, probe.as_str(), None),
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
            assert!(!text.contains(SECRET));
            assert!(
                !text.contains("rack.example.test"),
                "a refusal says nothing about the profile: {text}"
            );
        }
        // Moving an existing Captain or crewmate between sandboxes is a human decision too.
        let (status, text) = daemon
            .call_raw(
                Method::PATCH,
                &format!("/v1/workers/{worker_id}/sandbox"),
                Some(token),
                Some(&json!({ "sandbox_profile_id": null })),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{who} worker sandbox: {text}"
        );
        let (status, text) = daemon
            .call_raw(
                Method::PATCH,
                &format!("/v1/missions/{mission_id}"),
                Some(token),
                Some(&json!({ "sandbox_profile_id": null })),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{who} mission sandbox: {text}"
        );
    }
    let (status, still) = daemon.get(&one).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        still["enabled"], true,
        "no refused request changed the profile"
    );
    let (_, list) = daemon.get("/v1/sandboxes/profiles").await;
    assert_eq!(list["profiles"].as_array().map(Vec::len), Some(1));

    // What agents may see: the backends, and the sandboxes of their own crew.
    let own = insert_instance(&daemon, &profile_id, &mission_id, None, "vm-shared");
    let private = insert_instance(
        &daemon,
        &profile_id,
        &mission_id,
        Some(&worker_id),
        "vm-own",
    );
    let foreign = insert_instance(&daemon, &profile_id, &other_mission_id, None, "vm-foreign");
    for token in [&captain, &crewmate] {
        let (status, kinds) = daemon
            .call(Method::GET, "/v1/sandboxes/kinds", Some(token), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kinds["kinds"].as_array().map(Vec::len), Some(8));

        let (status, listed) = daemon
            .call(Method::GET, "/v1/sandboxes/instances", Some(token), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let ids: Vec<&str> = listed["instances"]
            .as_array()
            .expect("instances")
            .iter()
            .filter_map(|instance| instance["id"].as_str())
            .collect();
        assert!(ids.contains(&own.as_str()) && ids.contains(&private.as_str()));
        assert!(
            !ids.contains(&foreign.as_str()),
            "another crew's sandbox is listed"
        );

        let (status, _) = daemon
            .call(
                Method::GET,
                &format!("/v1/sandboxes/instances?mission_id={other_mission_id}"),
                Some(token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = daemon
            .call(
                Method::GET,
                &format!("/v1/sandboxes/instances/{}", foreign.as_str()),
                Some(token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = daemon
            .call(
                Method::POST,
                &format!("/v1/sandboxes/instances/{}/destroy", foreign.as_str()),
                Some(token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // A crewmate cannot stop the VM its whole crew shares, and nobody but a human opens a public URL.
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            &format!("/v1/sandboxes/instances/{}/pause", own.as_str()),
            Some(&crewmate),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            &format!("/v1/sandboxes/instances/{}/expose-port", own.as_str()),
            Some(&captain),
            Some(&json!({ "port": 8080, "public": true })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");

    // The MCP tool tells an agent where it runs and nothing about how the backend is reached.
    let init = daemon
        .client
        .post(format!("{}/mcp", daemon.url))
        .bearer_auth(&crewmate)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("mcp init");
    let session = init
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .expect("mcp session")
        .to_string();
    let mcp = |id: u32, method: &str, params: Value| {
        daemon
            .client
            .post(format!("{}/mcp", daemon.url))
            .bearer_auth(&crewmate)
            .header("Mcp-Session-Id", &session)
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
    };
    let tools = mcp(2, "tools/list", json!({}))
        .await
        .expect("tools/list")
        .text()
        .await
        .expect("tools text");
    assert!(tools.contains("\"sandbox_status\""));
    for mutating in [
        "sandbox_profile",
        "sandbox_destroy",
        "sandbox_pause",
        "sandbox_fork",
    ] {
        assert!(!tools.contains(mutating), "MCP offers {mutating}");
    }
    let status_text = mcp(
        3,
        "tools/call",
        json!({ "name": "sandbox_status", "arguments": {} }),
    )
    .await
    .expect("sandbox_status")
    .text()
    .await
    .expect("status text");
    let status_json: Value = serde_json::from_str(&status_text).expect("mcp json");
    let report = &status_json["result"]["structuredContent"];
    assert_eq!(status_json["result"]["isError"], false, "{status_text}");
    assert_eq!(report["runs_on_host"], false);
    assert_eq!(report["worker_id"], worker_id.as_str());
    assert_eq!(report["effective_profile"]["id"], profile_id.as_str());
    assert_eq!(report["effective_profile"]["kind"], "rackbay");
    assert_eq!(report["instances"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        report["selectable_profiles"].as_array().map(Vec::len),
        Some(1)
    );
    for hidden in [
        SECRET,
        "rack.example.test",
        "endpoint_url",
        "auth_env_var",
        "cli_command",
    ] {
        assert!(
            !status_text.contains(hidden),
            "MCP status exposes {hidden}: {status_text}"
        );
    }
    let foreign_status = mcp(
        4,
        "tools/call",
        json!({ "name": "sandbox_status", "arguments": { "mission_id": other_mission_id } }),
    )
    .await
    .expect("foreign sandbox_status")
    .json::<Value>()
    .await
    .expect("foreign json");
    assert_eq!(
        foreign_status["result"]["isError"], true,
        "{foreign_status}"
    );
}

#[tokio::test]
async fn the_sandbox_is_inherited_from_project_to_captain_to_crewmate() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let store = &daemon.state.store;
    let ws = WorkspaceId::default_workspace();
    let profile = |name: &str| rackbay_profile(name, "https://rack.example.test", "");
    let project_default = id_of(&daemon.create_profile(&profile("Project default")).await);
    let captain_choice = id_of(&daemon.create_profile(&profile("Captain choice")).await);
    let crewmate_choice = id_of(&daemon.create_profile(&profile("Crewmate choice")).await);
    let host = id_of(
        &daemon
            .create_profile(&json!({ "name": "This machine", "kind": "local" }))
            .await,
    );

    let (status, project) = daemon
        .post(
            "/v1/projects",
            &json!({ "name": "Sandboxed", "sandbox_profile_id": project_default }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{project}");
    assert_eq!(project["sandbox_profile_id"], project_default.as_str());
    let project_id = id_of(&project);

    let (status, mission) = daemon
        .post(
            "/v1/missions",
            &json!({
                "project_id": project_id,
                "captain_name": "Inheritor",
                "title": "Inheritor",
                "goal": "Inherit",
                "repo_path": "",
                "captain_provider": "claude",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{mission}");
    assert_eq!(mission["sandbox_profile_id"], Value::Null);
    let mission_id = MissionId::parse(&id_of(&mission)).expect("mission id");
    let worker = store
        .spawn_worker(
            &operator(),
            &mission_id,
            "Scout",
            "Look",
            ProviderPlan::Claude,
        )
        .expect("spawn");
    let effective = |worker: Option<&WorkerId>| {
        store
            .resolve_effective_sandbox_profile(&ws, &mission_id, worker)
            .expect("resolve")
            .map(|profile| profile.id.as_str().to_string())
    };

    // Project default reaches the Captain and its crewmate.
    assert_eq!(effective(None), Some(project_default.clone()));
    assert_eq!(effective(Some(&worker.id)), Some(project_default.clone()));

    // The Captain's own choice wins over the project's, for itself and its crew.
    let (status, updated) = daemon
        .patch(
            &format!("/v1/missions/{}", mission_id.as_str()),
            &json!({ "sandbox_profile_id": captain_choice }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["sandbox_profile_id"], captain_choice.as_str());
    assert_eq!(effective(None), Some(captain_choice.clone()));
    assert_eq!(effective(Some(&worker.id)), Some(captain_choice.clone()));

    // A crewmate's own choice wins over both, and only for that crewmate.
    let worker_path = format!("/v1/workers/{}/sandbox", worker.id.as_str());
    let (status, updated) = daemon
        .patch(
            &worker_path,
            &json!({ "sandbox_profile_id": crewmate_choice }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["sandbox_profile_id"], crewmate_choice.as_str());
    assert_eq!(effective(Some(&worker.id)), Some(crewmate_choice.clone()));
    assert_eq!(effective(None), Some(captain_choice.clone()));

    // What that crewmate spawns starts in the same sandbox, so it cannot spawn its way out.
    let child = store
        .spawn_worker_with_profile(
            &operator(),
            &mission_id,
            Some(&worker.id),
            Some("Child"),
            None,
            "Child",
            "Help",
            None,
            None,
            None,
            None,
        )
        .expect("spawn child");
    assert_eq!(
        child
            .sandbox_profile_id
            .as_ref()
            .map(SandboxProfileId::as_str),
        Some(crewmate_choice.as_str())
    );
    assert_eq!(effective(Some(&child.id)), Some(crewmate_choice.clone()));

    // An agent may pick a remote sandbox for a new crewmate, never the host and never a disabled profile.
    let captain = daemon.mint(mission_id.as_str(), None).await;
    let spawn = |profile: String| {
        json!({
            "mission_id": mission_id.as_str(),
            "title": "Picked",
            "prompt": "Work",
            "sandbox_profile_id": profile,
        })
    };
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            "/v1/workers",
            Some(&captain),
            Some(&spawn(host.clone())),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an agent put a crewmate on the host: {text}"
    );
    let (status, _) = daemon
        .patch(
            &format!("/v1/sandboxes/profiles/{crewmate_choice}"),
            &json!({ "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            "/v1/workers",
            Some(&captain),
            Some(&spawn(crewmate_choice.clone())),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            "/v1/workers",
            Some(&captain),
            Some(&spawn("sbx-ffffffffffff".to_string())),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{text}");
    let workers = store
        .list_workers(&operator(), Some(&mission_id))
        .expect("list");
    assert_eq!(
        workers.len(),
        2,
        "a refused spawn leaves no crewmate behind"
    );

    // A disabled profile is not skipped in favour of the next one: the agent must not run at all.
    assert_eq!(effective(Some(&worker.id)), Some(crewmate_choice.clone()));
    assert!(
        daemon
            .state
            .sandboxes
            .resolve_for_turn(&ws, &mission_id, Some(&worker.id))
            .is_err(),
        "a turn under a disabled profile must be refused, not moved to the host"
    );

    // A profile that is still assigned cannot be removed.
    let (status, text) = daemon
        .call_raw(
            Method::DELETE,
            &format!("/v1/sandboxes/profiles/{captain_choice}"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(
        text.contains("is still in use by 1 Captain."),
        "the refusal names what uses the profile: {text}"
    );
    assert!(
        !text.contains("(s)") && !text.contains(" 0 "),
        "the refusal counts nothing that is not there: {text}"
    );

    // Clearing each level falls back to the next one, and finally to the host.
    let (status, cleared) = daemon
        .patch(&worker_path, &json!({ "sandbox_profile_id": null }))
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["sandbox_profile_id"], Value::Null);
    assert_eq!(effective(Some(&worker.id)), Some(captain_choice.clone()));
    assert_eq!(
        effective(Some(&child.id)),
        Some(crewmate_choice.clone()),
        "clearing one crewmate leaves the others as they were"
    );

    let (status, _) = daemon
        .patch(
            &format!("/v1/missions/{}", mission_id.as_str()),
            &json!({ "sandbox_profile_id": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(effective(None), Some(project_default.clone()));
    assert_eq!(effective(Some(&worker.id)), Some(project_default.clone()));

    let (status, _) = daemon
        .patch(
            &format!("/v1/projects/{project_id}"),
            &json!({ "sandbox_profile_id": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        effective(None),
        None,
        "with nothing assigned the Captain runs on the host"
    );
    assert_eq!(effective(Some(&worker.id)), None);

    // A profile of kind `local` is an explicit way to say the same thing.
    let (status, _) = daemon
        .patch(
            &format!("/v1/missions/{}", mission_id.as_str()),
            &json!({ "sandbox_profile_id": host }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        daemon
            .state
            .sandboxes
            .resolve_for_turn(&ws, &mission_id, None)
            .expect("resolve for turn")
            .is_none(),
        "a local profile runs the turn on the host"
    );
}

#[tokio::test]
async fn unsafe_endpoints_commands_and_paths_are_refused() {
    let daemon = daemon::start(RuntimeMode::SimulatedDemo).await;
    let base = |extra: Value| {
        let mut body = json!({ "name": "Probe me", "kind": "rackbay" });
        for (key, value) in extra.as_object().expect("object") {
            body[key] = value.clone();
        }
        body
    };
    let refused: Vec<(&str, Value)> = vec![
        (
            "cloud metadata address",
            base(json!({ "endpoint_url": "http://169.254.169.254/latest" })),
        ),
        (
            "metadata over https",
            base(json!({ "endpoint_url": "https://169.254.169.254" })),
        ),
        (
            "unspecified address",
            base(json!({ "endpoint_url": "https://0.0.0.0:7610" })),
        ),
        (
            "plain http to a remote host",
            base(json!({ "endpoint_url": "http://rack.example.test" })),
        ),
        (
            "credentials in the URL",
            base(json!({ "endpoint_url": "https://user:pw@rack.example.test" })),
        ),
        (
            "query string",
            base(json!({ "endpoint_url": "https://rack.example.test/?next=http://evil" })),
        ),
        (
            "file scheme",
            base(json!({ "endpoint_url": "file:///etc/passwd" })),
        ),
        (
            "gopher scheme",
            base(json!({ "endpoint_url": "gopher://rack.example.test" })),
        ),
        ("no endpoint at all", base(json!({}))),
        (
            "second URL in the driver settings",
            base(json!({
                "endpoint_url": "https://rack.example.test",
                "extra_config_json": "{\"files_url\":\"http://169.254.169.254\"}",
            })),
        ),
        (
            "guest folder that climbs out",
            base(json!({
                "endpoint_url": "https://rack.example.test",
                "extra_config_json": "{\"workspace_dir\":\"/workspace/../../etc\"}",
            })),
        ),
        (
            "relative guest folder",
            base(json!({
                "endpoint_url": "https://rack.example.test",
                "extra_config_json": "{\"state_dir\":\"var/lib\"}",
            })),
        ),
        (
            "variable the loader reads",
            base(
                json!({ "endpoint_url": "https://rack.example.test", "auth_env_var": "LD_PRELOAD" }),
            ),
        ),
        (
            "variable with shell syntax",
            base(
                json!({ "endpoint_url": "https://rack.example.test", "auth_env_var": "X;reboot" }),
            ),
        ),
        (
            "program on an HTTP backend",
            base(json!({ "endpoint_url": "https://rack.example.test", "cli_command": "sh" })),
        ),
        (
            "callback to a metadata address",
            base(json!({
                "endpoint_url": "https://rack.example.test",
                "callback_url": "http://169.254.169.254",
            })),
        ),
    ];
    for (what, body) in &refused {
        let (status, text) = daemon
            .call_raw(Method::POST, "/v1/sandboxes/profiles", None, Some(body))
            .await;
        assert!(
            status.is_client_error(),
            "{what} must be refused, got {status}: {text}"
        );
    }

    let custom =
        |command: &str| json!({ "name": "Custom", "kind": "custom_cli", "cli_command": command });
    for command in [
        "",
        "sh",
        "/bin/sh",
        "helmroom-sandbox-",
        "helmroom-sandbox-x; rm -rf /",
        "helmroom-sandbox-x && reboot",
        "helmroom-sandbox-x --flag",
        "helmroom-sandbox-$(id)",
        "helmroom-sandbox-`id`",
        "helmroom-sandbox-x|nc",
        "../helmroom-sandbox-x",
        "/opt/../bin/helmroom-sandbox-x",
        "bin/helmroom-sandbox-x",
        "-helmroom-sandbox-x",
        "helmroom-sandbox-x\nreboot",
    ] {
        let (status, text) = daemon
            .call_raw(
                Method::POST,
                "/v1/sandboxes/profiles",
                None,
                Some(&custom(command)),
            )
            .await;
        assert!(
            status.is_client_error(),
            "custom_cli command {command:?} must be refused, got {status}: {text}"
        );
    }
    let (_, list) = daemon.get("/v1/sandboxes/profiles").await;
    assert_eq!(
        list["profiles"].as_array().map(Vec::len),
        Some(0),
        "no refused request stored a profile"
    );

    // What is allowed: a bare driver name, an absolute path to one, and loopback http for a rack on this machine.
    let named = daemon
        .create_profile(&custom("helmroom-sandbox-mycloud"))
        .await;
    assert_eq!(
        named["capabilities"]["fork"], false,
        "a custom driver can do nothing until it was probed"
    );
    daemon
        .create_profile(&json!({
            "name": "Custom by path",
            "kind": "custom_cli",
            "cli_command": "/usr/local/bin/helmroom-sandbox-mycloud",
        }))
        .await;
    daemon
        .create_profile(&rackbay_profile(
            "Loopback rack",
            "http://127.0.0.1:7610",
            "",
        ))
        .await;

    // An update is held to the same rules as a create.
    let named_path = format!("/v1/sandboxes/profiles/{}", id_of(&named));
    for change in [
        json!({ "cli_command": "sh -c reboot" }),
        json!({ "cli_command": "/bin/sh" }),
        json!({ "endpoint_url": "http://rack.example.test" }),
        json!({ "extra_config_json": "[1,2]" }),
    ] {
        let (status, text) = daemon
            .call_raw(Method::PATCH, &named_path, None, Some(&change))
            .await;
        assert!(
            status.is_client_error(),
            "{change} must be refused, got {status}: {text}"
        );
    }
    let (_, unchanged) = daemon.get(&named_path).await;
    assert_eq!(unchanged["cli_command"], "helmroom-sandbox-mycloud");

    // Ids are checked before anything is looked up or sent to a provider.
    for path in [
        "/v1/sandboxes/instances/..%2F..%2Fetc",
        "/v1/sandboxes/instances/sbi-",
        "/v1/sandboxes/instances/vm%20one",
        "/v1/sandboxes/profiles/sbx-%24(id)",
    ] {
        let (status, text) = daemon.call_raw(Method::GET, path, None, None).await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND,
            "{path} gave {status}: {text}"
        );
    }
    let (status, text) = daemon
        .call_raw(
            Method::GET,
            "/v1/sandboxes/instances/sbi-0123456789ab",
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{text}");
    let (status, text) = daemon
        .call_raw(
            Method::POST,
            "/v1/sandboxes/instances/sbi-0123456789ab/expose-port",
            None,
            Some(&json!({ "port": 70000 })),
        )
        .await;
    assert!(
        status.is_client_error(),
        "port out of range gave {status}: {text}"
    );
}

#[tokio::test]
async fn policy_patch_validates_order_scopes_overrides_and_secondary_usage()
-> Result<(), Box<dyn std::error::Error>> {
    let d = daemon::start(RuntimeMode::SimulatedDemo).await;
    let a = id_of(
        &d.create_profile(&rackbay_profile("First", "https://rack.example.test", ""))
            .await,
    );
    let b = id_of(
        &d.create_profile(&rackbay_profile("Second", "https://rack.example.test", ""))
            .await,
    );
    let local = id_of(
        &d.create_profile(&json!({"name":"Local","kind":"local"}))
            .await,
    );
    let mission = d.create_mission("Switchboard", Some(&local)).await;
    assert_eq!(mission["sandbox_policy"]["mode"], "off");
    let id = id_of(&mission);
    let mid = MissionId::parse(&id)?;
    let ws = WorkspaceId::default_workspace();
    let path = format!("/v1/missions/{id}/sandbox-policy");
    let worker =
        d.state
            .store
            .spawn_worker(&operator(), &mid, "Scout", "Look", ProviderPlan::Claude)?;
    let token = d.mint(&id, None).await;
    assert_eq!(
        d.call(
            Method::PATCH,
            &path,
            Some(&token),
            Some(&json!({"mode":"off"}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for ids in [json!([]), json!([a, a]), json!([a, local])] {
        assert_eq!(
            d.patch(&path, &json!({"mode":"on","profile_ids":ids}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        d.patch(&path, &json!({"mode":"on","profile_ids":["sbx-missing"]}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        d.patch(&path, &json!({"max_parallel":0})).await.0,
        StatusCode::BAD_REQUEST
    );
    let resolve = |worker: Option<&WorkerId>| {
        d.state
            .sandboxes
            .resolve_for_turn(&ws, &mid, worker)
            .map(|p| p.map(|p| p.id.as_str().to_owned()))
    };
    for (scope, cap, crew) in [
        ("crew_only", false, true),
        ("captain_only", true, false),
        ("captain_and_crew", true, true),
    ] {
        let (status, saved) = d
            .patch(
                &path,
                &json!({"mode":"on","profile_ids":[a,b],"scope":scope,"max_parallel":4}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["sandbox_profile_id"], a);
        assert_eq!(resolve(None)?, cap.then(|| a.clone()));
        assert_eq!(resolve(Some(&worker.id))?, crew.then(|| a.clone()));
    }
    let (status, _) = d
        .call(
            Method::DELETE,
            &format!("/v1/sandboxes/profiles/{b}"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, saved) = d.patch(&path, &json!({"routing":"balance_load"})).await;
    assert_eq!(saved["sandbox_policy"]["max_parallel"], 4);
    let (_, saved) = d.patch(&path, &json!({"max_parallel":null})).await;
    assert_eq!(saved["sandbox_policy"]["max_parallel"], Value::Null);
    d.state.store.set_worker_sandbox_profile(
        &operator(),
        &worker.id,
        Some(&SandboxProfileId::parse(&b)?),
        true,
    )?;
    for mode in ["off", "inherit"] {
        let (_, saved) = d.patch(&path, &json!({"mode":mode})).await;
        assert_eq!(saved["sandbox_profile_id"], Value::Null);
        assert_eq!(resolve(None)?, None);
        assert_eq!(resolve(Some(&worker.id))?.as_deref(), Some(b.as_str()));
    }
    let (status, saved) = d
        .call(
            Method::PUT,
            &format!("/v1/missions/{id}/sandbox"),
            None,
            Some(&json!({"sandbox_profile_id":a})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["sandbox_policy"]["profile_ids"], json!([a]));
    Ok(())
}
