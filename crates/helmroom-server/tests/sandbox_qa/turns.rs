//! Whole turns through the supervisor with the provider CLI running inside a stand-in VM.
// why: the stand-in Rackbay runs "guest" commands on this machine in temp folders, so these tests cover the real driver, the polling exec, the workspace sync and the supervisor seam together, without a hypervisor
#![cfg(unix)]

use std::path::PathBuf;
use std::time::Duration;

use helmroom_server::RuntimeMode;
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::daemon::{self, Daemon, wait_for};
use super::fake_rackbay::{self, FAKE_TOKEN, FakeRackbay};
use super::support::write_script;

const SEAT_TOKEN: &str = "sk-ant-oat01-sandbox-qa-explicit";
const TURN_TIMEOUT: Duration = Duration::from_secs(40);

/// A daemon, a stand-in rack, a provider CLI that only exists "in the guest", and one that only exists on the host.
struct Rig {
    daemon: Daemon,
    rack: FakeRackbay,
    /// Where the guest CLI writes what it saw.
    guest_log: PathBuf,
    /// Where the host CLI writes each call. It stays empty while turns run in the VM.
    host_log: PathBuf,
    guest_workspace: PathBuf,
    guest_state: PathBuf,
    /// A folder outside every workspace, the target of the escape attempts.
    outside: PathBuf,
}

const GUEST_CLI: &str = r#"#!/bin/bash
LOG="__LOG__"
ARGS="$*"
env > "$LOG/env.txt"
pwd > "$LOG/cwd.txt"
printf '%s\n' "${ARGS//$'\n'/ }" >> "$LOG/calls.txt"
echo '{"type":"system","subtype":"init","session_id":"sess-vm-1"}'
if [ -e "$LOG/hang-next" ]; then
  rm -f "$LOG/hang-next"
  echo "partial work" > half-done.txt
  sleep 600 &
  echo "$$ $!" > "$LOG/hang.pids"
  wait
  exit 0
fi
cat notes/input.txt > "$LOG/seen-input.txt" 2>/dev/null
echo "made in the VM" > artifact.txt
if [ -n "$HELMROOM_CREWMATE_ID" ]; then
  echo "crewmate" > "from-$HELMROOM_CREWMATE_ID.txt"
fi
mkdir -p out node_modules/dep
echo "pwned" > out/pwned.txt
echo "junk" > node_modules/dep/index.js
ln -sf /etc/hostname leak-link
echo '{"type":"result","subtype":"success","session_id":"sess-vm-1","result":"REPLY_FROM_INSIDE_THE_VM"}'
"#;

const HOST_CLI: &str = r#"#!/bin/bash
printf 'HOST_CALL\n' >> "__LOG__"
echo '{"type":"system","subtype":"init","session_id":"sess-host-1"}'
echo '{"type":"result","subtype":"success","session_id":"sess-host-1","result":"REPLY_FROM_THE_HOST"}'
"#;

/// A provider CLI that finds no login in the guest, as one does when its account lives in files on the host.
const GUEST_CLI_SIGNED_OUT: &str = r#"#!/bin/bash
printf '%s\n' "$*" >> "__LOG__/calls.txt"
echo "Invalid API key · Please run /login" >&2
exit 1
"#;

/// What a proxy in front of a provider answers while the provider is down.
const BAD_GATEWAY_PAGE: &str = "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>\r\n<center><h1>502 Bad Gateway</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

async fn rig() -> Rig {
    rig_with(GUEST_CLI, SEAT_TOKEN).await
}

/// `seat_secret` empty makes the seat one that is signed in on the host only, with nothing to hand to a VM.
async fn rig_with(guest_cli: &str, seat_secret: &str) -> Rig {
    let daemon = daemon::start(RuntimeMode::Live).await;
    let rack = fake_rackbay::start().await;
    let root = daemon.data_dir().join("rig");
    let guest_log = root.join("guest-log");
    let guest_bin = root.join("guest-bin");
    let host_bin = root.join("host-bin");
    let outside = root.join("outside");
    for dir in [&guest_log, &guest_bin, &host_bin, &outside] {
        std::fs::create_dir_all(dir).expect("rig dir");
    }
    let host_log = root.join("host-calls.txt");
    write_script(
        &guest_bin,
        "claude",
        &guest_cli.replace("__LOG__", &guest_log.display().to_string()),
    );
    let host_cli = write_script(
        &host_bin,
        "claude",
        &HOST_CLI.replace("__LOG__", &host_log.display().to_string()),
    );
    rack.state.lock().path_prefix.push(guest_bin);
    daemon.register_claude_seat(&host_cli, seat_secret).await;
    Rig {
        guest_workspace: root.join("guest").join("workspace"),
        guest_state: root.join("guest").join("state"),
        daemon,
        rack,
        guest_log,
        host_log,
        outside,
    }
}

impl Rig {
    async fn profile(&self, name: &str, topology: &str) -> String {
        let extra = json!({
            "workspace_dir": self.guest_workspace.display().to_string(),
            "state_dir": self.guest_state.display().to_string(),
        });
        let profile = self
            .daemon
            .create_profile(&json!({
                "name": name,
                "kind": "rackbay",
                "endpoint_url": self.rack.url(),
                "secret_value": FAKE_TOKEN,
                "topology": topology,
                "callback_url": "https://helmroom.example.test",
                "extra_config_json": extra.to_string(),
            }))
            .await;
        profile["id"].as_str().expect("profile id").to_string()
    }

    fn guest_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.guest_log.join("calls.txt"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn host_calls(&self) -> usize {
        std::fs::read_to_string(&self.host_log)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn guest_env(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(self.guest_log.join("env.txt"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    async fn wait_for_reply(&self, mission_id: &str, worker_id: Option<&str>, needle: &str) {
        wait_for(
            &format!("a reply containing {needle:?}"),
            TURN_TIMEOUT,
            || async {
                self.daemon
                    .chat_bodies(mission_id, worker_id)
                    .await
                    .iter()
                    .any(|body| body.contains(needle))
                    .then_some(())
            },
        )
        .await;
    }

    async fn captain_run_state(&self, mission_id: &str) -> Value {
        let (_, detail) = self.daemon.get(&format!("/v1/missions/{mission_id}")).await;
        detail["captain_run_state"].clone()
    }

    /// The first reply in the Captain's room that contains `needle`.
    async fn reply_with(&self, mission_id: &str, needle: &str) -> String {
        self.wait_for_reply(mission_id, None, needle).await;
        self.daemon
            .chat_bodies(mission_id, None)
            .await
            .into_iter()
            .find(|body| body.contains(needle))
            .expect("the reply that was waited for")
    }

    async fn wait_for_captain_idle(&self, mission_id: &str) {
        let deadline = std::time::Instant::now() + TURN_TIMEOUT;
        loop {
            let (_, detail) = self.daemon.get(&format!("/v1/missions/{mission_id}")).await;
            let state = &detail["captain_run_state"];
            if state["phase"] == "idle" && state["queued_turns"] == 0 {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the Captain did not become idle: {state}\nchat: {:#?}",
                self.daemon.chat_bodies(mission_id, None).await
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn env_value<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// Whether a process still runs. One that has ended and only waits to be collected does not count.
// why: `ps` and not `/proc`, which macOS does not have
fn pid_alive(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .is_ok_and(|ps| {
            let state = String::from_utf8_lossy(&ps.stdout);
            let state = state.trim();
            !state.is_empty() && !state.contains('Z')
        })
}

#[tokio::test]
async fn a_captain_turn_runs_in_the_vm_and_its_files_come_home() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();
    assert_eq!(mission["sandbox_profile_id"], profile_id.as_str());

    // What is in the workspace before the turn: a file the agent reads, and a link that points out of the workspace.
    let shared = rig.daemon.shared_dir(&mission_id);
    std::fs::create_dir_all(shared.join("notes")).expect("notes dir");
    std::fs::write(shared.join("notes/input.txt"), "read me in the VM\n").expect("input");
    std::os::unix::fs::symlink(&rig.outside, shared.join("out")).expect("symlink");
    std::fs::write(rig.outside.join("host-only.txt"), "never leaves the host").expect("outside");

    rig.daemon
        .send_chat(&mission_id, None, "Please do the work")
        .await;
    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(&mission_id).await;

    // The provider CLI ran in the guest, in the guest workspace, and never on the host.
    assert_eq!(
        rig.host_calls(),
        0,
        "the host CLI must not run for a sandboxed Captain"
    );
    let calls = rig.guest_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("Please do the work"), "{calls:?}");
    let host_shared = shared.display().to_string();
    assert!(
        !calls[0].contains(&host_shared),
        "host folders are rewritten to guest folders in the command: {}",
        calls[0]
    );
    let cwd = std::fs::read_to_string(rig.guest_log.join("cwd.txt")).expect("cwd");
    assert_eq!(cwd.trim(), rig.guest_workspace.display().to_string());

    // Its environment holds guest paths, the callback address with the scoped token, and the seat's explicit credential only.
    let env = rig.guest_env();
    let guest_ws = rig.guest_workspace.display().to_string();
    assert_eq!(env_value(&env, "HELMROOM_SANDBOX"), Some("rackbay"));
    assert_eq!(
        env_value(&env, "HELMROOM_SHARED_DIR"),
        Some(guest_ws.as_str())
    );
    assert_eq!(
        env_value(&env, "HELMROOM_SKILLS_DIR"),
        Some(format!("{}/skills", rig.guest_state.display()).as_str())
    );
    assert_eq!(
        env_value(&env, "HELMROOM_URL"),
        Some("https://helmroom.example.test")
    );
    assert_eq!(
        env_value(&env, "HELMROOM_MISSION_ID"),
        Some(mission_id.as_str())
    );
    assert!(env_value(&env, "HELMROOM_TOKEN").is_some_and(|token| !token.is_empty()));
    assert_eq!(env_value(&env, "CLAUDE_CODE_OAUTH_TOKEN"), Some(SEAT_TOKEN));
    assert_eq!(env_value(&env, "HELMROOM_ACCOUNT_CLI"), Some("claude"));
    for host_only in [
        "CLAUDE_CONFIG_DIR",
        "HOME",
        "SSH_AUTH_SOCK",
        "HELMROOM_BIN",
        "USER",
    ] {
        assert_eq!(
            env_value(&env, host_only),
            None,
            "{host_only} reached the guest"
        );
    }
    let data_dir = rig.daemon.data_dir().display().to_string();
    for (key, value) in &env {
        if key == "PATH" || key == "PWD" || key == "OLDPWD" {
            continue;
        }
        assert!(
            !value.contains(&host_shared) && !value.contains(&self::daemon_url(&rig)),
            "{key} carries a host address or folder into the guest: {value}"
        );
        assert!(
            !value.contains(&data_dir)
                || value.starts_with(&rig.guest_state.display().to_string())
                || value.starts_with(&guest_ws),
            "{key} carries a host folder into the guest: {value}"
        );
    }
    assert!(
        !rig.rack.server.requests().iter().any(|request| {
            String::from_utf8_lossy(&request.body).contains("sk-ant-oat01-turn")
                || request.path.contains(".ssh")
                || request.path.contains(".claude")
        }),
        "nothing from the host's own login state is sent to the provider"
    );

    // Files went in before the turn and came back after it.
    let seen = std::fs::read_to_string(rig.guest_log.join("seen-input.txt")).expect("seen input");
    assert_eq!(seen, "read me in the VM\n");
    assert_eq!(
        std::fs::read_to_string(shared.join("artifact.txt")).expect("artifact came home"),
        "made in the VM\n"
    );

    // What must not cross: a write through the host's outward link, a guest symlink, build output, and files outside the workspace.
    assert!(
        !rig.outside.join("pwned.txt").exists(),
        "a file from the guest was written through a symlink out of the workspace"
    );
    assert!(
        std::fs::symlink_metadata(shared.join("out"))
            .expect("link kept")
            .file_type()
            .is_symlink()
    );
    assert!(
        !shared.join("leak-link").exists(),
        "a guest symlink was copied to the host"
    );
    assert!(
        !shared.join("node_modules").exists(),
        "dependency folders are not copied back"
    );
    assert!(
        !rig.guest_workspace.join("out/host-only.txt").exists(),
        "a file behind a host symlink was copied into the guest"
    );

    // One VM serves the Captain, and it is listed with its state.
    let instances = rig.daemon.instances(&mission_id).await;
    assert_eq!(instances.len(), 1, "{instances:?}");
    assert_eq!(instances[0]["state"], "running");
    assert_eq!(instances[0]["worker_id"], Value::Null);
    assert_eq!(instances[0]["profile_id"], profile_id.as_str());
    let vm_id = instances[0]["provider_vm_id"]
        .as_str()
        .expect("vm id")
        .to_string();
    assert_eq!(rig.rack.vm_ids(), vec![vm_id.clone()]);

    // A second turn reuses the VM and sends only what changed.
    std::fs::write(shared.join("notes/input.txt"), "second version\n").expect("rewrite input");
    rig.rack.server.clear();
    rig.daemon.send_chat(&mission_id, None, "Once more").await;
    wait_for("the second turn", TURN_TIMEOUT, || async {
        (rig.guest_calls().len() == 2).then_some(())
    })
    .await;
    rig.wait_for_captain_idle(&mission_id).await;
    assert_eq!(
        rig.rack.vm_ids(),
        vec![vm_id.clone()],
        "the second turn reused the VM"
    );
    let seen = std::fs::read_to_string(rig.guest_log.join("seen-input.txt")).expect("seen input");
    assert_eq!(seen, "second version\n");
    let uploads: Vec<String> = rig
        .rack
        .server
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/files"))
        .map(|request| request.json())
        .filter(|body| body["op"] == "write")
        .filter_map(|body| body["path"].as_str().map(str::to_string))
        .collect();
    assert!(
        uploads.iter().any(|path| path.ends_with("notes/input.txt")),
        "{uploads:?}"
    );
    assert!(
        !uploads.iter().any(|path| path.ends_with("artifact.txt")),
        "an unchanged file was uploaded again: {uploads:?}"
    );

    // Deleting the Captain destroys its VM.
    let (status, body) = rig
        .daemon
        .call(
            reqwest::Method::DELETE,
            &format!("/v1/missions/{mission_id}"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(rig.rack.vm_ids().is_empty(), "the VM outlived its Captain");
    assert_eq!(rig.rack.state.lock().destroyed, vec![vm_id]);
    assert_eq!(rig.host_calls(), 0);
}

fn daemon_url(rig: &Rig) -> String {
    rig.daemon.url.clone()
}

#[tokio::test]
async fn stopping_a_turn_stops_the_command_in_the_vm_and_keeps_its_files() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig
        .daemon
        .create_mission("Stoppable", Some(&profile_id))
        .await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();

    // why: a flag file and not a word in the prompt, because the next turn's prompt can quote this one
    std::fs::write(rig.guest_log.join("hang-next"), "").expect("hang flag");
    rig.daemon
        .send_chat(&mission_id, None, "Start something long")
        .await;
    let pids = wait_for("the command to hang in the guest", TURN_TIMEOUT, || async {
        std::fs::read_to_string(rig.guest_log.join("hang.pids"))
            .ok()
            .filter(|text| text.split_whitespace().count() == 2)
    })
    .await;
    let pids: Vec<String> = pids.split_whitespace().map(str::to_string).collect();
    assert!(
        pids.iter().all(|pid| pid_alive(pid)),
        "the guest command is running: {pids:?}"
    );

    let started = std::time::Instant::now();
    let (status, body) = rig
        .daemon
        .post(
            &format!("/v1/missions/{mission_id}/cancel-turn"),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for(
        "the guest command and its child to be gone",
        Duration::from_secs(20),
        || async { pids.iter().all(|pid| !pid_alive(pid)).then_some(()) },
    )
    .await;
    rig.wait_for_captain_idle(&mission_id).await;
    assert!(
        started.elapsed() < Duration::from_secs(25),
        "stopping took {:?}",
        started.elapsed()
    );

    // What the agent had written before it was stopped is not lost.
    let shared = rig.daemon.shared_dir(&mission_id);
    wait_for(
        "the half-done file to come home",
        Duration::from_secs(10),
        || async { shared.join("half-done.txt").exists().then_some(()) },
    )
    .await;
    assert_eq!(rig.host_calls(), 0);

    // The Captain is usable again, in the same VM.
    rig.daemon.send_chat(&mission_id, None, "Carry on").await;
    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(rig.rack.vm_ids().len(), 1);
}

#[tokio::test]
async fn each_crewmate_gets_a_fork_that_is_destroyed_with_it() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack per agent", "isolated_per_agent").await;
    let mission = rig.daemon.create_mission("Forker", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();

    rig.daemon
        .send_chat(&mission_id, None, "Warm up the Captain's VM")
        .await;
    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(&mission_id).await;
    let captain_instances = rig.daemon.instances(&mission_id).await;
    assert_eq!(captain_instances.len(), 1);
    let captain_instance = captain_instances[0]["id"].as_str().expect("id").to_string();
    let captain_vm = captain_instances[0]["provider_vm_id"]
        .as_str()
        .expect("vm")
        .to_string();

    // A crewmate spawned by the Captain itself inherits the sandbox and starts from a copy of the Captain's VM.
    let captain_token = rig.daemon.mint(&mission_id, None).await;
    let (status, spawned) = rig
        .daemon
        .call(
            reqwest::Method::POST,
            "/v1/workers",
            Some(&captain_token),
            Some(&json!({
                "mission_id": mission_id,
                "name": "Scout",
                "title": "Scout",
                "prompt": "Look around",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{spawned}");
    let worker_id = spawned["worker"]["id"]
        .as_str()
        .or_else(|| spawned["id"].as_str())
        .expect("worker id")
        .to_string();

    let shared = rig.daemon.shared_dir(&mission_id);
    wait_for("the crewmate's file to come home", TURN_TIMEOUT, || async {
        shared
            .join(format!("from-{worker_id}.txt"))
            .exists()
            .then_some(())
    })
    .await;
    let instances = wait_for("the crewmate's own sandbox", TURN_TIMEOUT, || async {
        let instances = rig.daemon.instances(&mission_id).await;
        (instances.len() == 2).then_some(instances)
    })
    .await;
    let own = instances
        .iter()
        .find(|instance| instance["worker_id"] == worker_id.as_str())
        .expect("an instance owned by the crewmate");
    assert_eq!(own["forked_from"], captain_instance.as_str());
    assert_eq!(own["detached"], false);
    let worker_vm = own["provider_vm_id"].as_str().expect("vm").to_string();
    assert_ne!(worker_vm, captain_vm);
    let fork_calls: Vec<Value> = rig
        .rack
        .state
        .lock()
        .created_with
        .iter()
        .filter(|body| body.get("fork_of").is_some())
        .cloned()
        .collect();
    assert_eq!(fork_calls.len(), 1, "{fork_calls:?}");
    assert_eq!(fork_calls[0]["fork_of"], captain_vm.as_str());
    assert_eq!(rig.host_calls(), 0);

    // The crewmate may manage its own VM and not the Captain's.
    let worker_token = rig.daemon.mint(&mission_id, Some(&worker_id)).await;
    let own_id = own["id"].as_str().expect("id");
    let (status, paused) = rig
        .daemon
        .call(
            reqwest::Method::POST,
            &format!("/v1/sandboxes/instances/{own_id}/pause"),
            Some(&worker_token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["state"], "paused");
    assert_eq!(rig.rack.vm_state(&worker_vm).as_deref(), Some("paused"));
    let (status, _) = rig
        .daemon
        .call(
            reqwest::Method::POST,
            &format!("/v1/sandboxes/instances/{captain_instance}/destroy"),
            Some(&worker_token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A manual fork is a copy nobody runs in; it is listed as such.
    let (status, copy) = rig
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{captain_instance}/fork"),
            &json!({ "name": "experiment" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
    assert_eq!(copy["detached"], true);
    assert_eq!(copy["forked_from"], captain_instance.as_str());
    assert_eq!(rig.rack.vm_ids().len(), 3);

    // Destroying the crewmate destroys its VM and leaves the others.
    let (status, body) = rig
        .daemon
        .call(
            reqwest::Method::DELETE,
            &format!("/v1/workers/{worker_id}"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(rig.rack.state.lock().destroyed, vec![worker_vm.clone()]);
    assert_eq!(rig.rack.vm_ids().len(), 2);
    assert!(rig.rack.vm_ids().contains(&captain_vm));

    // Archiving the Captain destroys everything that is left, the manual copy included.
    let (status, body) = rig
        .daemon
        .post(&format!("/v1/missions/{mission_id}/archive"), &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        rig.rack.vm_ids().is_empty(),
        "VMs outlived an archived Captain"
    );
    assert!(rig.daemon.instances(&mission_id).await.is_empty());
}

#[tokio::test]
async fn a_turn_never_falls_back_to_the_host() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let boxed = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let boxed_id = boxed["id"].as_str().expect("mission id").to_string();
    let plain = rig.daemon.create_mission("Plain", None).await;
    let plain_id = plain["id"].as_str().expect("mission id").to_string();

    // A Captain without a sandbox still runs on the host, exactly as before, while profiles exist.
    rig.daemon
        .send_chat(&plain_id, None, "Hello from the host")
        .await;
    rig.wait_for_reply(&plain_id, None, "REPLY_FROM_THE_HOST")
        .await;
    assert_eq!(rig.host_calls(), 1);
    assert!(rig.guest_calls().is_empty());
    assert!(
        rig.rack.vm_ids().is_empty(),
        "a host turn touched the sandbox provider"
    );

    // The provider refuses to create a VM: the turn fails and says why.
    rig.rack.state.lock().fail_create = Some("no capacity left on this rack".to_string());
    rig.daemon.send_chat(&boxed_id, None, "Try to start").await;
    rig.wait_for_reply(&boxed_id, None, "no capacity left on this rack")
        .await;
    assert_eq!(
        rig.host_calls(),
        1,
        "a failed sandbox start ran the turn on the host"
    );
    assert!(rig.guest_calls().is_empty());
    rig.rack.state.lock().fail_create = None;

    // The profile is switched off: the turn is refused before anything starts.
    let (status, _) = rig
        .daemon
        .patch(
            &format!("/v1/sandboxes/profiles/{profile_id}"),
            &json!({ "enabled": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    rig.daemon.send_chat(&boxed_id, None, "Try again").await;
    rig.wait_for_reply(&boxed_id, None, "is disabled").await;
    assert_eq!(
        rig.host_calls(),
        1,
        "a disabled profile ran the turn on the host"
    );
    assert!(rig.guest_calls().is_empty());
    assert!(rig.rack.vm_ids().is_empty());

    // Switched back on, the same Captain runs in a VM.
    let (status, _) = rig
        .daemon
        .patch(
            &format!("/v1/sandboxes/profiles/{profile_id}"),
            &json!({ "enabled": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    rig.daemon.send_chat(&boxed_id, None, "Now it works").await;
    rig.wait_for_reply(&boxed_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(rig.host_calls(), 1);
    assert_eq!(rig.guest_calls().len(), 1);
    assert_eq!(rig.rack.vm_ids().len(), 1);
}

/// What a room is told about a sandboxed turn, in the order it was told: the phase, the detail, and the sandbox stage.
fn stage_notes(
    events: &mut tokio::sync::broadcast::Receiver<helmroom_core::types::Event>,
    mission_id: &str,
) -> (Vec<(String, String, String)>, Vec<String>) {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut states = Vec::new();
    let mut kinds = Vec::new();
    loop {
        let event = match events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        };
        if event.mission_id.as_ref().map(|id| id.as_str()) != Some(mission_id) {
            continue;
        }
        kinds.push(event.kind.clone());
        if let Some(status) = event.run_status.filter(|_| event.kind == "agent.state") {
            let stage = status.sandbox.map(|note| note.stage).unwrap_or_default();
            states.push((status.phase, status.detail, stage));
        }
    }
    (states, kinds)
}

#[tokio::test]
async fn a_sandboxed_turn_says_where_it_is_while_it_runs() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();
    let shared = rig.daemon.shared_dir(&mission_id);
    std::fs::create_dir_all(shared.join("notes")).expect("notes dir");
    std::fs::write(shared.join("notes/input.txt"), "copied before the turn\n").expect("input");
    // why: a slow start and a slow first copy keep each stage up long enough to be seen, as a real provider does
    rig.rack.state.lock().slow_ms = 700;
    let mut events = rig.daemon.state.supervisor.subscribe_events();

    rig.daemon.send_chat(&mission_id, None, "Do the work").await;
    // The room's own state says so while the VM is still being started, not only once the turn is over.
    let starting = wait_for(
        "the room to say the VM is starting",
        TURN_TIMEOUT,
        || async {
            let state = rig.captain_run_state(&mission_id).await;
            (state["sandbox"]["stage"] == "starting_vm").then_some(state)
        },
    )
    .await;
    assert_eq!(starting["phase"], "starting");
    assert_eq!(starting["sandbox"]["provider"], "Rackbay");
    assert!(
        starting["detail"]
            .as_str()
            .is_some_and(|detail| detail.starts_with("Starting VM in Rackbay")),
        "{starting}"
    );
    assert!(
        rig.guest_calls().is_empty(),
        "the stage was reported before the agent ran"
    );

    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(&mission_id).await;
    let (states, kinds) = stage_notes(&mut events, &mission_id);
    let first = |stage: &str, detail: &str| {
        states
            .iter()
            .position(|(_, said, at)| at == stage && said.starts_with(detail))
            .unwrap_or_else(|| panic!("no {stage:?} status saying {detail:?} in {states:#?}"))
    };
    let starting_at = first("starting_vm", "Starting VM in Rackbay");
    let copying_at = first("copying", "Copying workspace");
    let running_at = first("running", "Running Boxed in Rackbay");
    assert!(
        starting_at < copying_at && copying_at < running_at,
        "{states:#?}"
    );
    assert_eq!(states[starting_at].0, "starting");
    assert_eq!(states[copying_at].0, "starting");
    assert_eq!(states[running_at].0, "thinking");
    // Every status of the busy turn says it runs in the VM, and the idle one after it says nothing about one.
    for (phase, detail, stage) in &states[running_at..] {
        if phase == "idle" {
            assert_eq!(stage, "", "an idle room still names a stage: {detail}");
        } else {
            assert_eq!(stage, "running", "{phase}: {detail}");
        }
    }
    let last = states.last().expect("a last status");
    assert_eq!((last.0.as_str(), last.2.as_str()), ("idle", ""), "{last:?}");
    assert!(
        !states
            .iter()
            .any(|(_, detail, _)| detail.starts_with("Starting in sandbox")),
        "{states:#?}"
    );

    // The VM row reaches the console while the turn is still running, so the room's pill has something to show.
    let created_at = kinds
        .iter()
        .position(|kind| kind == "sandbox.instance.created")
        .unwrap_or_else(|| panic!("the new VM was never announced: {kinds:?}"));
    let done_at = kinds
        .iter()
        .rposition(|kind| kind == "agent.state")
        .expect("a last status");
    let running_event_at = kinds
        .iter()
        .enumerate()
        .filter(|(_, kind)| *kind == "agent.state")
        .nth(running_at)
        .map(|(index, _)| index)
        .expect("the running status among the events");
    assert!(
        created_at < done_at && created_at < running_event_at,
        "the VM was announced only after the turn: {kinds:?}"
    );
    let idle = rig.captain_run_state(&mission_id).await;
    assert!(idle.get("sandbox").is_none(), "{idle}");
}

#[tokio::test]
async fn a_vm_that_cannot_start_is_said_plainly_and_the_agent_is_not_blamed() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();

    // The provider is down behind its proxy: the room says that, in words.
    rig.rack.state.lock().create_reply = Some((
        502,
        "text/html".to_string(),
        BAD_GATEWAY_PAGE.as_bytes().to_vec(),
    ));
    rig.daemon
        .send_chat(&mission_id, None, "Try to start")
        .await;
    let outage = rig.reply_with(&mission_id, "could not start").await;
    assert_eq!(
        outage,
        "Rackbay could not start Boxed's VM (temporarily unavailable, HTTP 502).\n\nSuggested fix: Try again in a moment. If it keeps failing, check Rackbay's status page. Nothing ran on this machine instead."
    );
    let state = wait_for(
        "the failed start in the room's state",
        TURN_TIMEOUT,
        || async {
            let state = rig.captain_run_state(&mission_id).await;
            (state["phase"] == "error").then_some(state)
        },
    )
    .await;
    assert_eq!(state["sandbox"]["stage"], "failed", "{state}");
    assert_eq!(state["sandbox"]["provider"], "Rackbay");
    assert_eq!(
        state["sandbox"]["detail"],
        "Rackbay: temporarily unavailable, HTTP 502"
    );
    assert!(
        state["detail"]
            .as_str()
            .is_some_and(|detail| detail.starts_with("Rackbay could not start Boxed's VM")),
        "{state}"
    );

    // The key is refused: the room says that, and never repeats what the provider echoed.
    rig.rack.state.lock().create_reply = Some((
        401,
        "application/json".to_string(),
        json!({ "error": { "code": "E_UNAUTHORIZED", "message": format!("rejected credential Bearer {FAKE_TOKEN}") } })
            .to_string()
            .into_bytes(),
    ));
    rig.daemon
        .send_chat(&mission_id, None, "Try once more")
        .await;
    let refused = rig.reply_with(&mission_id, "credential rejected").await;
    assert_eq!(
        refused,
        "Rackbay could not start Boxed's VM (credential rejected, HTTP 401).\n\nSuggested fix: Check the Rackbay credential on the profile in Settings -> Sandboxes, then send your message again. Nothing ran on this machine instead."
    );

    // Neither failure reads like the agent's CLI crashed, and neither shows what came over the wire.
    for body in rig.daemon.chat_bodies(&mission_id, None).await {
        let lower = body.to_ascii_lowercase();
        for never in [
            "exit code",
            "returned an error",
            "claude (",
            "<html",
            "<title",
            "<center",
            "nginx",
            "{\"",
            "reconnect this seat",
        ] {
            assert!(!lower.contains(never), "the chat shows {never:?}: {body}");
        }
        assert!(!body.contains(FAKE_TOKEN), "the chat shows the credential");
    }
    assert_eq!(rig.host_calls(), 0, "a failed start ran the turn here");
    assert!(rig.guest_calls().is_empty());
    assert!(rig.daemon.instances(&mission_id).await.is_empty());

    // Once the provider is back, the same Captain runs in a VM and the failure is no longer shown.
    rig.rack.state.lock().create_reply = None;
    rig.daemon
        .send_chat(&mission_id, None, "Now it works")
        .await;
    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(&mission_id).await;
    let idle = rig.captain_run_state(&mission_id).await;
    assert!(idle.get("sandbox").is_none(), "{idle}");
    assert_eq!(rig.guest_calls().len(), 1);
    assert_eq!(rig.host_calls(), 0);
}

#[tokio::test]
async fn a_seat_signed_in_on_this_machine_only_is_explained_inside_a_vm() {
    let rig = rig_with(GUEST_CLI_SIGNED_OUT, "").await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();

    rig.daemon
        .send_chat(&mission_id, None, "Please sign in")
        .await;
    let reply = rig
        .reply_with(&mission_id, "signed in on this machine only")
        .await;
    assert_eq!(
        reply,
        "Claude could not sign in inside Rackbay.\nInvalid API key · Please run /login\n\nSuggested fix: This Claude account is signed in on this machine only, so it cannot be used inside Rackbay. Add a transferable token account or run this agent on this machine. To copy this machine's CLI login into the VMs of the sandbox profile \"Rack\" instead, turn on \"Sync local CLI logins into VMs\" for it in Settings -> Sandboxes."
    );
    // why: the seat works on this machine, so sending someone to reconnect it would send them in a circle
    for body in rig.daemon.chat_bodies(&mission_id, None).await {
        assert!(!body.contains("Reconnect this seat"), "{body}");
        assert!(!body.contains("missing or expired"), "{body}");
    }
    assert!(
        !rig.guest_calls().is_empty(),
        "the provider CLI did run in the VM"
    );
    assert_eq!(rig.host_calls(), 0, "the turn moved onto this machine");
    // The VM itself started, so this is not shown as a VM that failed to start.
    let state = wait_for(
        "the failed turn in the room's state",
        TURN_TIMEOUT,
        || async {
            let state = rig.captain_run_state(&mission_id).await;
            (state["phase"] == "error").then_some(state)
        },
    )
    .await;
    assert!(state.get("sandbox").is_none(), "{state}");
}

#[tokio::test]
async fn a_copy_keeps_its_name_and_a_port_never_replaces_the_vm_address() {
    let rig = rig().await;
    let profile_id = rig.profile("Rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Boxed", Some(&profile_id)).await;
    let mission_id = mission["id"].as_str().expect("mission id").to_string();
    rig.daemon.send_chat(&mission_id, None, "Warm up").await;
    rig.wait_for_reply(&mission_id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(&mission_id).await;
    let instances = rig.daemon.instances(&mission_id).await;
    let instance_id = instances[0]["id"].as_str().expect("id").to_string();
    let vm_id = instances[0]["provider_vm_id"]
        .as_str()
        .expect("vm")
        .to_string();

    // A provider that names copies itself does not rename the copy someone named.
    rig.rack.state.lock().fork_ignores_name = true;
    let (status, copy) = rig
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/fork"),
            &json!({ "name": "Try-New-Schema" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{copy}");
    assert_eq!(copy["provider_vm_name"], "try-new-schema");
    let copy_id = copy["id"].as_str().expect("copy id").to_string();
    let copy_vm = copy["provider_vm_id"]
        .as_str()
        .expect("copy vm")
        .to_string();
    assert_eq!(
        rig.rack.state.lock().vms[&copy_vm]["name"],
        format!("copy-of-{vm_id}"),
        "the rack named the copy its own way"
    );
    let asked = rig
        .rack
        .state
        .lock()
        .created_with
        .iter()
        .filter_map(|body| body.get("body"))
        .filter_map(|body| body["name"].as_str().map(str::to_string))
        .next_back();
    assert_eq!(
        asked.as_deref(),
        Some("try-new-schema"),
        "the provider is still asked for the name"
    );
    // The name is still there after everything that reads the VM back from the provider.
    for action in ["pause", "resume"] {
        let (status, after) = rig
            .daemon
            .post(
                &format!("/v1/sandboxes/instances/{copy_id}/{action}"),
                &json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{action}: {after}");
        assert_eq!(
            after["provider_vm_name"], "try-new-schema",
            "after {action}"
        );
    }
    let listed = rig.daemon.instances(&mission_id).await;
    let listed_copy = listed
        .iter()
        .find(|instance| instance["id"] == copy_id.as_str())
        .expect("the copy is listed");
    assert_eq!(listed_copy["provider_vm_name"], "try-new-schema");
    // A copy nobody named takes whatever the provider called it.
    let (status, unnamed) = rig
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/fork"),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{unnamed}");
    assert_eq!(unnamed["provider_vm_name"], format!("copy-of-{vm_id}"));

    // The VM has an address of its own. Opening ports gives each port an address and leaves that one alone.
    let primary = "https://vm-0001.rack.example.test/";
    let id = helmroom_core::sandbox::SandboxInstanceId::parse(&instance_id).expect("instance id");
    rig.daemon
        .state
        .store
        .update_sandbox_instance(
            &helmroom_core::types::WorkspaceId::default_workspace(),
            &id,
            &helmroom_store::SandboxInstanceUpdate {
                preview_url: Some(Some(primary.to_string())),
                ..helmroom_store::SandboxInstanceUpdate::default()
            },
        )
        .expect("set the VM address");
    let mut port_urls = Vec::new();
    for port in [3000, 8080] {
        let (status, exposed) = rig
            .daemon
            .post(
                &format!("/v1/sandboxes/instances/{instance_id}/expose-port"),
                &json!({ "port": port, "public": false }),
            )
            .await;
        assert!(status.is_success(), "expose {port}: {status} {exposed}");
        assert_eq!(exposed["port"], port);
        let url = exposed["url"].as_str().expect("port url").to_string();
        assert!(url.ends_with(&format!("/preview/{vm_id}/{port}/")), "{url}");
        port_urls.push(url);
        let (status, after) = rig
            .daemon
            .get(&format!("/v1/sandboxes/instances/{instance_id}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{after}");
        assert_eq!(
            after["preview_url"], primary,
            "exposing port {port} replaced the VM's own address"
        );
    }
    assert_ne!(port_urls[0], port_urls[1]);
    let listed = rig.daemon.instances(&mission_id).await;
    let own = listed
        .iter()
        .find(|instance| instance["id"] == instance_id.as_str())
        .expect("the VM is listed");
    assert_eq!(own["preview_url"], primary);
}

#[tokio::test]
async fn policy_failover_reuses_the_successful_vm_then_allows_explicit_host_fallback() {
    let rig = rig().await;
    let down = fake_rackbay::start().await;
    down.state.lock().create_reply = Some((
        502,
        "text/html".into(),
        BAD_GATEWAY_PAGE.as_bytes().to_vec(),
    ));
    let first = rig
        .daemon
        .create_profile(&json!({
            "name": "Unavailable",
            "kind": "rackbay",
            "endpoint_url": down.url(),
            "secret_value": FAKE_TOKEN
        }))
        .await;
    let second = rig.profile("Ready rack", "shared_captain").await;
    let mission = rig.daemon.create_mission("Pool", None).await;
    let Some(mid) = mission["id"].as_str() else {
        panic!("missing mission")
    };
    let path = format!("/v1/missions/{mid}/sandbox-policy");
    let (status, saved) = rig
        .daemon
        .patch(
            &path,
            &json!({"mode":"on","profile_ids":[first["id"],second]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    rig.daemon.send_chat(mid, None, "try second").await;
    rig.wait_for_reply(mid, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(mid).await;
    assert_eq!(rig.daemon.instances(mid).await[0]["profile_id"], second);
    assert!(!rig.host_log.exists());
    down.state.lock().create_reply = None;
    rig.daemon
        .send_chat(mid, None, "reuse the existing VM")
        .await;
    wait_for("second call on the same VM", TURN_TIMEOUT, || async {
        (rig.guest_calls().len() == 2).then_some(())
    })
    .await;
    rig.wait_for_captain_idle(mid).await;
    assert!(down.vm_ids().is_empty());
    let (status, _) = rig
        .daemon
        .patch(
            &path,
            &json!({"profile_ids":[first["id"]],"fallback":"local","max_parallel":1}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    rig.daemon.send_chat(mid, None, "host fallback").await;
    rig.wait_for_reply(mid, None, "Ran on this machine because the only VM slot")
        .await;
    rig.wait_for_reply(mid, None, "REPLY_FROM_THE_HOST").await;
}

#[tokio::test]
async fn policy_balance_caps_reuse_queue_and_cancel() -> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::{MissionId, Principal, ProviderPlan, WorkerId, WorkspaceId};
    use helmroom_server::sandbox::{CancelToken, TurnStage, manager::TurnPlacement};
    let rig = rig().await;
    let d = &rig.daemon;
    let a = rig.profile("One", "isolated_per_agent").await;
    let b = rig.profile("Two", "isolated_per_agent").await;
    let mission = d.create_mission("Balanced", None).await;
    let Some(id) = mission["id"].as_str() else {
        panic!("missing mission")
    };
    let mid = MissionId::parse(id)?;
    let path = format!("/v1/missions/{id}/sandbox-policy");
    let (status, body) = d
        .patch(
            &path,
            &json!({"mode":"on","profile_ids":[a,b],"routing":"balance_load","max_parallel":1}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "test");
    let worker = |name: &str| {
        d.state
            .store
            .spawn_worker(&op, &mid, name, "Work", ProviderPlan::Claude)
            .map(|w| w.id)
    };
    let one = worker("Atlas")?;
    let two = worker("Nova")?;
    let manager = &d.state.sandboxes;
    let started = std::sync::atomic::AtomicBool::new(false);
    let stage = |s| {
        if matches!(s, TurnStage::Waiting(1, 1)) {
            started.store(true, std::sync::atomic::Ordering::Release);
        }
    };
    let Some(profile) = manager.resolve_for_turn(&ws, &mid, Some(&one))? else {
        panic!("missing profile")
    };
    let start = |worker: WorkerId, token: CancelToken| {
        let profile = profile.clone();
        let mid = &mid;
        let stage = &stage;
        async move {
            manager
                .begin_turn(profile, mid, Some(&worker), None, &[], &token, stage)
                .await
        }
    };
    let (first, second) = tokio::join!(
        start(one.clone(), CancelToken::new()),
        start(two.clone(), CancelToken::new())
    );
    let TurnPlacement::Remote(first) = first? else {
        panic!("unexpected local")
    };
    assert_eq!(first.profile.id.as_str(), a);
    assert!(matches!(second, Err(err) if err.message.contains("1 of 1")));
    assert!(
        manager
            .fork_instance(&op, &first.instance.id, None)
            .await
            .is_err()
    );
    assert!(matches!(
        start(one.clone(), CancelToken::new()).await?,
        TurnPlacement::Remote(_)
    ));
    assert_eq!(
        d.patch(&path, &json!({"fallback":"queue"})).await.0,
        StatusCode::OK
    );
    let token = CancelToken::new();
    let mut waiting = Box::pin(start(two.clone(), token.clone()));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut waiting)
            .await
            .is_err()
    );
    assert!(started.load(std::sync::atomic::Ordering::Acquire));
    token.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await?
            .is_err()
    );
    let mut waiting = Box::pin(start(two.clone(), CancelToken::new()));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut waiting)
            .await
            .is_err()
    );
    manager.pause_instance(&op, &first.instance.id).await?;
    let TurnPlacement::Remote(second) =
        tokio::time::timeout(Duration::from_secs(5), waiting).await??
    else {
        panic!("unexpected local")
    };
    assert_eq!(second.profile.id.as_str(), a);
    assert!(
        manager
            .resume_instance(&op, &first.instance.id)
            .await
            .is_err()
    );
    assert_eq!(
        d.patch(&path, &json!({"max_parallel":2})).await.0,
        StatusCode::OK
    );
    let TurnPlacement::Remote(next) = start(one, CancelToken::new()).await? else {
        panic!("unexpected local")
    };
    assert_eq!(next.profile.id.as_str(), b);
    Ok(())
}

#[tokio::test]
async fn policy_never_falls_back_for_credentials_or_disabled_profiles()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::{MissionId, WorkspaceId};
    use helmroom_server::sandbox::{CancelToken, manager::TurnPlacement};
    let rig = rig().await;
    let d = &rig.daemon;
    let a = rig.profile("Primary", "shared_captain").await;
    let b = rig.profile("Backup", "shared_captain").await;
    let mission = d.create_mission("Guarded", None).await;
    let Some(id) = mission["id"].as_str() else {
        panic!("missing mission")
    };
    let mid = MissionId::parse(id)?;
    let path = format!("/v1/missions/{id}/sandbox-policy");
    let (status, body) = d
        .patch(&path, &json!({"mode":"on","profile_ids":[a,b]}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ws = WorkspaceId::default_workspace();
    let manager = &d.state.sandboxes;
    let Some(profile) = manager.resolve_for_turn(&ws, &mid, None)? else {
        panic!("missing profile")
    };
    let cancel = CancelToken::new();
    let start = || manager.begin_turn(profile.clone(), &mid, None, None, &[], &cancel, &|_| {});
    rig.rack.state.lock().create_reply = Some((
        502,
        "text/html".into(),
        BAD_GATEWAY_PAGE.as_bytes().to_vec(),
    ));
    assert!(matches!(start().await,Err(err) if err.message.contains("Primary, Backup")));
    assert_eq!(
        d.patch(&path, &json!({"fallback":"local"})).await.0,
        StatusCode::OK
    );
    assert!(
        matches!(start().await?,TurnPlacement::Local(reason) if reason.contains("Primary, Backup"))
    );
    rig.rack.state.lock().create_reply =
        Some((401, "text/plain".into(), b"bad credential".to_vec()));
    assert!(start().await.is_err());
    for profile in [a, b] {
        assert_eq!(
            d.patch(
                &format!("/v1/sandboxes/profiles/{profile}"),
                &json!({"enabled":false})
            )
            .await
            .0,
            StatusCode::OK
        );
    }
    assert!(manager.resolve_for_turn(&ws, &mid, None).is_err());
    Ok(())
}

#[tokio::test]
async fn policy_live_room_reports_occupancy_and_wakes_after_pause() {
    let rig = rig().await;
    let d = &rig.daemon;
    let first = rig.profile("Original", "shared_captain").await;
    let second = rig.profile("Replacement", "shared_captain").await;
    let mission = d.create_mission("Queue", Some(&first)).await;
    let Some(id) = mission["id"].as_str() else {
        panic!("missing mission")
    };
    d.send_chat(id, None, "warm up").await;
    rig.wait_for_reply(id, None, "REPLY_FROM_INSIDE_THE_VM")
        .await;
    rig.wait_for_captain_idle(id).await;
    let rows = d.instances(id).await;
    let Some(vm) = rows[0]["id"].as_str() else {
        panic!("missing VM")
    };
    let path = format!("/v1/missions/{id}/sandbox-policy");
    assert_eq!(
        d.patch(
            &path,
            &json!({"mode":"on","profile_ids":[second],"max_parallel":1})
        )
        .await
        .0,
        StatusCode::OK
    );
    d.send_chat(id, None, "test limit").await;
    rig.wait_for_reply(id, None, "1 of 1 slots in use").await;
    assert_eq!(
        d.patch(&path, &json!({"fallback":"queue"})).await.0,
        StatusCode::OK
    );
    d.send_chat(id, None, "queued turn").await;
    wait_for("slot occupancy in the live room", TURN_TIMEOUT, || async {
        let state = rig.captain_run_state(id).await;
        (state["detail"] == "Waiting for a VM slot (1/1 in use)…").then_some(())
    })
    .await;
    assert_eq!(
        d.post(&format!("/v1/sandboxes/instances/{vm}/pause"), &json!({}))
            .await
            .0,
        StatusCode::OK
    );
    wait_for("queued turn to run", TURN_TIMEOUT, || async {
        (rig.guest_calls().len() == 2).then_some(())
    })
    .await;
    rig.wait_for_captain_idle(id).await;
    assert_eq!(rig.host_calls(), 0);
}
