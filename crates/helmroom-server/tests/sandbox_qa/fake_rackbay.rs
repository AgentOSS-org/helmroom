//! A stand-in Rackbay daemon: it speaks the `/v1` protocol and runs "guest" commands on this machine.
// why: the driver, the polling exec and the workspace sync are exercised end to end without a hypervisor; guest paths are plain temp folders on the host
#![allow(dead_code)]
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::support::{MockReply, MockServer, Recorded, mock_server_async};

pub const FAKE_TOKEN: &str = "rb_tok_fake_0123456789";

#[derive(Debug, Default)]
pub struct FakeState {
    pub vms: BTreeMap<String, Value>,
    next_id: u32,
    /// Folders put in front of `PATH` for every guest command, so a fake provider CLI is found.
    pub path_prefix: Vec<PathBuf>,
    /// Environment of the most recent guest command that was given any.
    pub last_env: Vec<(String, String)>,
    /// Every create and fork body, in order.
    pub created_with: Vec<Value>,
    pub destroyed: Vec<String>,
    /// When set, creating a VM fails with this message.
    pub fail_create: Option<String>,
    /// When set, creating a VM is answered with this status, content type and body, as a proxy in front of a provider would.
    pub create_reply: Option<(u16, String, Vec<u8>)>,
    /// When above zero, creating a VM and the first file call after it each take this many milliseconds.
    pub slow_ms: u64,
    slow_file_due: bool,
    /// When true, a copy is named by the rack and not as asked, like a provider whose fork call takes no name.
    pub fork_ignores_name: bool,
    /// Variables every guest command starts with, such as the `HOME` of the guest user.
    // why: guest commands run on this machine with a cleared environment, so a guest has no `HOME` until a test names a temp folder here; the home of whoever runs the tests must never stand in for a guest's
    pub guest_env: Vec<(String, String)>,
    /// When set, writing a file whose path ends like this fails, and the answer repeats what was sent.
    pub fail_writes_ending: Option<String>,
    /// When true, putting a VM back to a snapshot is answered with an error, as a provider does that loses the call half way.
    pub fail_restore: bool,
}

#[derive(Debug)]
pub struct FakeRackbay {
    pub server: MockServer,
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeRackbay {
    pub fn url(&self) -> &str {
        &self.server.url
    }

    pub fn vm_state(&self, vm_id: &str) -> Option<String> {
        self.state
            .lock()
            .vms
            .get(vm_id)
            .and_then(|vm| vm["state"].as_str().map(str::to_string))
    }

    pub fn vm_ids(&self) -> Vec<String> {
        self.state.lock().vms.keys().cloned().collect()
    }
}

fn error(status: u16, code: &str, message: &str) -> MockReply {
    MockReply::json(
        status,
        &json!({ "error": { "code": code, "message": message, "hint": "" } }),
    )
}

fn vm_record(id: &str, name: &str, body: &Value) -> Value {
    let cpu = body["cpu"].as_str().unwrap_or("shared:1");
    let cores: u64 = cpu
        .split(':')
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    json!({
        "id": id,
        "workspace_id": "default",
        "name": name,
        "state": "running",
        "epoch": 1,
        "image_id": body["image"].as_str().unwrap_or("img-default"),
        "parent_snapshot_id": null,
        "cpu_class": cpu.split(':').next().unwrap_or("shared"),
        "vcpu_millis": cores * 1000,
        "dedicated_core_count": 0,
        "dedicated_cores": [],
        "numa_node": null,
        "ram_mib": body["ram_mib"].as_u64().unwrap_or(1024),
        "overhead_mib": 64,
        "disk_mib": body["disk_mib"].as_u64().unwrap_or(4096),
        "egress_mode": body["egress"].as_str().unwrap_or("internet"),
        "egress_allowlist": [],
        "tap_name": null,
        "guest_ip": null,
        "vsock_cid": null,
        "storage_vol_id": "vol-1",
        "cgroup_path": "",
        "jail_dir": "",
        "vmm_pid": null,
        "owner_actor_type": "operator",
        "owner_actor_id": "test",
        "ttl_expires_at": null,
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
        "destroyed_at": null
    })
}

async fn exec(state: &Arc<Mutex<FakeState>>, body: &Value) -> MockReply {
    let cmd: Vec<String> = body["cmd"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some((program, args)) = cmd.split_first() else {
        return error(400, "E_INVALID_REQUEST", "cmd is empty");
    };
    let env: Vec<(String, String)> = body["env"]
        .as_array()
        .map(|pairs| {
            pairs
                .iter()
                .filter_map(|pair| {
                    Some((
                        pair.get(0)?.as_str()?.to_string(),
                        pair.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let (path, guest_env) = {
        let mut guard = state.lock();
        if !env.is_empty() {
            guard.last_env.clone_from(&env);
        }
        let guest_env = guard.guest_env.clone();
        let mut parts: Vec<String> = guard
            .path_prefix
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        parts.push(std::env::var("PATH").unwrap_or_default());
        (parts.join(":"), guest_env)
    };
    let mut command = tokio::process::Command::new(program);
    // why: a guest never sees the host's Helmroom session, so the fake starts each command from a clean slate
    command.args(args).env_clear().env("PATH", path);
    for (key, value) in guest_env.iter().chain(&env) {
        command.env(key, value);
    }
    if let Some(cwd) = body["cwd"].as_str() {
        command.current_dir(cwd);
    }
    let limit = body["max_output_bytes"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(16_384, |n| n.min(65_536));
    match command.output().await {
        Ok(output) => {
            let clip = |bytes: &[u8]| -> (String, usize) {
                let kept = bytes.len().min(limit);
                (
                    String::from_utf8_lossy(&bytes[..kept]).into_owned(),
                    bytes.len() - kept,
                )
            };
            let (stdout, out_cut) = clip(&output.stdout);
            let (stderr, err_cut) = clip(&output.stderr);
            MockReply::json(
                200,
                &json!({
                    "exec_id": "exec-1",
                    "exit_code": output.status.code().unwrap_or(137),
                    "timed_out": false,
                    "canceled": false,
                    "duration_ms": 1,
                    "stdout": stdout,
                    "stderr": stderr,
                    "stdout_truncated_bytes": out_cut,
                    "stderr_truncated_bytes": err_cut
                }),
            )
        }
        Err(err) => error(500, "E_INTERNAL", &format!("spawn failed: {err}")),
    }
}

fn files(body: &Value, fail_writes_ending: Option<&str>) -> MockReply {
    let path = body["path"].as_str().unwrap_or_default();
    match body["op"].as_str() {
        Some("write") => {
            let Ok(bytes) = base64::engine::general_purpose::STANDARD
                .decode(body["content_b64"].as_str().unwrap_or_default())
            else {
                return error(400, "E_INVALID_REQUEST", "content_b64 is not base64");
            };
            if fail_writes_ending.is_some_and(|ending| path.ends_with(ending)) {
                // why: a careless provider may repeat what it was sent, and that must never surface in an error
                return error(
                    500,
                    "E_INTERNAL",
                    &format!("could not store {}", String::from_utf8_lossy(&bytes)),
                );
            }
            if bytes.len() > 4 * 1024 * 1024 {
                return error(400, "E_INVALID_REQUEST", "file transfer exceeds 4 MiB");
            }
            if let Some(parent) = std::path::Path::new(path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(path, &bytes) {
                Ok(()) => MockReply::json(
                    200,
                    &json!({ "path": path, "bytes": bytes.len(), "sha256": "", "truncated": false }),
                ),
                Err(err) => error(500, "E_INTERNAL", &err.to_string()),
            }
        }
        Some("read") => match std::fs::read(path) {
            Ok(bytes) => {
                let max = body["max_bytes"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .map_or(4 * 1024 * 1024, |n| n.min(4 * 1024 * 1024));
                let kept = bytes.len().min(max);
                MockReply::json(
                    200,
                    &json!({
                        "path": path,
                        "bytes": kept,
                        "sha256": "",
                        "content_b64": base64::engine::general_purpose::STANDARD.encode(&bytes[..kept]),
                        "truncated": kept < bytes.len()
                    }),
                )
            }
            Err(_) => error(404, "E_NOT_FOUND", "no such file"),
        },
        _ => error(400, "E_INVALID_REQUEST", "unsupported file op"),
    }
}

async fn handle(state: Arc<Mutex<FakeState>>, request: Recorded) -> MockReply {
    if request.is("GET", "/healthz") {
        return MockReply::json(
            200,
            &json!({
                "ok": true, "status": "ok", "service": "rackbayd", "version": "0.9.0-test",
                "protocol_version": 1, "pid": 1, "boot_id": "boot", "binary_sha256": ""
            }),
        );
    }
    if request.header("x-rackbay-protocol") != Some("1") {
        return error(400, "E_PROTOCOL_MISMATCH", "protocol header missing");
    }
    let auth = request.header("authorization").unwrap_or_default();
    if auth != format!("Bearer {FAKE_TOKEN}") {
        // why: a real provider may echo what it was sent, and that must never surface in an error
        return error(
            401,
            "E_UNAUTHORIZED",
            &format!("rejected credential {auth}"),
        );
    }
    let body = request.json();
    let parts: Vec<&str> = request.path.trim_matches('/').split('/').collect();
    match (request.method.as_str(), parts.as_slice()) {
        ("GET", ["v1", "capacity"]) => MockReply::json(200, &json!({ "ok": true })),
        ("POST", ["v1", "vms"]) => {
            let mut guard = state.lock();
            if let Some((status, content_type, body)) = guard.create_reply.clone() {
                return MockReply::bytes(status, &content_type, body);
            }
            if let Some(message) = guard.fail_create.clone() {
                return error(409, "E_CAPACITY_EXCEEDED", &message);
            }
            if body["cpu"].as_str().is_none()
                || body["ram_mib"].as_u64().is_none()
                || body["disk_mib"].as_u64().is_none()
            {
                return error(
                    400,
                    "E_INVALID_REQUEST",
                    "cpu, ram_mib and disk_mib are required",
                );
            }
            guard.next_id += 1;
            let id = format!("vm-{:04}", guard.next_id);
            let name = body["name"].as_str().unwrap_or(&id).to_string();
            let record = vm_record(&id, &name, &body);
            guard.created_with.push(body.clone());
            guard.vms.insert(id, record.clone());
            guard.slow_file_due = guard.slow_ms > 0;
            MockReply::chunks(
                201,
                "application/json",
                vec![(guard.slow_ms, record.to_string().into_bytes())],
            )
        }
        ("GET", ["v1", "vms", id]) => match state.lock().vms.get(*id) {
            Some(record) => MockReply::json(200, record),
            None => error(404, "E_NOT_FOUND", "no such vm"),
        },
        ("DELETE", ["v1", "vms", id]) => {
            let mut guard = state.lock();
            if guard.vms.remove(*id).is_none() {
                return error(404, "E_NOT_FOUND", "no such vm");
            }
            guard.destroyed.push((*id).to_string());
            MockReply::json(200, &json!({ "destroyed": id }))
        }
        ("POST", ["v1", "vms", id, action]) => {
            let known = state.lock().vms.contains_key(*id);
            if !known {
                return error(404, "E_NOT_FOUND", "no such vm");
            }
            let set_state = |next: &str| {
                let mut guard = state.lock();
                let record = guard.vms.get_mut(*id).expect("vm");
                record["state"] = json!(next);
                record.clone()
            };
            match *action {
                "exec" => {
                    // why: Rackbay wakes a paused VM for a command
                    set_state("running");
                    exec(&state, &body).await
                }
                "files" => {
                    let (wait_ms, fail_writes_ending) = {
                        let mut guard = state.lock();
                        let due = std::mem::take(&mut guard.slow_file_due);
                        let wait_ms = if due { guard.slow_ms } else { 0 };
                        (wait_ms, guard.fail_writes_ending.clone())
                    };
                    if wait_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                    }
                    files(&body, fail_writes_ending.as_deref())
                }
                "pause" => MockReply::json(200, &set_state("paused")),
                "resume" => MockReply::json(200, &set_state("running")),
                "restore" => {
                    if state.lock().fail_restore {
                        return error(500, "E_INTERNAL", "restore did not finish");
                    }
                    MockReply::json(200, &set_state("running"))
                }
                "fork" => {
                    let mut guard = state.lock();
                    guard.next_id += 1;
                    let fork_id = format!("vm-{:04}", guard.next_id);
                    let mut record = guard.vms.get(*id).expect("vm").clone();
                    record["id"] = json!(fork_id);
                    record["name"] = if guard.fork_ignores_name {
                        json!(format!("copy-of-{id}"))
                    } else {
                        json!(body["name"].as_str().unwrap_or(&fork_id))
                    };
                    record["state"] = json!("running");
                    guard
                        .created_with
                        .push(json!({ "fork_of": id, "body": body }));
                    guard.vms.insert(fork_id, record.clone());
                    MockReply::json(201, &record)
                }
                "snapshots" => MockReply::json(
                    201,
                    &json!({
                        "id": "snap-0001",
                        "name": body["name"].as_str().unwrap_or("snap"),
                        "source_vm_id": id,
                        "source_vm_epoch": 1,
                        "kind": "disk",
                        "state": "ready",
                        "storage_vol_id": "vol-snap",
                        "digest_sha256": null
                    }),
                ),
                "ports" => {
                    let port = body["guest_port"].as_u64().unwrap_or(0);
                    MockReply::json(
                        201,
                        &json!({
                            "port": {
                                "id": "port-1", "vm_id": id, "guest_port": port,
                                "access_mode": if body["public"].as_bool() == Some(true) { "public" } else { "token" },
                                "preview_path": format!("/preview/{id}/{port}/"),
                                "created_at": "2026-01-01T00:00:00Z"
                            },
                            "preview_token": "pv_tok_1",
                            "preview_url_path": format!("/preview/{id}/{port}/")
                        }),
                    )
                }
                _ => error(404, "E_NOT_FOUND", "no such route"),
            }
        }
        _ => error(404, "E_NOT_FOUND", "no such route"),
    }
}

/// Starts the fake daemon on a loopback port.
pub async fn start() -> FakeRackbay {
    let state: Arc<Mutex<FakeState>> = Arc::default();
    let shared = Arc::clone(&state);
    let server = mock_server_async(move |request| handle(Arc::clone(&shared), request)).await;
    FakeRackbay { server, state }
}
