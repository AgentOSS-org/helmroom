//! The Daytona and Fly Sprites drivers against stand-in providers: exact requests, state mapping, streaming commands in every wire format, files and refusals.
// why: neither provider can be called from a test run, so each stand-in speaks the provider's HTTP shapes and runs "guest" commands on this machine; guest paths are plain temp folders on the host
#![cfg(unix)]

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use helmroom_core::ErrorCode;
use helmroom_core::sandbox::{SandboxKind, SandboxState};
use helmroom_server::sandbox::daytona::DaytonaDriver;
use helmroom_server::sandbox::sprites::SpritesDriver;
use helmroom_server::sandbox::{
    CancelToken, CreateSpec, DriverContext, ExecSpec, SandboxDriver, exec_collect, sh_quote,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::support::{MockReply, MockServer, Recorded, ctx, mock_server_async, run};

const DAYTONA_KEY: &str = "dtn_key_fake_0123456789";
const SPRITES_TOKEN: &str = "spr_tok_fake_0123456789";
const SPRITES_2: &str = "2026-12-01";
const WHO: &str = "it's $HOME; `id`";

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn pairs(request: &Recorded) -> Vec<(String, String)> {
    url::form_urlencoded::parse(request.query.as_bytes())
        .into_owned()
        .collect()
}

fn all(request: &Recorded, key: &str) -> Vec<String> {
    pairs(request)
        .into_iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v)
        .collect()
}

fn one(request: &Recorded, key: &str) -> Option<String> {
    all(request, key).into_iter().next()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn line(value: &Value) -> (u64, Vec<u8>) {
    (0, format!("{value}\n").into_bytes())
}

fn spec(name: &str) -> CreateSpec {
    CreateSpec {
        name: name.to_string(),
        image: Some("ubuntu:24.04".to_string()),
        vcpu: Some(4),
        memory_mib: Some(7_000),
        disk_gib: Some(20),
        idle_pause_secs: Some(601),
        ttl_secs: Some(86_400),
        network_isolated: false,
        labels: vec![
            ("helmroom-mission".to_string(), "m-0b188170bb".to_string()),
            ("helmroom-profile".to_string(), "sbx-1".to_string()),
        ],
    }
}

fn bare(name: &str) -> CreateSpec {
    CreateSpec {
        name: name.to_string(),
        ..CreateSpec::default()
    }
}

/// Every byte value, so a transfer that mangles any of them shows.
fn binary(len: u32) -> Vec<u8> {
    (0..len).map(|i| i.to_le_bytes()[0]).collect()
}

fn guest_root(dir: &tempfile::TempDir) -> String {
    std::fs::canonicalize(dir.path())
        .expect("canonical")
        .display()
        .to_string()
}

/// What a "guest" command did.
struct Ran {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

/// Runs a guest command on this machine with nothing of the host's environment but `PATH`.
async fn run_local(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    stdin: Option<Vec<u8>>,
    limit: Option<Duration>,
) -> Ran {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn guest command");
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = pipe.write_all(&bytes).await;
            let _ = pipe.shutdown().await;
        });
    }
    let wait = child.wait_with_output();
    let output = match limit {
        Some(limit) => match tokio::time::timeout(limit, wait).await {
            Ok(output) => output,
            Err(_) => {
                return Ran {
                    code: -1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    timed_out: true,
                };
            }
        },
        None => wait.await,
    }
    .expect("guest command");
    Ran {
        code: output.status.code().unwrap_or(137),
        stdout: output.stdout,
        stderr: output.stderr,
        timed_out: false,
    }
}

fn object_pairs(value: &Value) -> Vec<(String, String)> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

const LONG_SCRIPT: &str = "i=0; while [ $i -lt 6000 ]; do printf 'row %05d %s xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' $i \"$WHO\"; i=$((i+1)); done; echo 'warn: done' >&2; pwd; exit 3";

/// A long command with an environment value, then a cancelled one and one that runs out of time.
// why: 300 KiB of output is several polling steps for every provider, so this proves nothing is lost or repeated between steps, and the marker file proves a cancel reaches the command inside the VM
async fn streams_cancels_and_times_out(driver: &dyn SandboxDriver, ctx: &DriverContext, vm: &str) {
    let guest = tempfile::tempdir().expect("guest dir");
    let cwd = guest_root(&guest);

    let mut long = ExecSpec::shell(LONG_SCRIPT).with_cwd(cwd.clone());
    long.env = vec![("WHO".to_string(), WHO.to_string())];
    let got = run(driver, ctx, vm, &long).await;
    assert_eq!(got.outcome.exit_code, 3);
    assert!(!got.outcome.canceled && !got.outcome.timed_out);
    let text = got.stdout_text();
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows.len(), 6001);
    for (i, row) in rows.iter().take(6000).enumerate() {
        assert_eq!(
            *row,
            format!("row {i:05} {WHO} xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
            "row {i} arrives once, in order, with its environment value untouched"
        );
    }
    assert_eq!(rows[6000], cwd);
    assert_eq!(got.stderr_text(), "warn: done\n");

    let nowhere = ExecSpec::shell("echo never").with_cwd(format!("{cwd}/missing"));
    let err = exec_collect(driver, ctx, vm, &nowhere, &CancelToken::new(), 1 << 20)
        .await
        .expect_err("missing working directory");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let marker = guest.path().join("kept-running");
    let slow = ExecSpec::shell(format!(
        "echo started; sleep 2; touch {}; sleep 60",
        sh_quote(&marker.display().to_string())
    ));
    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            cancel.cancel();
        })
    };
    let begun = std::time::Instant::now();
    let stopped = exec_collect(driver, ctx, vm, &slow, &cancel, 1 << 20)
        .await
        .expect("cancelled exec");
    stopper.await.expect("stopper");
    assert!(stopped.outcome.canceled);
    assert_eq!(stopped.outcome.exit_code, 130);
    assert_eq!(stopped.stdout_text(), "started\n");
    assert!(begun.elapsed() < Duration::from_secs(15));
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    assert!(
        !marker.exists(),
        "cancelling kills the command inside the VM instead of leaving it running"
    );

    let late = guest.path().join("ran-past-its-limit");
    let endless = ExecSpec::shell(format!(
        "echo begun; sleep 3; touch {}; sleep 60",
        sh_quote(&late.display().to_string())
    ))
    .with_timeout(Duration::from_millis(700));
    let begun = std::time::Instant::now();
    let cut = run(driver, ctx, vm, &endless).await;
    assert!(cut.outcome.timed_out && !cut.outcome.canceled);
    assert_eq!(cut.outcome.exit_code, 124);
    assert_eq!(cut.stdout_text(), "begun\n");
    assert!(begun.elapsed() < Duration::from_secs(15));
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    assert!(
        !late.exists(),
        "a command that ran out of time is stopped inside the VM"
    );
}

/// A command whose launch script is too long to travel as one program argument.
fn oversized() -> ExecSpec {
    let mut spec = ExecSpec::new([
        "sh".to_string(),
        "-c".to_string(),
        "printf '%s' \"$#:${#1}:${#2}:$T\"".to_string(),
        "sh".to_string(),
        "a".repeat(60_000),
        "b".repeat(60_000),
    ]);
    spec.env = vec![("T".to_string(), WHO.to_string())];
    spec
}

// ---------------------------------------------------------------------------------------------
// Daytona
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct DaytonaState {
    sandboxes: BTreeMap<String, Value>,
    next_id: u32,
    /// How many more reads of a sandbox answer `snapshotting`.
    snapshotting_reads: u32,
    /// Pausing answers 400, as for a sandbox class that cannot keep memory.
    pause_unsupported: bool,
    /// The toolbox has only the first upload call.
    legacy_toolbox: bool,
    /// What sandboxes report as their toolbox address: `None` is this stand-in, an empty text leaves the field out.
    advertise: Option<String>,
}

#[derive(Debug)]
struct FakeDaytona {
    server: MockServer,
    state: Arc<Mutex<DaytonaState>>,
}

impl FakeDaytona {
    fn api(&self) -> String {
        format!("{}/api", self.server.url)
    }

    fn ctx(&self) -> DriverContext {
        ctx(SandboxKind::Daytona, &self.api(), DAYTONA_KEY, &Value::Null)
    }

    fn set_state(&self, id: &str, state: &str) {
        self.state.lock().sandboxes.get_mut(id).expect("sandbox")["state"] = json!(state);
    }

    fn executes(&self, id: &str) -> Vec<Recorded> {
        self.server
            .calls("POST", &format!("/toolbox/{id}/process/execute"))
    }
}

fn daytona_error(status: u16, message: &str) -> MockReply {
    MockReply::json(
        status,
        &json!({ "statusCode": status, "message": message, "error": "Error" }),
    )
}

/// The one file of a multipart body, the way the toolbox reads its `file` field.
fn multipart_content(request: &Recorded) -> Option<Vec<u8>> {
    let boundary = request
        .header("content-type")?
        .strip_prefix("multipart/form-data; boundary=")?;
    let body = &request.body;
    let head_end = body.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&body[..head_end]).into_owned();
    let tail = format!("\r\n--{boundary}--\r\n");
    let end = body.len().checked_sub(tail.len())?;
    (head.starts_with(&format!("--{boundary}\r\n"))
        && head.contains("name=\"file\"")
        && body[end..] == *tail.as_bytes())
    .then(|| body[head_end..end].to_vec())
}

async fn daytona_execute(body: &Value) -> MockReply {
    let Some(command) = body["command"].as_str() else {
        return daytona_error(400, "command is required");
    };
    let env = object_pairs(&body["envs"]);
    // why: like the Daytona daemon, the command goes to a shell on its standard input, both output streams come back as one text, and a command without a limit gets ten seconds
    let limit = Duration::from_secs(body["timeout"].as_u64().unwrap_or(10));
    let ran = run_local(
        "sh",
        &["-c".to_string(), "exec sh 2>&1".to_string()],
        &env,
        Some(command.as_bytes().to_vec()),
        Some(limit),
    )
    .await;
    if ran.timed_out {
        return daytona_error(408, "command execution timeout");
    }
    MockReply::json(
        200,
        &json!({ "exitCode": ran.code, "result": String::from_utf8_lossy(&ran.stdout) }),
    )
}

async fn daytona_handle(state: Arc<Mutex<DaytonaState>>, request: Recorded) -> MockReply {
    let auth = request.header("authorization").unwrap_or_default();
    if auth != bearer(DAYTONA_KEY) {
        // why: a real provider may echo what it was sent, and that must never surface in an error
        return daytona_error(401, &format!("Invalid credentials: {auth}"));
    }
    let own = format!("http://{}", request.header("host").unwrap_or_default());
    let body = request.json();
    let parts: Vec<&str> = request.path.trim_matches('/').split('/').collect();
    let toolbox_address = |guard: &DaytonaState| -> Option<String> {
        match guard.advertise.as_deref() {
            None => Some(format!("{own}/toolbox")),
            Some("") => None,
            Some(other) => Some(other.to_string()),
        }
    };
    let record = |guard: &DaytonaState, id: &str| -> Option<Value> {
        let mut record = guard.sandboxes.get(id)?.clone();
        match toolbox_address(guard) {
            Some(address) => record["toolboxProxyUrl"] = json!(address),
            None => {
                record
                    .as_object_mut()
                    .expect("record")
                    .remove("toolboxProxyUrl");
            }
        }
        Some(record)
    };
    let missing = || daytona_error(404, "Sandbox not found");
    match (request.method.as_str(), parts.as_slice()) {
        ("GET", ["api", "api-keys", "current"]) => {
            MockReply::json(200, &json!({ "name": "helmroom", "permissions": [] }))
        }
        ("POST", ["api", "sandbox"]) => {
            let mut guard = state.lock();
            guard.next_id += 1;
            let id = format!("sb-{:04}", guard.next_id);
            let stored = json!({
                "id": id,
                "organizationId": "org-1",
                "name": body["name"].as_str().unwrap_or(&id),
                "state": "started",
                "desiredState": "started",
                "snapshot": body["snapshot"],
                "user": "daytona",
                "env": {},
                "labels": body["labels"],
                "public": body["public"].as_bool().unwrap_or(false),
                "networkBlockAll": body["networkBlockAll"].as_bool().unwrap_or(false),
                "target": "us",
                "cpu": body["cpu"].as_u64().unwrap_or(2),
                "gpu": 0,
                "memory": body["memory"].as_u64().unwrap_or(4),
                "disk": body["disk"].as_u64().unwrap_or(10),
                "kvm": false,
                "autoStopInterval": body["autoStopInterval"],
            });
            guard.sandboxes.insert(id.clone(), stored);
            // why: Daytona answers while the sandbox is still coming up
            let mut reply = record(&guard, &id).expect("new sandbox");
            reply["state"] = json!("creating");
            MockReply::json(200, &reply)
        }
        ("GET", ["api", "sandbox", id]) => {
            let mut guard = state.lock();
            let Some(mut found) = record(&guard, id) else {
                return missing();
            };
            if guard.snapshotting_reads > 0 {
                guard.snapshotting_reads -= 1;
                found["state"] = json!("snapshotting");
            }
            MockReply::json(200, &found)
        }
        ("DELETE", ["api", "sandbox", id]) => {
            let mut guard = state.lock();
            let Some(mut gone) = record(&guard, id) else {
                return missing();
            };
            guard.sandboxes.remove(*id);
            gone["state"] = json!("destroying");
            MockReply::json(200, &gone)
        }
        ("GET", ["api", "sandbox", id, "toolbox-proxy-url"]) => {
            if !state.lock().sandboxes.contains_key(*id) {
                return missing();
            }
            MockReply::json(200, &json!({ "url": format!("{own}/toolbox") }))
        }
        ("GET", ["api", "sandbox", id, "ports", port, "preview-url"]) => {
            if !state.lock().sandboxes.contains_key(*id) {
                return missing();
            }
            MockReply::json(
                200,
                &json!({
                    "sandboxId": id,
                    "url": format!("https://{port}-{id}.proxy.daytona.test"),
                    "token": "pv_tok_secret_preview"
                }),
            )
        }
        ("POST", ["api", "sandbox", id, "public", flag]) => {
            let mut guard = state.lock();
            let Some(stored) = guard.sandboxes.get_mut(*id) else {
                return missing();
            };
            stored["public"] = json!(*flag == "true");
            MockReply::json(200, &record(&guard, id).expect("sandbox"))
        }
        ("POST", ["api", "sandbox", id, action]) => {
            let mut guard = state.lock();
            if !guard.sandboxes.contains_key(*id) {
                return missing();
            }
            let next = match *action {
                "pause" if guard.pause_unsupported => {
                    return daytona_error(400, "Sandbox class does not support pausing");
                }
                "pause" => "paused",
                "stop" => "stopped",
                "start" => "started",
                "snapshot" => {
                    guard.snapshotting_reads = 2;
                    let mut reply = record(&guard, id).expect("sandbox");
                    reply["state"] = json!("snapshotting");
                    return MockReply::json(200, &reply);
                }
                "fork" => {
                    guard.next_id += 1;
                    let fork_id = format!("sb-{:04}", guard.next_id);
                    let mut fork = guard.sandboxes.get(*id).expect("sandbox").clone();
                    fork["id"] = json!(fork_id);
                    fork["name"] = json!(body["name"].as_str().unwrap_or(&fork_id));
                    fork["state"] = json!("started");
                    guard.sandboxes.insert(fork_id.clone(), fork);
                    return MockReply::json(200, &record(&guard, &fork_id).expect("fork"));
                }
                _ => return daytona_error(404, "Cannot POST"),
            };
            guard.sandboxes.get_mut(*id).expect("sandbox")["state"] = json!(next);
            MockReply::json(200, &record(&guard, id).expect("sandbox"))
        }
        ("POST", ["toolbox" | "alt-toolbox", _, "process", "execute"]) => {
            daytona_execute(&body).await
        }
        ("POST", ["toolbox" | "alt-toolbox", _, "files", "upload-v2"]) => {
            if state.lock().legacy_toolbox {
                return MockReply::bytes(404, "text/plain", b"404 page not found".to_vec());
            }
            let (Some(path), Some(content)) = (one(&request, "path"), multipart_content(&request))
            else {
                return daytona_error(400, "path and file are required");
            };
            if let Some(parent) = std::path::Path::new(&path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&path, content) {
                Ok(()) => {
                    MockReply::json(200, &json!({ "name": "f", "path": path, "type": "file" }))
                }
                Err(err) => daytona_error(400, &err.to_string()),
            }
        }
        ("POST", ["toolbox" | "alt-toolbox", _, "files", "upload"]) => {
            let (Some(path), Some(content)) = (one(&request, "path"), multipart_content(&request))
            else {
                return daytona_error(400, "path and file are required");
            };
            // why: the first upload call does not create the folders above the file
            match std::fs::write(&path, content) {
                Ok(()) => MockReply::empty(200),
                Err(err) => daytona_error(400, &err.to_string()),
            }
        }
        ("POST", ["toolbox" | "alt-toolbox", _, "files", "folder"]) => {
            match one(&request, "path").map(std::fs::create_dir_all) {
                Some(Ok(())) => MockReply::empty(201),
                _ => daytona_error(400, "path is required"),
            }
        }
        ("GET", ["toolbox" | "alt-toolbox", _, "files", "download"]) => {
            match one(&request, "path").map(std::fs::read) {
                Some(Ok(bytes)) => MockReply::bytes(200, "application/octet-stream", bytes),
                Some(Err(_)) => daytona_error(404, "no such file or directory"),
                None => daytona_error(400, "path is required"),
            }
        }
        _ => daytona_error(404, "Cannot find route"),
    }
}

async fn fake_daytona() -> FakeDaytona {
    let state: Arc<Mutex<DaytonaState>> = Arc::default();
    let shared = Arc::clone(&state);
    let server =
        mock_server_async(move |request| daytona_handle(Arc::clone(&shared), request)).await;
    FakeDaytona { server, state }
}

#[tokio::test]
async fn daytona_requests_match_the_api_field_for_field() {
    let fake = fake_daytona().await;
    let driver = DaytonaDriver::new();
    let ctx = fake.ctx();

    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    assert_eq!(
        fake.server
            .only("GET", "/api/api-keys/current")
            .header("authorization"),
        Some(bearer(DAYTONA_KEY).as_str())
    );

    let mut closed = spec("hr-nova-cap");
    closed.network_isolated = true;
    let vm = driver.create(&ctx, &closed).await.expect("create");
    assert_eq!(vm.vm_id, "sb-0001");
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(
        vm.state,
        SandboxState::Starting,
        "create returns while the sandbox is still coming up"
    );
    assert_eq!(
        (vm.vcpu, vm.memory_mib, vm.disk_gib),
        (Some(4), Some(7 * 1024), Some(20))
    );
    let create = fake.server.only("POST", "/api/sandbox");
    assert_eq!(
        create.header("authorization"),
        Some(bearer(DAYTONA_KEY).as_str())
    );
    assert_eq!(
        create.json(),
        json!({
            "name": "hr-nova-cap",
            "snapshot": "ubuntu:24.04",
            "cpu": 4,
            "memory": 7,
            "disk": 20,
            "autoStopInterval": 11,
            "ttlMinutes": 1440,
            "networkBlockAll": true,
            "labels": { "helmroom-mission": "m-0b188170bb", "helmroom-profile": "sbx-1" },
            "public": false
        }),
        "MiB round up to GiB and seconds up to minutes"
    );
    fake.server.clear();
    let small = driver.create(&ctx, &bare("hr-min")).await.expect("create");
    assert_eq!(small.vm_id, "sb-0002");
    assert_eq!(
        fake.server.only("POST", "/api/sandbox").json(),
        json!({ "name": "hr-min", "networkBlockAll": false, "labels": {}, "public": false }),
        "what the profile leaves unset is left to Daytona"
    );

    assert_eq!(
        driver
            .inspect(&ctx, "sb-0001")
            .await
            .expect("inspect")
            .state,
        SandboxState::Running
    );
    for (raw, expected) in [
        ("started", SandboxState::Running),
        ("creating", SandboxState::Starting),
        ("starting", SandboxState::Starting),
        ("resuming", SandboxState::Starting),
        ("restoring", SandboxState::Starting),
        ("pending_build", SandboxState::Starting),
        ("building_snapshot", SandboxState::Starting),
        ("pulling_snapshot", SandboxState::Starting),
        ("resizing", SandboxState::Starting),
        ("snapshotting", SandboxState::Starting),
        ("forking", SandboxState::Starting),
        ("unknown", SandboxState::Starting),
        ("pausing", SandboxState::Paused),
        ("paused", SandboxState::Paused),
        ("stopping", SandboxState::Stopped),
        ("stopped", SandboxState::Stopped),
        ("archiving", SandboxState::Stopped),
        ("archived", SandboxState::Stopped),
        ("destroying", SandboxState::Destroying),
        ("destroyed", SandboxState::Destroyed),
        ("error", SandboxState::Failed),
        ("build_failed", SandboxState::Failed),
    ] {
        fake.set_state("sb-0001", raw);
        let info = driver.inspect(&ctx, "sb-0001").await.expect(raw);
        assert_eq!(info.state, expected, "{raw}");
    }
    fake.set_state("sb-0001", "started");

    fake.server.clear();
    let paused = driver.pause(&ctx, "sb-0001").await.expect("pause");
    assert_eq!(paused.state, SandboxState::Paused);
    let call = fake.server.only("POST", "/api/sandbox/sb-0001/pause");
    assert!(call.body.is_empty() && call.query.is_empty());
    let resumed = driver.resume(&ctx, "sb-0001").await.expect("resume");
    assert_eq!(resumed.state, SandboxState::Running);
    assert!(
        fake.server
            .only("POST", "/api/sandbox/sb-0001/start")
            .body
            .is_empty()
    );
    driver
        .resume(&ctx, "sb-0001")
        .await
        .expect("resuming a running sandbox");
    assert_eq!(
        fake.server
            .calls("POST", "/api/sandbox/sb-0001/start")
            .len(),
        1,
        "a sandbox that already runs is not started again"
    );

    fake.state.lock().pause_unsupported = true;
    fake.server.clear();
    let stopped = driver.pause(&ctx, "sb-0001").await.expect("pause by stop");
    assert_eq!(
        stopped.state,
        SandboxState::Stopped,
        "a sandbox class that cannot be paused is stopped instead"
    );
    fake.server.only("POST", "/api/sandbox/sb-0001/pause");
    fake.server.only("POST", "/api/sandbox/sb-0001/stop");
    for asleep in ["stopped", "archived", "paused"] {
        fake.set_state("sb-0001", asleep);
        let woken = driver.resume(&ctx, "sb-0001").await.expect(asleep);
        assert_eq!(woken.state, SandboxState::Running, "{asleep}");
    }
    assert_eq!(
        fake.server
            .calls("POST", "/api/sandbox/sb-0001/start")
            .len(),
        3
    );

    let fork = driver
        .fork(&ctx, "sb-0001", &spec("hr-nova-scout"))
        .await
        .expect("fork");
    assert_eq!(fork.vm_id, "sb-0003");
    assert_eq!(fork.name, "hr-nova-scout");
    assert_eq!(
        fake.server.only("POST", "/api/sandbox/sb-0001/fork").json(),
        json!({ "name": "hr-nova-scout" })
    );

    fake.server.clear();
    let snapshot = driver
        .snapshot(&ctx, "sb-0001", "before-refactor")
        .await
        .expect("snapshot");
    assert_eq!(snapshot.snapshot_id, "before-refactor");
    assert_eq!(snapshot.name, "before-refactor");
    assert_eq!(
        fake.server
            .only("POST", "/api/sandbox/sb-0001/snapshot")
            .json(),
        json!({ "name": "before-refactor", "includeMemory": false })
    );
    assert_eq!(
        fake.server.calls("GET", "/api/sandbox/sb-0001").len(),
        3,
        "the driver waits until Daytona has finished capturing the disk"
    );

    fake.server.clear();
    let restore = driver
        .restore(&ctx, "sb-0001", "before-refactor")
        .await
        .expect_err("Daytona cannot restore in place");
    assert_eq!(restore.code, ErrorCode::InvalidInput);
    assert!(fake.server.requests().is_empty());

    let private = driver
        .expose_port(&ctx, "sb-0001", 3000, false)
        .await
        .expect("expose");
    assert_eq!(private.url, "https://3000-sb-0001.proxy.daytona.test/");
    assert!(!private.public);
    assert_eq!(private.port, 3000);
    let preview = fake
        .server
        .only("GET", "/api/sandbox/sb-0001/ports/3000/preview-url");
    assert!(preview.query.is_empty());
    assert!(
        fake.server
            .calls("POST", "/api/sandbox/sb-0001/public/true")
            .is_empty()
    );
    let public = driver
        .expose_port(&ctx, "sb-0001", 8080, true)
        .await
        .expect("expose publicly");
    assert_eq!(public.url, "https://8080-sb-0001.proxy.daytona.test/");
    assert!(public.public);
    fake.server.only("POST", "/api/sandbox/sb-0001/public/true");
    let still_public = driver
        .expose_port(&ctx, "sb-0001", 3000, false)
        .await
        .expect("expose");
    assert!(
        still_public.public,
        "Daytona opens previews per sandbox, and the reply says what is true"
    );
    assert!(
        !format!("{private:?}{public:?}").contains("pv_tok_secret_preview"),
        "the preview token is never handed on"
    );
    let zero = driver
        .expose_port(&ctx, "sb-0001", 0, false)
        .await
        .expect_err("port 0");
    assert_eq!(zero.code, ErrorCode::InvalidInput);

    driver.destroy(&ctx, "sb-0001").await.expect("destroy");
    assert_eq!(fake.server.calls("DELETE", "/api/sandbox/sb-0001").len(), 1);
    driver
        .destroy(&ctx, "sb-0001")
        .await
        .expect("destroying a sandbox that is gone succeeds");
    let gone = driver.inspect(&ctx, "sb-0001").await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);
    let gone = driver.pause(&ctx, "sb-0001").await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn daytona_exec_streams_output_passes_env_and_can_be_cancelled() {
    let fake = fake_daytona().await;
    let driver = DaytonaDriver::new();
    let ctx = fake.ctx();
    let vm = driver.create(&ctx, &bare("hr-exec")).await.expect("create");
    fake.server.clear();

    streams_cancels_and_times_out(&driver, &ctx, &vm.vm_id).await;

    let calls = fake.executes("sb-0001");
    assert!(calls.len() > 6, "the output arrived over several steps");
    for call in &calls {
        let body = call.json();
        assert!(
            body["command"]
                .as_str()
                .is_some_and(|c| c.starts_with("exec 2>/dev/null\n")),
            "the script's own error stream is kept out of the merged reply"
        );
        assert!(
            body["timeout"]
                .as_u64()
                .is_some_and(|t| (1..=600).contains(&t))
        );
        assert_eq!(
            call.header("authorization"),
            Some(bearer(DAYTONA_KEY).as_str())
        );
        assert!(body.get("cwd").is_none());
    }
    assert_eq!(
        calls[0].json()["envs"],
        json!({ "WHO": WHO }),
        "environment values travel in the request field, never in the command"
    );
    assert!(
        !String::from_utf8_lossy(&calls[0].body).contains("export WHO"),
        "no secret-bearing variable is spliced into the script"
    );
    assert!(
        calls[1..]
            .iter()
            .all(|call| call.json().get("envs").is_none()),
        "only the launch carries the environment"
    );
    assert_eq!(
        fake.server.calls("GET", "/api/sandbox/sb-0001").len(),
        1,
        "the toolbox address is asked for once and remembered"
    );
    assert!(
        fake.server
            .calls("GET", "/api/sandbox/sb-0001/toolbox-proxy-url")
            .is_empty()
    );

    let bad_env = ExecSpec {
        env: vec![("NOT A NAME".to_string(), "x".to_string())],
        ..ExecSpec::shell("true")
    };
    fake.server.clear();
    let err = exec_collect(
        &driver,
        &ctx,
        "sb-0001",
        &bad_env,
        &CancelToken::new(),
        1024,
    )
    .await
    .expect_err("bad variable name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(fake.server.requests().is_empty());

    // why: Daytona pipes the command into the shell, so a prompt far past the size of one program argument list still starts
    let big = run(&driver, &ctx, "sb-0001", &oversized()).await;
    assert_eq!(big.stdout_text(), format!("2:60000:60000:{WHO}"));
    assert_eq!(big.outcome.exit_code, 0);
}

#[tokio::test]
async fn daytona_files_round_trip_through_every_toolbox_route() {
    let fake = fake_daytona().await;
    let driver = DaytonaDriver::new();
    let ctx = fake.ctx();
    driver
        .create(&ctx, &bare("hr-files"))
        .await
        .expect("create");
    let guest = tempfile::tempdir().expect("guest dir");
    let root = guest_root(&guest);
    let content = binary(300_000);
    fake.server.clear();

    let path = format!("{root}/notes/deep/it's a file.bin");
    driver
        .upload(&ctx, "sb-0001", &path, &content)
        .await
        .expect("upload");
    assert!(std::fs::read(&path).expect("on disk") == content);
    let call = fake.server.only("POST", "/toolbox/sb-0001/files/upload-v2");
    assert_eq!(pairs(&call), vec![("path".to_string(), path.clone())]);
    assert_eq!(
        call.header("authorization"),
        Some(bearer(DAYTONA_KEY).as_str())
    );
    assert!(
        call.header("content-type")
            .is_some_and(|t| t.starts_with("multipart/form-data; boundary="))
    );
    assert_eq!(fake.server.requests().len(), 2, "one lookup and one upload");
    let back = driver
        .download(&ctx, "sb-0001", &path, 1 << 20)
        .await
        .expect("download");
    assert!(back == content, "a binary file comes back byte for byte");
    let call = fake.server.only("GET", "/toolbox/sb-0001/files/download");
    assert_eq!(pairs(&call), vec![("path".to_string(), path.clone())]);

    let over = driver
        .download(&ctx, "sb-0001", &path, 1024)
        .await
        .expect_err("over the limit");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, "sb-0001", &format!("{root}/nope"), 1024)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);

    // why: an older toolbox has only the first upload call, which needs the folder made first
    fake.state.lock().legacy_toolbox = true;
    fake.server.clear();
    let old_path = format!("{root}/old/er/toolbox.bin");
    driver
        .upload(&ctx, "sb-0001", &old_path, &content)
        .await
        .expect("legacy upload");
    assert!(std::fs::read(&old_path).expect("on disk") == content);
    let order: Vec<String> = fake
        .server
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(
        order,
        [
            "POST /toolbox/sb-0001/files/upload-v2",
            "POST /toolbox/sb-0001/files/folder",
            "POST /toolbox/sb-0001/files/upload"
        ]
    );
    assert_eq!(
        pairs(&fake.server.only("POST", "/toolbox/sb-0001/files/folder")),
        vec![
            ("path".to_string(), format!("{root}/old/er")),
            ("mode".to_string(), "755".to_string())
        ]
    );
    assert_eq!(
        pairs(&fake.server.only("POST", "/toolbox/sb-0001/files/upload")),
        vec![("path".to_string(), old_path.clone())]
    );
    driver
        .upload(&ctx, "sb-0001", &format!("{root}/old/again.bin"), b"again")
        .await
        .expect("second legacy upload");
    assert_eq!(
        fake.server
            .calls("POST", "/toolbox/sb-0001/files/upload-v2")
            .len(),
        1,
        "the older toolbox is remembered instead of asked every time"
    );
    fake.state.lock().legacy_toolbox = false;

    // why: a self-hosted Daytona may report a toolbox address the Helmroom host cannot reach, so the profile can name one
    let direct = super::support::ctx(
        SandboxKind::Daytona,
        &fake.api(),
        DAYTONA_KEY,
        &json!({ "toolbox_url": format!("{}/alt-toolbox", fake.server.url) }),
    );
    fake.server.clear();
    let direct_path = format!("{root}/direct.txt");
    DaytonaDriver::new()
        .upload(&direct, "sb-0001", &direct_path, b"direct")
        .await
        .expect("upload through the override");
    assert_eq!(std::fs::read(&direct_path).expect("on disk"), b"direct");
    assert_eq!(fake.server.requests().len(), 1);
    fake.server
        .only("POST", "/alt-toolbox/sb-0001/files/upload-v2");

    // why: older control planes leave the toolbox address out of the sandbox and answer it on its own route
    fake.state.lock().advertise = Some(String::new());
    fake.server.clear();
    let fresh = DaytonaDriver::new();
    assert_eq!(
        fresh
            .download(&ctx, "sb-0001", &direct_path, 1024)
            .await
            .expect("download"),
        b"direct"
    );
    fake.server.only("GET", "/api/sandbox/sb-0001");
    fake.server
        .only("GET", "/api/sandbox/sb-0001/toolbox-proxy-url");
    fake.server.only("GET", "/toolbox/sb-0001/files/download");
}

#[tokio::test]
async fn daytona_refuses_unsafe_input_and_never_leaks_the_credential() {
    let fake = fake_daytona().await;
    let driver = DaytonaDriver::new();
    let good = fake.ctx();
    driver
        .create(&good, &bare("hr-safe"))
        .await
        .expect("create");
    fake.server.clear();

    for bad_id in [
        "../sb-0001",
        "sb/0001",
        "sb 1",
        "",
        "sb-1?x=1",
        "-rf",
        "a..b",
    ] {
        let err = driver.inspect(&good, bad_id).await.expect_err(bad_id);
        assert_eq!(err.code, ErrorCode::InvalidInput, "{bad_id}");
        assert!(driver.destroy(&good, bad_id).await.is_err());
        assert!(driver.pause(&good, bad_id).await.is_err());
        assert!(driver.resume(&good, bad_id).await.is_err());
        assert!(driver.fork(&good, bad_id, &bare("x")).await.is_err());
        assert!(driver.snapshot(&good, bad_id, "snap").await.is_err());
        assert!(driver.expose_port(&good, bad_id, 80, false).await.is_err());
        assert!(driver.upload(&good, bad_id, "/tmp/x", b"x").await.is_err());
        assert!(driver.download(&good, bad_id, "/tmp/x", 10).await.is_err());
        assert!(
            exec_collect(
                &driver,
                &good,
                bad_id,
                &ExecSpec::shell("true"),
                &CancelToken::new(),
                10
            )
            .await
            .is_err()
        );
        assert!(driver.create(&good, &bare(bad_id)).await.is_err());
        assert!(driver.fork(&good, "sb-0001", &bare(bad_id)).await.is_err());
        assert!(driver.snapshot(&good, "sb-0001", bad_id).await.is_err());
    }
    for bad_path in [
        "relative/file",
        "/workspace/../etc/passwd",
        "/a/./b",
        "/a\\b",
        "",
    ] {
        assert!(
            driver
                .upload(&good, "sb-0001", bad_path, b"x")
                .await
                .is_err(),
            "{bad_path}"
        );
        assert!(
            driver
                .download(&good, "sb-0001", bad_path, 10)
                .await
                .is_err(),
            "{bad_path}"
        );
        let cwd = ExecSpec::shell("true").with_cwd(bad_path);
        if !bad_path.is_empty() {
            assert!(
                exec_collect(&driver, &good, "sb-0001", &cwd, &CancelToken::new(), 10)
                    .await
                    .is_err(),
                "{bad_path}"
            );
        }
    }
    assert!(
        fake.server.requests().is_empty(),
        "nothing unsafe ever reaches the provider"
    );

    // why: a plain-http address off this machine would send the API key in the clear
    for insecure in [
        "http://daytona.example.com/api",
        "http://10.0.0.5:3000/api",
        "http://169.254.169.254/latest",
        "ftp://127.0.0.1/",
        "https://user:pw@daytona.example.com/api",
    ] {
        let bad = ctx(SandboxKind::Daytona, insecure, DAYTONA_KEY, &Value::Null);
        let err = driver.create(&bad, &bare("x")).await.expect_err(insecure);
        assert!(
            matches!(
                err.code,
                ErrorCode::TransportInsecure | ErrorCode::InvalidInput
            ),
            "{insecure}: {err:?}"
        );
        let report = driver
            .probe(&bad)
            .await
            .expect("probe reports, never throws");
        assert!(!report.ok, "{insecure}");

        let override_ctx = ctx(
            SandboxKind::Daytona,
            &fake.api(),
            DAYTONA_KEY,
            &json!({ "toolbox_url": insecure }),
        );
        let err = driver
            .upload(&override_ctx, "sb-0001", "/tmp/x", b"x")
            .await
            .expect_err(insecure);
        assert!(
            matches!(
                err.code,
                ErrorCode::TransportInsecure | ErrorCode::InvalidInput
            ),
            "toolbox_url {insecure}: {err:?}"
        );
    }
    assert!(fake.server.requests().is_empty());

    // why: the toolbox address comes from the provider's reply, and the API key and the agent's files are sent to it
    for hostile in [
        "http://169.254.169.254/",
        "https://169.254.169.254/latest/meta-data",
        "http://evil.example.com/toolbox",
        "ftp://127.0.0.1/",
        "https://user:pw@evil.example.com/toolbox",
        "https://evil.example.com/toolbox?next=1",
        "not an address",
    ] {
        fake.state.lock().advertise = Some(hostile.to_string());
        fake.server.clear();
        let fresh = DaytonaDriver::new();
        let err = fresh
            .upload(&good, "sb-0001", "/tmp/helmroom-never-written", b"x")
            .await
            .expect_err(hostile);
        assert_eq!(err.code, ErrorCode::ProviderUnavailable, "{hostile}");
        assert!(err.message.contains("toolbox address"), "{}", err.message);
        assert!(
            fresh
                .download(&good, "sb-0001", "/tmp/x", 10)
                .await
                .is_err()
        );
        assert!(
            exec_collect(
                &fresh,
                &good,
                "sb-0001",
                &ExecSpec::shell("true"),
                &CancelToken::new(),
                10
            )
            .await
            .is_err()
        );
        assert!(
            fake.server
                .requests()
                .iter()
                .all(|r| r.is("GET", "/api/sandbox/sb-0001")),
            "{hostile}: only the sandbox was read, nothing was sent anywhere else"
        );
    }
    fake.state.lock().advertise = None;

    let wrong = ctx(
        SandboxKind::Daytona,
        &fake.api(),
        "dtn_key_wrong_but_secret",
        &Value::Null,
    );
    let err = driver.create(&wrong, &bare("x")).await.expect_err("401");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("401"), "{}", err.message);
    assert!(
        !err.message.contains("dtn_key_wrong_but_secret") && !err.hint.contains("dtn_key_wrong"),
        "a provider that echoes the credential cannot make it appear in an error: {}",
        err.message
    );
    let err = driver
        .upload(&wrong, "sb-0001", "/tmp/x", b"x")
        .await
        .expect_err("401");
    assert!(!err.message.contains("dtn_key_wrong_but_secret"));
    let report = driver.probe(&wrong).await.expect("probe");
    assert!(!report.ok);
    assert!(!report.detail.contains("dtn_key_wrong_but_secret"));

    let none = DriverContext::new(
        super::support::profile(SandboxKind::Daytona, &fake.api(), &Value::Null),
        None,
    );
    let err = driver.create(&none, &bare("x")).await.expect_err("no key");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

// ---------------------------------------------------------------------------------------------
// Fly Sprites
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Checkpointing {
    /// Progress lines name the new checkpoint.
    #[default]
    Named,
    /// The new checkpoint only shows in the list.
    Unnamed,
    /// The reply stops before its last line.
    CutOff,
    Fails,
}

#[derive(Debug, Default)]
struct SpritesState {
    /// Per sprite: `status`, `backend`, `auth` and, for Sprites 2, `config`.
    sprites: BTreeMap<String, Value>,
    /// Sprites made without a version header are Sprites 2 sprites.
    default_two: bool,
    /// Sprite records leave `backend` out.
    hide_backend: bool,
    /// The query-string command call answers without lengths even when asked for them, as an older server does.
    ignore_frames: bool,
    /// The query-string command call refuses `frames=length` for every sprite.
    refuse_frames: bool,
    /// The JSON command call sends the output only in its last line.
    final_only: bool,
    fail_policy: bool,
    policies: Vec<(String, Value)>,
    checkpointing: Checkpointing,
    checkpoints: Vec<Value>,
}

#[derive(Debug)]
struct FakeSprites {
    server: MockServer,
    state: Arc<Mutex<SpritesState>>,
}

impl FakeSprites {
    fn api(&self) -> String {
        format!("{}/v1", self.server.url)
    }

    fn ctx(&self) -> DriverContext {
        ctx(
            SandboxKind::FlySprites,
            &self.api(),
            SPRITES_TOKEN,
            &Value::Null,
        )
    }

    fn set_status(&self, name: &str, status: &str) {
        self.state.lock().sprites.get_mut(name).expect("sprite")["status"] = json!(status);
    }

    fn execs(&self, name: &str) -> Vec<Recorded> {
        self.server
            .calls("POST", &format!("/v1/sprites/{name}/exec"))
    }
}

fn sprites_error(status: u16, code: &str, message: &str) -> MockReply {
    MockReply::json(status, &json!({ "error": message, "code": code }))
}

fn sprite_record(name: &str, stored: &Value, two_shape: bool, hide_backend: bool) -> Value {
    let mut record = json!({
        "id": format!("sprite-{name}"),
        "name": name,
        "organization": "acme",
        "status": stored["status"],
        "url": format!("https://{name}-acme.sprites.app"),
        "url_settings": { "auth": stored["auth"] },
        "created_at": "2026-12-01T00:00:00Z",
        "updated_at": "2026-12-01T00:00:00Z"
    });
    if two_shape {
        record["config"] = stored["config"].clone();
    } else if !hide_backend {
        record["backend"] = stored["backend"].clone();
    }
    record
}

/// The Sprites 2 command call: a JSON request, answered line by line.
async fn sprites_exec_json(body: &Value, final_only: bool) -> MockReply {
    let argv: Vec<String> = body["argv"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some((program, args)) = argv.split_first() else {
        return sprites_error(400, "invalid_request", "argv is required");
    };
    let base64 = body["output_encoding"] == "base64";
    let encode = |bytes: &[u8]| {
        if base64 {
            b64(bytes)
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    let tag = |mut event: Value| {
        if base64 {
            event["encoding"] = json!("base64");
        }
        line(&event)
    };
    let limit = Duration::from_millis(body["timeout_ms"].as_u64().unwrap_or(30_000));
    let ran = run_local(
        program,
        args,
        &object_pairs(&body["env"]),
        None,
        Some(limit),
    )
    .await;
    let mut lines = vec![line(
        &json!({ "type": "exec_status", "status": "started", "argv": argv }),
    )];
    if ran.timed_out {
        lines.push(line(&json!({
            "type": "error",
            "error": { "code": "exec_timeout", "message": "command timed out", "details": {}, "request_id": null }
        })));
        return MockReply::chunks(200, "application/x-ndjson", lines);
    }
    if !final_only {
        for piece in ran.stdout.chunks(24_000) {
            lines.push(tag(json!({ "type": "stdout", "data": encode(piece) })));
        }
        if !ran.stderr.is_empty() {
            lines.push(tag(
                json!({ "type": "stderr", "data": encode(&ran.stderr) }),
            ));
        }
    }
    // why: the last line repeats the output, cut at a megabyte
    let kept = ran.stdout.len().min(1 << 20);
    lines.push(tag(json!({
        "type": "exec",
        "exit_status": ran.code,
        "stdout": encode(&ran.stdout[..kept]),
        "stderr": encode(&ran.stderr),
        "truncated": kept < ran.stdout.len()
    })));
    MockReply::chunks(200, "application/x-ndjson", lines)
}

/// The query-string command call: the program in the address, standard input in the body, one binary reply.
async fn sprites_exec_query(
    request: &Recorded,
    sprite_is_two: bool,
    state: &Arc<Mutex<SpritesState>>,
) -> MockReply {
    let (ignore_frames, refuse_frames) = {
        let guard = state.lock();
        (guard.ignore_frames, guard.refuse_frames)
    };
    let cmd = all(request, "cmd");
    let program = one(request, "path")
        .or_else(|| cmd.first().cloned())
        .unwrap_or_else(|| "bash".to_string());
    let env: Vec<(String, String)> = all(request, "env")
        .iter()
        .filter_map(|pair| {
            pair.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    let asked_frames = one(request, "frames").as_deref() == Some("length");
    if asked_frames && (refuse_frames || !sprite_is_two) {
        return MockReply::json(
            400,
            &json!({ "error": { "code": "framed_exec_unsupported", "message": "Use WebSocket exec for this Sprite." } }),
        );
    }
    let stdin = (one(request, "stdin").as_deref() == Some("true")).then(|| request.body.clone());
    let ran = run_local(
        &program,
        cmd.get(1..).unwrap_or_default(),
        &env,
        stdin,
        None,
    )
    .await;
    let code = u8::try_from(ran.code).unwrap_or(255);
    let framed = asked_frames && !ignore_frames;
    let mut bytes = Vec::new();
    let mut put = |stream: u8, payload: &[u8]| {
        bytes.push(stream);
        if framed {
            bytes.extend_from_slice(&u32::try_from(payload.len()).expect("length").to_be_bytes());
        }
        bytes.extend_from_slice(payload);
    };
    for piece in ran.stdout.chunks(30_000) {
        put(1, piece);
    }
    if !ran.stderr.is_empty() {
        put(2, &ran.stderr);
    }
    put(3, &[code]);
    // why: the pieces on the wire do not line up with the frames
    let chunks = bytes.chunks(7_001).map(|c| (0, c.to_vec())).collect();
    let reply = MockReply::chunks(200, "application/octet-stream", chunks);
    if framed {
        reply.with_header("sprites-exec-frames", "length")
    } else {
        reply
    }
}

fn checkpoint_reply(state: &Arc<Mutex<SpritesState>>, body: &Value) -> MockReply {
    let mut guard = state.lock();
    let mode = guard.checkpointing;
    let mut lines = vec![
        (0, b"{\"type\":\"info\",\"da".to_vec()),
        (20, b"ta\":\"Creating checkpoint...\"}\n".to_vec()),
    ];
    match mode {
        Checkpointing::CutOff => {}
        Checkpointing::Fails => lines.push(line(
            &json!({ "type": "error", "error": "disk is full", "code": "checkpoint_failed" }),
        )),
        Checkpointing::Named | Checkpointing::Unnamed => {
            let id = format!("v{}", guard.checkpoints.len() + 1);
            guard.checkpoints.insert(
                0,
                json!({ "id": id, "comment": body["comment"], "create_time": "2026-12-01T00:00:00Z", "is_auto": false }),
            );
            if mode == Checkpointing::Named {
                lines.push(line(
                    &json!({ "type": "info", "data": format!("  ID: {id}") }),
                ));
            }
            lines.push(line(&json!({ "type": "keepalive" })));
            lines.push(line(
                &json!({ "type": "complete", "data": format!("Checkpoint {id} created") }),
            ));
        }
    }
    MockReply::chunks(200, "application/x-ndjson", lines)
}

async fn sprites_handle(state: Arc<Mutex<SpritesState>>, request: Recorded) -> MockReply {
    let auth = request.header("authorization").unwrap_or_default();
    if auth != bearer(SPRITES_TOKEN) {
        // why: a real provider may echo what it was sent, and that must never surface in an error
        return sprites_error(401, "unauthorized", &format!("invalid token {auth}"));
    }
    let two_shape = request.header("sprites-api-version") == Some(SPRITES_2);
    let body = request.json();
    let parts: Vec<&str> = request.path.trim_matches('/').split('/').collect();
    let missing = || sprites_error(404, "not_found", "sprite not found");
    let is_two = |name: &str| -> Option<bool> {
        Some(state.lock().sprites.get(name)?["backend"] == "sprites_2")
    };
    match (request.method.as_str(), parts.as_slice()) {
        ("GET", ["v1", "sprites"]) => MockReply::json(
            200,
            &json!({ "sprites": [], "has_more": false, "next_continuation_token": null }),
        ),
        ("POST", ["v1", "sprites"]) => {
            let mut guard = state.lock();
            let Some(name) = body["name"].as_str() else {
                return sprites_error(400, "invalid_request", "name is required");
            };
            if guard.sprites.contains_key(name) {
                return sprites_error(409, "already_exists", "a sprite with that name exists");
            }
            let two = two_shape || guard.default_two;
            let stored = json!({
                // why: a Sprites 2 create answers once the sprite runs; a Sprites 1 sprite starts with its first command
                "status": if two { "running" } else { "cold" },
                "backend": if two { "sprites_2" } else { "sprites_1" },
                "auth": body["url_settings"]["auth"].as_str().unwrap_or("sprite"),
                "config": {
                    "image_url": body["config"]["image_url"],
                    "max_cpus": body["config"]["max_cpus"].as_u64().unwrap_or(8),
                    "max_ram_gb": body["config"]["max_ram_gb"].as_u64().unwrap_or(8),
                    "max_disk_gb": body["config"]["max_disk_gb"].as_u64().unwrap_or(100),
                    "idle_timeout_ms": body["config"]["idle_timeout_ms"]
                }
            });
            let reply = sprite_record(name, &stored, two_shape, guard.hide_backend);
            guard.sprites.insert(name.to_string(), stored);
            MockReply::json(201, &reply)
        }
        ("GET", ["v1", "sprites", name]) => {
            let guard = state.lock();
            match guard.sprites.get(*name) {
                Some(stored) => MockReply::json(
                    200,
                    &sprite_record(name, stored, two_shape, guard.hide_backend),
                ),
                None => missing(),
            }
        }
        ("PUT", ["v1", "sprites", name]) => {
            let mut guard = state.lock();
            let hide = guard.hide_backend;
            let Some(stored) = guard.sprites.get_mut(*name) else {
                return missing();
            };
            if let Some(auth) = body["url_settings"]["auth"].as_str() {
                stored["auth"] = json!(auth);
            }
            MockReply::json(200, &sprite_record(name, stored, two_shape, hide))
        }
        ("DELETE", ["v1", "sprites", name]) => {
            if state.lock().sprites.remove(*name).is_none() {
                return missing();
            }
            MockReply::empty(204)
        }
        ("POST", ["v1", "sprites", name, "policy", "network"]) => {
            let mut guard = state.lock();
            if !guard.sprites.contains_key(*name) {
                return missing();
            }
            if guard.fail_policy {
                return sprites_error(400, "invalid_policy_address", "the policy was refused");
            }
            guard.policies.push(((*name).to_string(), body));
            MockReply::json(200, &json!({ "rules": [] }))
        }
        ("POST", ["v1", "sprites", name, "exec"]) => {
            let Some(sprite_is_two) = is_two(name) else {
                return missing();
            };
            // why: a command wakes a sleeping sprite
            state.lock().sprites.get_mut(*name).expect("sprite")["status"] = json!("running");
            if two_shape {
                if !sprite_is_two {
                    return sprites_error(400, "unsupported", "not a Sprites 2 sprite");
                }
                let final_only = state.lock().final_only;
                sprites_exec_json(&body, final_only).await
            } else {
                sprites_exec_query(&request, sprite_is_two, &state).await
            }
        }
        ("PUT", ["v1", "sprites", name, "fs", "write"]) => {
            let Some(sprite_is_two) = is_two(name) else {
                return missing();
            };
            if sprite_is_two {
                // why: the Sprites 2 file call writes as root, which the driver must never rely on
                return sprites_error(
                    500,
                    "refused",
                    "this stand-in refuses the root-owned file call",
                );
            }
            let Some(path) = one(&request, "path") else {
                return sprites_error(400, "invalid_request", "path is required");
            };
            if one(&request, "mkdirParents").as_deref() == Some("true")
                && let Some(parent) = std::path::Path::new(&path).parent()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&path, &request.body) {
                Ok(()) => {
                    MockReply::json(200, &json!({ "path": path, "size": request.body.len() }))
                }
                Err(err) => sprites_error(400, "write_failed", &err.to_string()),
            }
        }
        ("GET", ["v1", "sprites", name, "fs", "read"]) => {
            let Some(sprite_is_two) = is_two(name) else {
                return missing();
            };
            if sprite_is_two {
                return sprites_error(
                    409,
                    "unsupported_on_sprites_2",
                    "fs/read is not available on Sprites 2",
                );
            }
            match one(&request, "path").map(std::fs::read) {
                Some(Ok(bytes)) => MockReply::bytes(200, "application/octet-stream", bytes),
                Some(Err(_)) => sprites_error(404, "not_found", "file not found"),
                None => sprites_error(400, "invalid_request", "path is required"),
            }
        }
        ("POST", ["v1", "sprites", name, "checkpoint"]) => {
            if is_two(name).is_none() {
                return missing();
            }
            checkpoint_reply(&state, &body)
        }
        ("GET", ["v1", "sprites", name, "checkpoints"]) => {
            if is_two(name).is_none() {
                return missing();
            }
            MockReply::json(200, &json!(state.lock().checkpoints))
        }
        ("POST", ["v1", "sprites", name, "checkpoints", id, "restore"]) => {
            if is_two(name).is_none() {
                return missing();
            }
            let known = state.lock().checkpoints.iter().any(|c| c["id"] == *id);
            let lines = if known {
                vec![
                    line(&json!({ "type": "info", "data": format!("Restoring {id}...") })),
                    (
                        20,
                        format!("{}\n", json!({ "type": "complete", "data": "Restored" }))
                            .into_bytes(),
                    ),
                ]
            } else {
                vec![line(&json!({
                    "type": "error",
                    "error": { "code": "not_found", "message": "checkpoint not found", "details": {}, "request_id": null }
                }))]
            };
            MockReply::chunks(200, "application/x-ndjson", lines)
        }
        _ => sprites_error(404, "not_found", "no such route"),
    }
}

async fn fake_sprites() -> FakeSprites {
    let state: Arc<Mutex<SpritesState>> = Arc::default();
    let shared = Arc::clone(&state);
    let server =
        mock_server_async(move |request| sprites_handle(Arc::clone(&shared), request)).await;
    FakeSprites { server, state }
}

#[tokio::test]
async fn sprites_requests_match_the_api_field_for_field() {
    let fake = fake_sprites().await;
    let driver = SpritesDriver::new();
    let ctx = fake.ctx();

    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    let listed = fake.server.only("GET", "/v1/sprites");
    assert_eq!(
        listed.header("authorization"),
        Some(bearer(SPRITES_TOKEN).as_str())
    );
    assert_eq!(listed.query, "max_results=1");
    assert_eq!(listed.header("sprites-api-version"), None);

    let caps = driver.capabilities();
    assert!(caps.snapshot_restore && caps.expose_port);
    assert!(!caps.pause_resume && !caps.fork);

    let vm = driver
        .create(&ctx, &spec("hr-nova-cap"))
        .await
        .expect("create");
    assert_eq!(vm.vm_id, "hr-nova-cap", "a sprite is addressed by its name");
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(
        vm.state,
        SandboxState::Running,
        "a sprite that has not started yet starts with its first command"
    );
    assert_eq!(
        vm.preview_url.as_deref(),
        Some("https://hr-nova-cap-acme.sprites.app/")
    );
    let create = fake.server.only("POST", "/v1/sprites");
    assert_eq!(
        create.header("authorization"),
        Some(bearer(SPRITES_TOKEN).as_str())
    );
    assert_eq!(create.header("sprites-api-version"), None);
    assert_eq!(
        create.json(),
        json!({
            "name": "hr-nova-cap",
            "url_settings": { "auth": "sprite" },
            "labels": ["helmroom-mission=m-0b188170bb", "helmroom-profile=sbx-1"]
        }),
        "the create call without a version takes no image or sizes"
    );
    assert!(fake.state.lock().policies.is_empty());

    // why: only the Sprites 2 create call takes the profile's image and sizes, so the profile asks for it
    let two = super::support::ctx(
        SandboxKind::FlySprites,
        &fake.api(),
        SPRITES_TOKEN,
        &json!({ "api_version": "2" }),
    );
    fake.server.clear();
    let mut closed = spec("hr-two");
    closed.network_isolated = true;
    let vm2 = driver.create(&two, &closed).await.expect("create v2");
    assert_eq!(vm2.vm_id, "hr-two");
    assert_eq!(vm2.state, SandboxState::Running);
    assert_eq!(
        (vm2.vcpu, vm2.memory_mib, vm2.disk_gib),
        (Some(4), Some(7 * 1024), Some(20))
    );
    let create = fake.server.only("POST", "/v1/sprites");
    assert_eq!(create.header("sprites-api-version"), Some(SPRITES_2));
    assert_eq!(
        create.json(),
        json!({
            "name": "hr-two",
            "url_settings": { "auth": "sprite" },
            "labels": ["helmroom-mission=m-0b188170bb", "helmroom-profile=sbx-1"],
            "config": {
                "image_url": "ubuntu:24.04",
                "max_cpus": 4,
                "max_ram_gb": 7,
                "max_disk_gb": 20,
                "idle_timeout_ms": 601_000
            }
        })
    );
    let policy = fake
        .server
        .only("POST", "/v1/sprites/hr-two/policy/network");
    assert_eq!(policy.header("sprites-api-version"), Some(SPRITES_2));
    assert_eq!(
        policy.json(),
        json!({ "rules": [{ "domain": "*", "action": "deny" }] }),
        "a profile without network access gets a policy that denies every domain"
    );

    fake.state.lock().fail_policy = true;
    fake.server.clear();
    let mut closed = bare("hr-open");
    closed.network_isolated = true;
    let err = driver
        .create(&ctx, &closed)
        .await
        .expect_err("policy refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    fake.server.only("DELETE", "/v1/sprites/hr-open");
    assert!(
        !fake.state.lock().sprites.contains_key("hr-open"),
        "a sprite whose network could not be closed is removed, not left running open"
    );
    fake.state.lock().fail_policy = false;

    for (raw, expected) in [
        ("running", SandboxState::Running),
        ("warm", SandboxState::Running),
        ("suspended", SandboxState::Running),
        ("cold", SandboxState::Running),
        ("deleting", SandboxState::Destroying),
        ("error", SandboxState::Failed),
        ("starting", SandboxState::Starting),
        ("", SandboxState::Starting),
    ] {
        fake.set_status("hr-nova-cap", raw);
        let info = driver.inspect(&ctx, "hr-nova-cap").await.expect(raw);
        assert_eq!(info.state, expected, "{raw:?}");
        assert_eq!(info.vm_id, "hr-nova-cap");
    }
    fake.set_status("hr-nova-cap", "running");
    assert!(
        fake.server
            .calls("GET", "/v1/sprites/hr-nova-cap")
            .iter()
            .all(|r| r.header("sprites-api-version").is_none() && r.query.is_empty())
    );

    fake.server.clear();
    let snapshot = driver
        .snapshot(&ctx, "hr-nova-cap", "before-refactor")
        .await
        .expect("checkpoint");
    assert_eq!(snapshot.snapshot_id, "v1");
    assert_eq!(snapshot.name, "before-refactor");
    let call = fake
        .server
        .only("POST", "/v1/sprites/hr-nova-cap/checkpoint");
    assert_eq!(call.json(), json!({ "comment": "before-refactor" }));
    assert_eq!(call.header("sprites-api-version"), None);
    assert_eq!(fake.server.requests().len(), 1);

    fake.state.lock().checkpointing = Checkpointing::Unnamed;
    let listed = driver
        .snapshot(&ctx, "hr-nova-cap", "second")
        .await
        .expect("checkpoint found in the list");
    assert_eq!(listed.snapshot_id, "v2");
    fake.server
        .only("GET", "/v1/sprites/hr-nova-cap/checkpoints");
    fake.state.lock().checkpointing = Checkpointing::CutOff;
    let cut = driver
        .snapshot(&ctx, "hr-nova-cap", "third")
        .await
        .expect_err("a reply that stops early is a failure");
    assert_eq!(cut.code, ErrorCode::ProviderUnavailable);
    fake.state.lock().checkpointing = Checkpointing::Fails;
    let failed = driver
        .snapshot(&ctx, "hr-nova-cap", "fourth")
        .await
        .expect_err("an error line is a failure");
    assert!(
        failed.message.contains("disk is full"),
        "{}",
        failed.message
    );
    fake.state.lock().checkpointing = Checkpointing::Named;

    fake.server.clear();
    let restored = driver
        .restore(&ctx, "hr-nova-cap", "v1")
        .await
        .expect("restore");
    assert_eq!(restored.vm_id, "hr-nova-cap");
    assert_eq!(restored.state, SandboxState::Running);
    let call = fake
        .server
        .only("POST", "/v1/sprites/hr-nova-cap/checkpoints/v1/restore");
    assert!(call.body.is_empty() && call.query.is_empty());
    let unknown = driver
        .restore(&ctx, "hr-nova-cap", "v9")
        .await
        .expect_err("unknown checkpoint");
    assert!(
        unknown.message.contains("checkpoint not found"),
        "{}",
        unknown.message
    );

    fake.server.clear();
    let private = driver
        .expose_port(&ctx, "hr-nova-cap", 8080, false)
        .await
        .expect("expose");
    assert_eq!(private.url, "https://hr-nova-cap-acme.sprites.app/");
    assert!(!private.public);
    assert_eq!(fake.server.requests().len(), 1);
    fake.server.only("GET", "/v1/sprites/hr-nova-cap");
    let public = driver
        .expose_port(&ctx, "hr-nova-cap", 8080, true)
        .await
        .expect("expose publicly");
    assert_eq!(public.url, "https://hr-nova-cap-acme.sprites.app/");
    assert!(public.public);
    let call = fake.server.only("PUT", "/v1/sprites/hr-nova-cap");
    assert_eq!(call.json(), json!({ "url_settings": { "auth": "public" } }));
    let still_public = driver
        .expose_port(&ctx, "hr-nova-cap", 8080, false)
        .await
        .expect("expose");
    assert!(
        still_public.public,
        "a private request does not close the address, and the reply says what is true"
    );

    fake.server.clear();
    let other = driver
        .expose_port(&ctx, "hr-nova-cap", 3000, true)
        .await
        .expect_err("only port 8080");
    assert_eq!(other.code, ErrorCode::InvalidInput);
    assert!(other.message.contains("8080"), "{}", other.message);
    // why: the fixed capability matrix gives Sprites no pause, resume or fork, so those stay refused without a call
    for refused in [
        driver.pause(&ctx, "hr-nova-cap").await,
        driver.resume(&ctx, "hr-nova-cap").await,
        driver.fork(&ctx, "hr-nova-cap", &bare("hr-copy")).await,
    ] {
        assert_eq!(
            refused.expect_err("fail closed").code,
            ErrorCode::InvalidInput
        );
    }
    assert!(fake.server.requests().is_empty());

    driver.destroy(&ctx, "hr-nova-cap").await.expect("destroy");
    assert_eq!(
        fake.server.calls("DELETE", "/v1/sprites/hr-nova-cap").len(),
        1
    );
    driver
        .destroy(&ctx, "hr-nova-cap")
        .await
        .expect("destroying a sprite that is gone succeeds");
    let gone = driver.inspect(&ctx, "hr-nova-cap").await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn sprites_2_exec_streams_output_passes_env_and_can_be_cancelled() {
    let fake = fake_sprites().await;
    fake.state.lock().default_two = true;
    let driver = SpritesDriver::new();
    let ctx = fake.ctx();
    driver.create(&ctx, &bare("hr-exec")).await.expect("create");
    fake.server.clear();

    streams_cancels_and_times_out(&driver, &ctx, "hr-exec").await;

    let calls = fake.execs("hr-exec");
    assert!(calls.len() > 6, "the output arrived over several steps");
    assert_eq!(
        fake.server.requests().len(),
        calls.len(),
        "the generation learned at create is remembered, so nothing but commands is sent"
    );
    for call in &calls {
        assert_eq!(call.header("sprites-api-version"), Some(SPRITES_2));
        assert!(call.query.is_empty(), "nothing travels in the address");
        let body = call.json();
        assert_eq!(body["argv"][0], "sh");
        assert_eq!(body["argv"][1], "-c");
        assert_eq!(body["argv"].as_array().map(Vec::len), Some(3));
        assert_eq!(body["output_encoding"], "base64");
        assert!(
            body["timeout_ms"]
                .as_u64()
                .is_some_and(|t| (1_000..=600_000).contains(&t))
        );
    }
    assert_eq!(
        calls[0].json()["env"],
        json!({ "WHO": WHO }),
        "environment values travel in the request field, never in the command"
    );
    assert!(!String::from_utf8_lossy(&calls[0].body).contains("export WHO"));
    assert!(
        calls[1..]
            .iter()
            .all(|call| call.json().get("env").is_none()),
        "only the launch carries the environment"
    );

    // why: one program argument holds at most 128 KiB on Linux, so a launch script that carries a long prompt is piped into the shell instead
    fake.server.clear();
    let big = run(&driver, &ctx, "hr-exec", &oversized()).await;
    assert_eq!(big.stdout_text(), format!("2:60000:60000:{WHO}"));
    let calls = fake.execs("hr-exec");
    let piped: Vec<&Recorded> = calls
        .iter()
        .filter(|call| call.header("sprites-api-version").is_none())
        .collect();
    assert_eq!(
        piped.len(),
        1,
        "only the launch is too long for an argument"
    );
    let launch = piped[0];
    assert_eq!(
        pairs(launch),
        vec![
            ("cmd".to_string(), "sh".to_string()),
            ("path".to_string(), "sh".to_string()),
            ("stdin".to_string(), "true".to_string()),
            ("frames".to_string(), "length".to_string())
        ]
    );
    assert_eq!(
        launch.header("content-type"),
        Some("application/octet-stream")
    );
    let script = String::from_utf8_lossy(&launch.body).into_owned();
    assert!(
        script.starts_with("export T='it'\\''s $HOME; `id`'\n"),
        "the variables are set in front of the script on standard input: {}",
        &script[..60]
    );
    assert!(script.ends_with("\nexit\n"));

    fake.state.lock().final_only = true;
    let quiet = run(
        &driver,
        &ctx,
        "hr-exec",
        &ExecSpec::shell("echo hi; echo oops >&2; exit 7"),
    )
    .await;
    assert_eq!(
        (quiet.stdout_text().as_str(), quiet.stderr_text().as_str()),
        ("hi\n", "oops\n"),
        "output that arrives only in the last line is still read"
    );
    assert_eq!(quiet.outcome.exit_code, 7);
}

#[tokio::test]
async fn sprites_1_exec_streams_output_passes_env_and_can_be_cancelled() {
    let fake = fake_sprites().await;
    let ctx = fake.ctx();
    SpritesDriver::new()
        .create(&ctx, &bare("hr-exec"))
        .await
        .expect("create");
    fake.server.clear();
    // why: a driver that never saw this sprite, as after a daemon restart, has to ask which generation it is
    let driver = SpritesDriver::new();

    streams_cancels_and_times_out(&driver, &ctx, "hr-exec").await;

    let all_requests = fake.server.requests();
    assert!(all_requests[0].is("GET", "/v1/sprites/hr-exec"));
    assert_eq!(
        fake.server.calls("GET", "/v1/sprites/hr-exec").len(),
        1,
        "the sprite is asked once which generation it is"
    );
    let calls = fake.execs("hr-exec");
    assert!(calls.len() > 6, "the output arrived over several steps");
    for call in &calls {
        assert_eq!(call.header("sprites-api-version"), None);
        assert_eq!(
            pairs(call),
            vec![
                ("cmd".to_string(), "sh".to_string()),
                ("path".to_string(), "sh".to_string()),
                ("stdin".to_string(), "true".to_string())
            ],
            "a Sprites 1 sprite is never asked for length frames, and no variable travels in the address"
        );
        assert_eq!(
            call.header("content-type"),
            Some("application/octet-stream")
        );
        assert!(call.body.ends_with(b"\nexit\n"));
    }
    let launch = String::from_utf8_lossy(&calls[0].body).into_owned();
    assert!(
        launch.starts_with("export WHO='it'\\''s $HOME; `id`'\n"),
        "{}",
        &launch[..60]
    );
    assert!(
        calls[1..]
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("export ")),
        "only the launch carries the environment"
    );

    let big = run(&driver, &ctx, "hr-exec", &oversized()).await;
    assert_eq!(big.stdout_text(), format!("2:60000:60000:{WHO}"));
}

#[tokio::test]
async fn sprites_query_exec_reads_framed_and_unframed_replies() {
    let fake = fake_sprites().await;
    fake.state.lock().default_two = true;
    let ctx = fake.ctx();
    let driver = SpritesDriver::new();
    driver
        .create(&ctx, &bare("hr-frames"))
        .await
        .expect("create");
    let framed_calls = |fake: &FakeSprites| {
        fake.execs("hr-frames")
            .iter()
            .filter(|call| one(call, "frames").is_some())
            .count()
    };
    let piped_calls = |fake: &FakeSprites| {
        fake.execs("hr-frames")
            .iter()
            .filter(|call| one(call, "stdin").is_some())
            .count()
    };

    // why: a Sprites 2 sprite on a server that predates length frames answers in the older form, which is still exact for the driver's own text replies
    fake.state.lock().ignore_frames = true;
    fake.server.clear();
    let old = run(&driver, &ctx, "hr-frames", &oversized()).await;
    assert_eq!(old.stdout_text(), format!("2:60000:60000:{WHO}"));
    assert_eq!((framed_calls(&fake), piped_calls(&fake)), (1, 1));
    fake.state.lock().ignore_frames = false;

    // why: a sprite that refuses length frames refuses before running anything, so asking again without them runs the command once
    fake.state.lock().refuse_frames = true;
    fake.server.clear();
    let refused = run(&driver, &ctx, "hr-frames", &oversized()).await;
    assert_eq!(refused.stdout_text(), format!("2:60000:60000:{WHO}"));
    assert_eq!((framed_calls(&fake), piped_calls(&fake)), (1, 2));
    fake.server.clear();
    let again = run(&driver, &ctx, "hr-frames", &oversized()).await;
    assert_eq!(again.stdout_text(), format!("2:60000:60000:{WHO}"));
    assert_eq!(
        (framed_calls(&fake), piped_calls(&fake)),
        (0, 1),
        "the refusal is remembered"
    );
    fake.state.lock().refuse_frames = false;

    // why: the profile may pin the request shapes instead of asking each sprite
    let pinned = super::support::ctx(
        SandboxKind::FlySprites,
        &fake.api(),
        SPRITES_TOKEN,
        &json!({ "api_version": "sprites_1" }),
    );
    fake.server.clear();
    let fresh = SpritesDriver::new();
    let got = run(
        &fresh,
        &pinned,
        "hr-frames",
        &ExecSpec::shell("printf 'a\\001b'; exit 2"),
    )
    .await;
    assert_eq!(got.outcome.exit_code, 2);
    assert_eq!(
        got.stdout, b"a\x01b",
        "the command's own bytes are untouched"
    );
    assert!(
        fake.server
            .requests()
            .iter()
            .all(|r| r.is("POST", "/v1/sprites/hr-frames/exec")
                && r.header("sprites-api-version").is_none()
                && one(r, "frames").is_none()),
        "a pinned profile asks nothing and speaks only the shapes it names"
    );
}

#[tokio::test]
async fn sprites_files_round_trip_on_both_generations() {
    let fake = fake_sprites().await;
    let driver = SpritesDriver::new();
    let ctx = fake.ctx();
    let guest = tempfile::tempdir().expect("guest dir");
    let root = guest_root(&guest);
    let content = binary(300_000);

    // Sprites 1: the file calls.
    driver.create(&ctx, &bare("hr-one")).await.expect("create");
    fake.server.clear();
    let path = format!("{root}/one/deep/it's a file.bin");
    driver
        .upload(&ctx, "hr-one", &path, &content)
        .await
        .expect("upload");
    assert!(std::fs::read(&path).expect("on disk") == content);
    let call = fake.server.only("PUT", "/v1/sprites/hr-one/fs/write");
    assert_eq!(
        pairs(&call),
        vec![
            ("path".to_string(), path.clone()),
            ("mkdirParents".to_string(), "true".to_string())
        ]
    );
    assert!(call.body == content, "the body is the file, byte for byte");
    assert_eq!(
        call.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(call.header("sprites-api-version"), None);
    assert_eq!(fake.server.requests().len(), 1);
    let back = driver
        .download(&ctx, "hr-one", &path, 1 << 20)
        .await
        .expect("download");
    assert!(back == content);
    let call = fake.server.only("GET", "/v1/sprites/hr-one/fs/read");
    assert_eq!(pairs(&call), vec![("path".to_string(), path.clone())]);
    let over = driver
        .download(&ctx, "hr-one", &path, 1024)
        .await
        .expect_err("over the limit");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, "hr-one", &format!("{root}/nope"), 1024)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);

    // Sprites 2: a command that reads standard input writes the file, and `cat` reads it back.
    fake.state.lock().default_two = true;
    driver.create(&ctx, &bare("hr-two")).await.expect("create");
    fake.server.clear();
    // why: 3 MiB of every byte value crosses many frames and many output lines, and holds the bytes the older reply form uses as markers
    let big = binary(3 * 1024 * 1024);
    let path = format!("{root}/two/deep/it's a file.bin");
    driver
        .upload(&ctx, "hr-two", &path, &big)
        .await
        .expect("upload");
    assert!(std::fs::read(&path).expect("on disk") == big);
    assert!(
        fake.server
            .calls("PUT", "/v1/sprites/hr-two/fs/write")
            .is_empty(),
        "the Sprites 2 file call writes as root, so it is not used"
    );
    let call = fake.server.only("POST", "/v1/sprites/hr-two/exec");
    assert_eq!(call.header("sprites-api-version"), None);
    let cmd = all(&call, "cmd");
    assert_eq!(cmd.len(), 5);
    assert_eq!((cmd[0].as_str(), cmd[1].as_str()), ("sh", "-c"));
    assert_eq!((cmd[3].as_str(), cmd[4].as_str()), ("sh", path.as_str()));
    assert!(
        !cmd[2].contains(&root),
        "the path is an argument of the script, never part of it"
    );
    assert_eq!(one(&call, "path").as_deref(), Some("sh"));
    assert_eq!(one(&call, "stdin").as_deref(), Some("true"));
    assert_eq!(one(&call, "frames").as_deref(), Some("length"));
    assert!(call.body == big);
    let leftovers: Vec<String> = std::fs::read_dir(format!("{root}/two/deep"))
        .expect("folder")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.contains("helmroom-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    fake.server.clear();
    let back = driver
        .download(&ctx, "hr-two", &path, 4 * 1024 * 1024)
        .await
        .expect("download");
    assert_eq!(back.len(), big.len());
    assert!(back == big, "a binary file comes back byte for byte");
    let call = fake.server.only("POST", "/v1/sprites/hr-two/exec");
    assert_eq!(call.header("sprites-api-version"), Some(SPRITES_2));
    let body = call.json();
    assert_eq!(body["argv"][0], "sh");
    assert_eq!(body["argv"][4], json!(path));
    assert_eq!(body["output_encoding"], "base64");
    assert!(body.get("env").is_none());
    let over = driver
        .download(&ctx, "hr-two", &path, 1024 * 1024)
        .await
        .expect_err("over the limit");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, "hr-two", &format!("{root}/nope"), 1024)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);
    let folder = driver
        .download(&ctx, "hr-two", &format!("{root}/two"), 1024)
        .await
        .expect_err("a folder is not a file");
    assert_eq!(folder.code, ErrorCode::InvalidInput);

    let blocked = format!("{root}/two/deep/it's a file.bin/under-a-file");
    let err = driver
        .upload(&ctx, "hr-two", &blocked, b"x")
        .await
        .expect_err("cannot write under a file");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);

    // why: the older reply form is exact for the byte count this command prints
    fake.state.lock().ignore_frames = true;
    let small = format!("{root}/two/small.txt");
    driver
        .upload(&ctx, "hr-two", &small, b"small")
        .await
        .expect("upload with an unframed reply");
    assert_eq!(std::fs::read(&small).expect("on disk"), b"small");
    fake.state.lock().ignore_frames = false;

    // why: an API that does not say which generation a sprite is gets the Sprites 1 calls first; the sprite's own refusal then switches the driver over
    fake.state.lock().hide_backend = true;
    fake.server.clear();
    let fresh = SpritesDriver::new();
    assert_eq!(
        fresh
            .download(&ctx, "hr-two", &small, 1024)
            .await
            .expect("download after the refusal"),
        b"small"
    );
    fake.server.only("GET", "/v1/sprites/hr-two");
    fake.server.only("GET", "/v1/sprites/hr-two/fs/read");
    fake.server.only("POST", "/v1/sprites/hr-two/exec");
    fake.server.clear();
    fresh
        .upload(&ctx, "hr-two", &small, b"again")
        .await
        .expect("upload");
    assert_eq!(std::fs::read(&small).expect("on disk"), b"again");
    assert_eq!(
        fake.server.requests().len(),
        1,
        "what the refusal taught is remembered"
    );
}

#[tokio::test]
async fn sprites_refuses_unsafe_input_and_never_leaks_the_credential() {
    let fake = fake_sprites().await;
    let driver = SpritesDriver::new();
    let good = fake.ctx();
    driver
        .create(&good, &bare("hr-safe"))
        .await
        .expect("create");
    fake.server.clear();

    for bad_id in [
        "../hr-safe",
        "hr/safe",
        "hr safe",
        "",
        "hr-safe?x=1",
        "-rf",
        "a..b",
    ] {
        let err = driver.inspect(&good, bad_id).await.expect_err(bad_id);
        assert_eq!(err.code, ErrorCode::InvalidInput, "{bad_id}");
        assert!(driver.destroy(&good, bad_id).await.is_err());
        assert!(driver.snapshot(&good, bad_id, "snap").await.is_err());
        assert!(driver.restore(&good, bad_id, "v1").await.is_err());
        assert!(
            driver
                .expose_port(&good, bad_id, 8080, false)
                .await
                .is_err()
        );
        assert!(driver.upload(&good, bad_id, "/tmp/x", b"x").await.is_err());
        assert!(driver.download(&good, bad_id, "/tmp/x", 10).await.is_err());
        assert!(
            exec_collect(
                &driver,
                &good,
                bad_id,
                &ExecSpec::shell("true"),
                &CancelToken::new(),
                10
            )
            .await
            .is_err()
        );
        assert!(driver.create(&good, &bare(bad_id)).await.is_err());
        assert!(driver.snapshot(&good, "hr-safe", bad_id).await.is_err());
        assert!(driver.restore(&good, "hr-safe", bad_id).await.is_err());
    }
    for bad_path in [
        "relative/file",
        "/workspace/../etc/passwd",
        "/a/./b",
        "/a\\b",
        "",
    ] {
        assert!(
            driver
                .upload(&good, "hr-safe", bad_path, b"x")
                .await
                .is_err(),
            "{bad_path}"
        );
        assert!(
            driver
                .download(&good, "hr-safe", bad_path, 10)
                .await
                .is_err(),
            "{bad_path}"
        );
        let cwd = ExecSpec::shell("true").with_cwd(bad_path);
        if !bad_path.is_empty() {
            assert!(
                exec_collect(&driver, &good, "hr-safe", &cwd, &CancelToken::new(), 10)
                    .await
                    .is_err(),
                "{bad_path}"
            );
        }
    }
    let bad_env = ExecSpec {
        env: vec![("NOT A NAME".to_string(), "x".to_string())],
        ..ExecSpec::shell("true")
    };
    let err = exec_collect(
        &driver,
        &good,
        "hr-safe",
        &bad_env,
        &CancelToken::new(),
        1024,
    )
    .await
    .expect_err("bad variable name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        fake.server.requests().is_empty(),
        "nothing unsafe ever reaches the provider"
    );

    // why: a plain-http address off this machine would send the token in the clear
    for insecure in [
        "http://api.sprites.example.com/v1",
        "http://10.0.0.5:8080/v1",
        "http://169.254.169.254/latest",
        "ftp://127.0.0.1/",
        "https://user:pw@api.sprites.example.com/v1",
    ] {
        let bad = ctx(
            SandboxKind::FlySprites,
            insecure,
            SPRITES_TOKEN,
            &Value::Null,
        );
        let err = driver.create(&bad, &bare("x")).await.expect_err(insecure);
        assert!(
            matches!(
                err.code,
                ErrorCode::TransportInsecure | ErrorCode::InvalidInput
            ),
            "{insecure}: {err:?}"
        );
        assert!(
            driver
                .upload(&bad, "hr-safe", "/tmp/x", b"x")
                .await
                .is_err()
        );
        let report = driver
            .probe(&bad)
            .await
            .expect("probe reports, never throws");
        assert!(!report.ok, "{insecure}");
    }

    let odd = ctx(
        SandboxKind::FlySprites,
        &fake.api(),
        SPRITES_TOKEN,
        &json!({ "api_version": "3" }),
    );
    let err = driver
        .create(&odd, &bare("x"))
        .await
        .expect_err("api_version");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        driver
            .upload(&odd, "hr-safe", "/tmp/x", b"x")
            .await
            .is_err()
    );
    let report = driver.probe(&odd).await.expect("probe");
    assert!(!report.ok);
    assert!(fake.server.requests().is_empty());

    let wrong = ctx(
        SandboxKind::FlySprites,
        &fake.api(),
        "spr_tok_wrong_but_secret",
        &Value::Null,
    );
    let err = driver.create(&wrong, &bare("x")).await.expect_err("401");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("401"), "{}", err.message);
    assert!(
        !err.message.contains("spr_tok_wrong_but_secret") && !err.hint.contains("spr_tok_wrong"),
        "a provider that echoes the credential cannot make it appear in an error: {}",
        err.message
    );
    let err = exec_collect(
        &driver,
        &wrong,
        "hr-safe",
        &ExecSpec::shell("true"),
        &CancelToken::new(),
        10,
    )
    .await
    .expect_err("401");
    assert!(!err.message.contains("spr_tok_wrong_but_secret"));
    let report = driver.probe(&wrong).await.expect("probe");
    assert!(!report.ok);
    assert!(!report.detail.contains("spr_tok_wrong_but_secret"));

    let taken = driver
        .create(&good, &bare("hr-safe"))
        .await
        .expect_err("409");
    assert_eq!(taken.code, ErrorCode::Conflict);
    let none = DriverContext::new(
        super::support::profile(SandboxKind::FlySprites, &fake.api(), &Value::Null),
        None,
    );
    let err = driver
        .create(&none, &bare("x"))
        .await
        .expect_err("no token");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}
