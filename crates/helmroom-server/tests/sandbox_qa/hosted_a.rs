//! The boat and E2B drivers against stand-in providers: exact requests, streaming commands, files and refusals.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use helmroom_core::ErrorCode;
use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind, SandboxState};
use helmroom_server::sandbox::boat::{BOAT_CONFIRM_DELETE_HEADER, BoatDriver};
use helmroom_server::sandbox::e2b::E2bDriver;
use helmroom_server::sandbox::{
    CancelToken, CreateSpec, DriverContext, ExecEvent, ExecOutcome, ExecSpec, SandboxDriver,
    exec_collect,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::support::{
    MockReply, MockServer, Recorded, ctx as driver_ctx, mock_server, profile, run,
};

const BOAT_KEY: &str = "boat_live_0123456789abcdefSECRET";
const BOAT_VM: &str = "bx_2345abcd";
const E2B_KEY: &str = "e2b_0123456789abcdef0123456789SECRET";
const E2B_VM: &str = "iabc123def456";
/// Ids that could add a path, a query or a host if a driver pasted them into an address.
const BAD_IDS: [&str; 8] = [
    "", "..", "../other", "a/b", "a b", "vm?x=1", ".hidden", "vm#frag",
];
/// How many driver verbs take a VM id; `refused_verbs` calls each of them once.
const VERBS: usize = 11;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn un_b64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .expect("base64")
}

fn query_value(recorded: &Recorded, key: &str) -> Option<String> {
    url::form_urlencoded::parse(recorded.query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn binary(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).expect("byte"))
        .collect()
}

/// Runs a command and notes when each piece of output arrived, so a test can tell streaming from one late lump.
async fn timed_run(
    driver: &dyn SandboxDriver,
    ctx: &DriverContext,
    vm_id: &str,
    spec: &ExecSpec,
) -> (
    ExecOutcome,
    Vec<(Duration, &'static str, Vec<u8>)>,
    Duration,
) {
    let (tx, mut rx) = mpsc::channel::<ExecEvent>(64);
    let cancel = CancelToken::new();
    let begun = Instant::now();
    let run = async move { driver.exec_stream(ctx, vm_id, spec, &tx, &cancel).await };
    let collect = async {
        let mut pieces = Vec::new();
        while let Some(event) = rx.recv().await {
            pieces.push(match event {
                ExecEvent::Stdout(bytes) => (begun.elapsed(), "out", bytes),
                ExecEvent::Stderr(bytes) => (begun.elapsed(), "err", bytes),
            });
        }
        pieces
    };
    let (outcome, pieces) = tokio::join!(run, collect);
    (outcome.expect("exec"), pieces, begun.elapsed())
}

/// Calls every verb that takes a VM id and counts the ones that were refused.
async fn refused_verbs(
    driver: &dyn SandboxDriver,
    ctx: &DriverContext,
    vm_id: &str,
    guest_path: &str,
) -> usize {
    let spec = CreateSpec::default();
    let command = ExecSpec::new(["true"]);
    let cancel = CancelToken::new();
    [
        driver.inspect(ctx, vm_id).await.is_err(),
        exec_collect(driver, ctx, vm_id, &command, &cancel, 1_024)
            .await
            .is_err(),
        driver.upload(ctx, vm_id, guest_path, b"x").await.is_err(),
        driver
            .download(ctx, vm_id, guest_path, 1_024)
            .await
            .is_err(),
        driver.destroy(ctx, vm_id).await.is_err(),
        driver.pause(ctx, vm_id).await.is_err(),
        driver.resume(ctx, vm_id).await.is_err(),
        driver.fork(ctx, vm_id, &spec).await.is_err(),
        driver.snapshot(ctx, vm_id, "snap").await.is_err(),
        driver.restore(ctx, vm_id, "snap").await.is_err(),
        driver.expose_port(ctx, vm_id, 3_000, false).await.is_err(),
    ]
    .into_iter()
    .filter(|refused| *refused)
    .count()
}

// ---------------------------------------------------------------------------------------------
// boat
// ---------------------------------------------------------------------------------------------

fn boat_ctx(server: &MockServer, extra: &Value) -> DriverContext {
    // why: boat's API lives under a path, so the tests keep one to prove ids are appended to it and never replace it
    driver_ctx(
        SandboxKind::Boat,
        &format!("{}/api/v1", server.url),
        BOAT_KEY,
        extra,
    )
}

fn boat_path(rest: &str) -> String {
    format!("/api/v1/sandboxes/{BOAT_VM}{rest}")
}

fn boat_sandbox(id: &str, name: &str, state: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "state": state,
        "url": format!("https://boat.dev/s/{id}"),
        "vcpu": 4,
        "memoryGB": 8,
        "type": "default",
    })
}

fn boat_error(status: u16, code: &str, details: &Value) -> MockReply {
    MockReply::json(
        status,
        &json!({
            "ok": false,
            "type": "sandbox.error",
            "status": status,
            "code": code,
            "message": format!("{code} happened"),
            "error": {
                "code": code,
                "message": format!("{code} happened"),
                "status": status,
                "details": details,
            },
            "requestId": "req_1",
        }),
    )
}

#[tokio::test]
async fn boat_requests_match_the_api_field_for_field() {
    let server = mock_server(|r| {
        let rest = r
            .path
            .strip_prefix(boat_path("").as_str())
            .map(str::to_string);
        match (r.method.as_str(), r.path.as_str(), rest.as_deref()) {
            ("GET", "/api/v1/sandboxes", _) => MockReply::json(
                200,
                &json!({ "ok": true, "type": "sandbox.list", "sandboxes": [] }),
            ),
            ("POST", "/api/v1/sandboxes", _) => {
                let name = r.json()["name"].as_str().unwrap_or("").to_string();
                MockReply::json(
                    202,
                    &json!({
                        "ok": true,
                        "type": "sandbox.created",
                        "status": "provisioning",
                        "sandbox": boat_sandbox(BOAT_VM, &name, "provisioning"),
                    }),
                )
            }
            ("GET", _, Some("")) => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "sandbox.info",
                    "sandbox": boat_sandbox(BOAT_VM, "hr-nova-cap", "idle"),
                }),
            ),
            ("POST", _, Some("/stop")) => MockReply::json(
                202,
                &json!({
                    "ok": true,
                    "type": "sandbox.stopping",
                    "id": BOAT_VM,
                    "status": "archiving",
                    "sandbox": null,
                }),
            ),
            ("POST", _, Some("/resume")) => MockReply::json(
                202,
                &json!({
                    "ok": true,
                    "type": "sandbox.resuming",
                    "id": BOAT_VM,
                    "status": "resuming",
                    "sandbox": boat_sandbox(BOAT_VM, "hr-nova-cap", "provisioning"),
                }),
            ),
            ("POST", _, Some("/fork")) => MockReply::json(
                202,
                &json!({
                    "ok": true,
                    "type": "sandbox.forking",
                    "id": "bx_9876wxyz",
                    "status": "forking",
                    "sandbox": boat_sandbox("bx_9876wxyz", "", "cloning"),
                }),
            ),
            ("POST", _, Some("/host")) => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "port.hosted",
                    "url": "https://3000-bx2345abcd.boat.dev/?_token=tok_preview",
                    "access": "private",
                }),
            ),
            ("DELETE", _, Some("")) => {
                MockReply::json(202, &json!({ "ok": true, "type": "sandbox.deleted" }))
            }
            ("PATCH", "/api/v1/sandboxes/bx_9876wxyz", _) => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "sandbox.updated",
                    "sandbox": boat_sandbox("bx_9876wxyz", "hr-nova-cap", "cloning"),
                }),
            ),
            _ => boat_error(404, "not_found", &json!({})),
        }
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);
    let bearer = format!("Bearer {BOAT_KEY}");

    assert_eq!(
        driver.capabilities(),
        SandboxCapabilities::for_kind(SandboxKind::Boat)
    );
    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    let listed = server.only("GET", "/api/v1/sandboxes");
    assert_eq!(listed.query, "limit=1");
    assert_eq!(listed.header("authorization"), Some(bearer.as_str()));

    let full = CreateSpec {
        name: "hr-nova-cap".to_string(),
        image: Some("golden-snapshot".to_string()),
        vcpu: Some(4),
        memory_mib: Some(8_192),
        disk_gib: Some(20),
        idle_pause_secs: Some(600),
        ttl_secs: Some(7_200),
        network_isolated: true,
        labels: vec![
            ("helmroom.mission".to_string(), "m-1".to_string()),
            ("not a boat label".to_string(), "dropped".to_string()),
        ],
    };
    let vm = driver.create(&ctx, &full).await.expect("create");
    assert_eq!(vm.vm_id, BOAT_VM);
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(
        vm.state,
        SandboxState::Starting,
        "create returns while boat still provisions"
    );
    assert_eq!((vm.vcpu, vm.memory_mib), (Some(4), Some(8_192)));
    assert_eq!(
        vm.preview_url.as_deref(),
        Some("https://boat.dev/s/bx_2345abcd")
    );
    let create = server.only("POST", "/api/v1/sandboxes");
    assert_eq!(create.header("authorization"), Some(bearer.as_str()));
    assert_eq!(
        create.json(),
        json!({
            "name": "hr-nova-cap",
            "ttlSeconds": 7200,
            "type": "default",
            "labels": { "helmroom.mission": "m-1" },
            "from": "golden-snapshot",
            "network": { "mode": "deny" },
        })
    );

    server.clear();
    let plain = CreateSpec {
        name: "plain".to_string(),
        ..CreateSpec::default()
    };
    driver.create(&ctx, &plain).await.expect("plain create");
    assert_eq!(
        server.only("POST", "/api/v1/sandboxes").json(),
        json!({ "name": "plain", "ttlSeconds": null }),
        "no lifetime on the profile means boat is told not to stop the sandbox on its own"
    );

    server.clear();
    let forced = boat_ctx(&server, &json!({ "type": "xlarge" }));
    driver.create(&forced, &full).await.expect("forced create");
    assert_eq!(
        server.only("POST", "/api/v1/sandboxes").json()["type"],
        "xlarge",
        "the profile's `type` setting wins over the size mapping"
    );
    let unknown = boat_ctx(&server, &json!({ "type": "gigantic" }));
    let refused = driver
        .create(&unknown, &full)
        .await
        .expect_err("unknown type");
    assert_eq!(refused.code, ErrorCode::InvalidInput);

    server.clear();
    let seen = driver.inspect(&ctx, BOAT_VM).await.expect("inspect");
    assert_eq!(seen.state, SandboxState::Running);
    assert_eq!(seen.name, "hr-nova-cap");
    let inspect = server.only("GET", &boat_path(""));
    assert!(inspect.query.is_empty() && inspect.body.is_empty());

    let paused = driver.pause(&ctx, BOAT_VM).await.expect("pause");
    assert_eq!(paused.vm_id, BOAT_VM);
    assert_eq!(paused.state, SandboxState::Stopped);
    assert!(server.only("POST", &boat_path("/stop")).body.is_empty());

    let resumed = driver.resume(&ctx, BOAT_VM).await.expect("resume");
    assert_eq!(resumed.state, SandboxState::Starting);
    assert!(server.only("POST", &boat_path("/resume")).body.is_empty());

    let copy = driver.fork(&ctx, BOAT_VM, &full).await.expect("fork");
    assert_eq!(copy.vm_id, "bx_9876wxyz");
    assert_eq!(copy.state, SandboxState::Starting);
    assert_eq!(
        server.only("POST", &boat_path("/fork")).json(),
        json!({
            "ttlSeconds": 7200,
            "type": "default",
            "labels": { "helmroom.mission": "m-1" },
            "network": { "mode": "deny" },
        }),
        "boat's fork call takes no name, so none is sent with it"
    );
    // The copy is named in a call of its own, and reported under the name that was asked for.
    assert_eq!(copy.name, "hr-nova-cap");
    let rename = server.only("PATCH", "/api/v1/sandboxes/bx_9876wxyz");
    assert_eq!(rename.json(), json!({ "name": "hr-nova-cap" }));
    assert_eq!(rename.header("authorization"), Some(bearer.as_str()));

    let port = driver
        .expose_port(&ctx, BOAT_VM, 3_000, false)
        .await
        .expect("expose");
    assert_eq!(
        port.url,
        "https://3000-bx2345abcd.boat.dev/?_token=tok_preview"
    );
    assert!(!port.public);
    assert_eq!(
        server.only("POST", &boat_path("/host")).json(),
        json!({ "port": 3000, "public": false })
    );

    driver.destroy(&ctx, BOAT_VM).await.expect("destroy");
    let delete = server.only("DELETE", &boat_path(""));
    assert_eq!(delete.header(BOAT_CONFIRM_DELETE_HEADER), Some(BOAT_VM));
    assert_eq!(delete.header("authorization"), Some(bearer.as_str()));

    server.clear();
    assert!(driver.snapshot(&ctx, BOAT_VM, "snap").await.is_err());
    assert!(driver.restore(&ctx, BOAT_VM, "snap").await.is_err());
    assert!(
        server.requests().is_empty(),
        "verbs outside boat's capabilities fail closed without a request"
    );
}

#[tokio::test]
async fn a_boat_copy_that_cannot_be_renamed_is_still_a_copy() {
    let server = mock_server(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", path) if path.ends_with("/fork") => {
            let named = if path.contains("bx_named0001") {
                "try-new-schema"
            } else {
                "swift-otter"
            };
            MockReply::json(
                202,
                &json!({
                    "ok": true,
                    "type": "sandbox.forking",
                    "id": "bx_9876wxyz",
                    "status": "forking",
                    "sandbox": boat_sandbox("bx_9876wxyz", named, "cloning"),
                }),
            )
        }
        ("PATCH", _) => boat_error(409, "sandbox_busy", &json!({})),
        _ => boat_error(404, "not_found", &json!({})),
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);
    let spec = CreateSpec {
        name: "try-new-schema".to_string(),
        ..CreateSpec::default()
    };

    let copy = driver.fork(&ctx, BOAT_VM, &spec).await.expect("fork");
    assert_eq!(copy.vm_id, "bx_9876wxyz");
    assert_eq!(
        copy.name, "swift-otter",
        "a refused rename leaves the copy with the name boat chose, and the fork still succeeds"
    );
    assert_eq!(
        server.calls("PATCH", "/api/v1/sandboxes/bx_9876wxyz").len(),
        1
    );

    // A copy boat already named as asked needs no second call.
    server.clear();
    let copy = driver
        .fork(&ctx, "bx_named0001", &spec)
        .await
        .expect("fork");
    assert_eq!(copy.name, "try-new-schema");
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.method != "PATCH"),
        "a copy that already has its name was renamed again"
    );
}

#[tokio::test]
async fn boat_resume_waits_out_a_stop_and_accepts_a_sandbox_that_already_runs() {
    let counter = AtomicUsize::new(0);
    let server = mock_server(move |r| {
        let saving = counter.load(Ordering::SeqCst) < 2;
        match (r.method.as_str(), r.path.as_str()) {
            ("POST", path) if path == boat_path("/resume") => {
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    boat_error(409, "sandbox_stopping", &json!({}))
                } else {
                    MockReply::json(
                        202,
                        &json!({
                            "ok": true,
                            "type": "sandbox.resuming",
                            "id": BOAT_VM,
                            "sandbox": boat_sandbox(BOAT_VM, "hr", "provisioning"),
                        }),
                    )
                }
            }
            ("GET", path) if path == boat_path("") => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "sandbox.info",
                    "sandbox": boat_sandbox(BOAT_VM, "hr", if saving { "archiving" } else { "ready" }),
                }),
            ),
            ("POST", "/api/v1/sandboxes/bx_running0/resume") => {
                boat_error(409, "sandbox_resuming", &json!({}))
            }
            ("GET", "/api/v1/sandboxes/bx_running0") => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "sandbox.info",
                    "sandbox": boat_sandbox("bx_running0", "hr", "provisioning"),
                }),
            ),
            ("POST", "/api/v1/sandboxes/bx_broken00/resume") => {
                boat_error(409, "resume_failed", &json!({}))
            }
            ("GET", "/api/v1/sandboxes/bx_broken00") => MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "sandbox.info",
                    "sandbox": boat_sandbox("bx_broken00", "hr", "error"),
                }),
            ),
            _ => boat_error(404, "not_found", &json!({})),
        }
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);

    let resumed = driver.resume(&ctx, BOAT_VM).await.expect("resume");
    assert_eq!(resumed.state, SandboxState::Starting);
    assert_eq!(
        server.calls("POST", &boat_path("/resume")).len(),
        2,
        "the resume is sent again once the stop has finished saving"
    );

    let already = driver
        .resume(&ctx, "bx_running0")
        .await
        .expect("already resuming");
    assert_eq!(already.state, SandboxState::Starting);

    let broken = driver
        .resume(&ctx, "bx_broken00")
        .await
        .expect_err("a failed sandbox stays an error");
    assert_eq!(broken.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn boat_exec_streams_detached_output_and_reports_the_exit_code() {
    const OUT: &str = "line 1\nline 2\nline 3\n";
    const ERR: &str = "warn: careful\n";
    let start_count = AtomicUsize::new(0);
    let poll_count = AtomicUsize::new(0);
    let server = mock_server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", path) if path == boat_path("/commands") => {
            if start_count.fetch_add(1, Ordering::SeqCst) == 0 {
                // The sandbox is still restoring its disk: boat says the command did not run and may be sent again.
                return boat_error(
                    409,
                    "sandbox_restoring",
                    &json!({ "retryable": true, "retryAfter": 0.2 }),
                );
            }
            MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "command.started",
                    "processId": 42,
                    "pid": 4242,
                    "commandId": "cmd_1",
                }),
            )
        }
        ("GET", path) if path == boat_path("/commands/42") => {
            // Output becomes available bit by bit; the reply holds only what lies past the offsets asked for.
            let (out_ready, err_ready, done, more) = match poll_count.fetch_add(1, Ordering::SeqCst)
            {
                0 => (7, 0, false, false),
                1 => (14, 0, false, true),
                _ => (OUT.len(), ERR.len(), true, false),
            };
            let offset = |key: &str, ready: usize| {
                query_value(r, key)
                    .and_then(|raw| raw.parse::<usize>().ok())
                    .unwrap_or(0)
                    .min(ready)
            };
            MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "command.status",
                    "status": if done { "exited" } else { "running" },
                    "running": !done,
                    "exitCode": if done { json!(3) } else { Value::Null },
                    "signal": null,
                    "stdout": OUT[offset("stdoutOffset", out_ready)..out_ready],
                    "stderr": ERR[offset("stderrOffset", err_ready)..err_ready],
                    "stdoutNextOffset": out_ready,
                    "stderrNextOffset": err_ready,
                    "more": more,
                }),
            )
        }
        _ => boat_error(404, "not_found", &json!({})),
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);

    let mut command = ExecSpec::new(["bash", "-lc", "make test"]).with_cwd("/home/user/my repo");
    command.env = vec![("HELMROOM_TOKEN".to_string(), "hr_tok_secret".to_string())];
    let (outcome, pieces, total) = timed_run(&driver, &ctx, BOAT_VM, &command).await;

    assert_eq!(outcome.exit_code, 3);
    assert!(!outcome.canceled && !outcome.timed_out);
    let shown: Vec<(&str, &[u8])> = pieces
        .iter()
        .map(|(_, stream, bytes)| (*stream, bytes.as_slice()))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("out", b"line 1\n".as_slice()),
            ("out", b"line 2\n".as_slice()),
            ("out", b"line 3\n".as_slice()),
            ("err", b"warn: careful\n".as_slice()),
        ],
        "every byte arrives once and in order"
    );
    assert!(
        total.saturating_sub(pieces[0].0) >= Duration::from_millis(200),
        "the first line is handed over while the command still runs, not with the rest at the end"
    );

    let launches = server.calls("POST", &boat_path("/commands"));
    assert_eq!(
        launches.len(),
        2,
        "the launch is repeated after the answer that says it did not run"
    );
    for launch in &launches {
        assert_eq!(
            launch.json(),
            json!({
                "command": "cd '/home/user/my repo' && bash -lc 'make test'",
                "detached": true,
                "env": { "HELMROOM_TOKEN": "hr_tok_secret" },
            }),
            "the token travels in boat's env field, never in the command text"
        );
    }
    let queries: Vec<String> = server
        .calls("GET", &boat_path("/commands/42"))
        .into_iter()
        .map(|call| call.query)
        .collect();
    assert_eq!(
        queries,
        vec![
            "stdoutOffset=0&stderrOffset=0",
            "stdoutOffset=7&stderrOffset=0",
            "stdoutOffset=14&stderrOffset=0",
        ]
    );
}

#[tokio::test]
async fn boat_exec_cancel_timeout_and_a_closed_reader_stop_the_command() {
    let server = mock_server(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", path) if path == boat_path("/commands") => MockReply::json(
            200,
            &json!({ "ok": true, "type": "command.started", "processId": 42, "pid": 4242 }),
        ),
        ("GET", path) if path == boat_path("/commands/42") => {
            let first = query_value(r, "stdoutOffset").as_deref() == Some("0");
            MockReply::json(
                200,
                &json!({
                    "ok": true,
                    "type": "command.status",
                    "status": "running",
                    "running": true,
                    "exitCode": null,
                    "stdout": if first { "started\n" } else { "" },
                    "stderr": "",
                    "stdoutNextOffset": 8,
                    "stderrNextOffset": 0,
                    "more": false,
                }),
            )
        }
        ("DELETE", path) if path == boat_path("/commands/42") => {
            MockReply::json(200, &json!({ "ok": true, "type": "command.stopped" }))
        }
        _ => boat_error(404, "not_found", &json!({})),
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);
    let forever = ExecSpec::new(["sleep", "600"]);

    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel.cancel();
        })
    };
    let begun = Instant::now();
    let stopped = exec_collect(&driver, &ctx, BOAT_VM, &forever, &cancel, 1 << 20)
        .await
        .expect("cancelled exec");
    stopper.await.expect("stopper");
    assert!(stopped.outcome.canceled);
    assert_eq!(stopped.stdout_text(), "started\n");
    assert!(
        begun.elapsed() < Duration::from_secs(5),
        "a cancel does not wait for the next poll"
    );
    assert_eq!(
        server.calls("DELETE", &boat_path("/commands/42")).len(),
        1,
        "cancelling stops the command inside the sandbox"
    );

    server.clear();
    let begun = Instant::now();
    let limited = ExecSpec::new(["sleep", "600"]).with_timeout(Duration::from_millis(700));
    let timed = run(&driver, &ctx, BOAT_VM, &limited).await;
    assert!(timed.outcome.timed_out && !timed.outcome.canceled);
    assert!(begun.elapsed() >= Duration::from_millis(700));
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert_eq!(server.calls("DELETE", &boat_path("/commands/42")).len(), 1);

    server.clear();
    let (tx, rx) = mpsc::channel::<ExecEvent>(4);
    drop(rx);
    let unread = driver
        .exec_stream(&ctx, BOAT_VM, &forever, &tx, &CancelToken::new())
        .await
        .expect("exec without a reader");
    assert!(
        unread.canceled,
        "a command nobody listens to is treated as cancelled"
    );
    assert_eq!(server.calls("DELETE", &boat_path("/commands/42")).len(), 1);

    server.clear();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let never = exec_collect(&driver, &ctx, BOAT_VM, &forever, &cancelled, 1 << 20)
        .await
        .expect("exec cancelled before it began");
    assert!(never.outcome.canceled);
    assert!(
        server.requests().is_empty(),
        "nothing is started for a turn that is already cancelled"
    );
}

#[tokio::test]
async fn boat_files_round_trip_binary_content_of_any_size() {
    let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
    let join_fails = Arc::new(AtomicBool::new(false));
    let (store, fail) = (Arc::clone(&files), Arc::clone(&join_fails));
    let server = mock_server(move |r| {
        let rest = r.path.strip_prefix(boat_path("").as_str()).unwrap_or("");
        match (r.method.as_str(), rest) {
            ("PUT", "/files") => {
                let body = r.json();
                let (Some(path), Some(content)) = (body["path"].as_str(), body["content"].as_str())
                else {
                    return boat_error(400, "invalid_request", &json!({}));
                };
                store.lock().insert(path.to_string(), un_b64(content));
                MockReply::json(200, &json!({ "ok": true, "type": "file.written" }))
            }
            ("GET", "/artifacts") => {
                let path = query_value(r, "path").unwrap_or_default();
                if path.contains("scoped") {
                    // An API key that may read files but not download artifacts.
                    return boat_error(403, "api_key_scope_forbidden", &json!({}));
                }
                match store.lock().get(&path) {
                    Some(bytes) => {
                        MockReply::bytes(200, "application/octet-stream", bytes.clone())
                    }
                    None => boat_error(404, "file_not_found", &json!({})),
                }
            }
            ("GET", "/files") => {
                let path = query_value(r, "path").unwrap_or_default();
                match store.lock().get(&path) {
                    Some(bytes) => MockReply::json(
                        200,
                        &json!({
                            "ok": true,
                            "type": "file.read",
                            "content": b64(bytes),
                            "encoding": "base64",
                            "size": bytes.len(),
                        }),
                    ),
                    None => boat_error(404, "file_not_found", &json!({})),
                }
            }
            ("POST", "/commands") => {
                // Stands in for the shell: joins the uploaded parts in name order.
                let mut store = store.lock();
                let mut parts: Vec<(String, Vec<u8>)> = store
                    .iter()
                    .filter(|(path, _)| path.starts_with("/tmp/.helmroom-up-"))
                    .map(|(path, bytes)| (path.clone(), bytes.clone()))
                    .collect();
                parts.sort();
                let joined: Vec<u8> = parts.into_iter().flat_map(|(_, bytes)| bytes).collect();
                store.insert("joined".to_string(), joined);
                let failed = fail.load(Ordering::SeqCst);
                MockReply::json(
                    200,
                    &json!({
                        "ok": true,
                        "type": "command.finished",
                        "exitCode": if failed { 1 } else { 0 },
                        "stdout": "",
                        "stderr": if failed { "cat: write error: No space left on device" } else { "" },
                        "timedOut": false,
                    }),
                )
            }
            _ => boat_error(404, "not_found", &json!({})),
        }
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);

    let small = binary(1_021);
    driver
        .upload(&ctx, BOAT_VM, "/home/user/data.bin", &small)
        .await
        .expect("upload");
    assert_eq!(
        server.only("PUT", &boat_path("/files")).json(),
        json!({ "path": "/home/user/data.bin", "content": b64(&small), "encoding": "base64" })
    );
    let back = driver
        .download(&ctx, BOAT_VM, "/home/user/data.bin", 1 << 20)
        .await
        .expect("download");
    assert_eq!(back, small, "binary content survives the round trip");
    assert_eq!(
        server.only("GET", &boat_path("/artifacts")).query,
        "path=%2Fhome%2Fuser%2Fdata.bin"
    );
    assert!(
        server.calls("GET", &boat_path("/files")).is_empty(),
        "the raw download is enough when it works"
    );

    let over = driver
        .download(&ctx, BOAT_VM, "/home/user/data.bin", 1_020)
        .await
        .expect_err("larger than the cap");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    assert!(over.message.contains("larger than 1020 bytes"));
    let missing = driver
        .download(&ctx, BOAT_VM, "/home/user/absent.bin", 1 << 20)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);

    server.clear();
    driver
        .upload(&ctx, BOAT_VM, "/home/user/scoped.bin", &small)
        .await
        .expect("upload scoped");
    let fallback = driver
        .download(&ctx, BOAT_VM, "/home/user/scoped.bin", 1 << 20)
        .await
        .expect("download through the file call");
    assert_eq!(fallback, small);
    assert_eq!(
        server.only("GET", &boat_path("/files")).query,
        "path=%2Fhome%2Fuser%2Fscoped.bin&encoding=base64"
    );

    // why: boat takes at most 5 MiB per file call, so a larger file has to arrive whole through several
    server.clear();
    let big = binary(9 * 1024 * 1024 + 123);
    driver
        .upload(&ctx, BOAT_VM, "/home/user/big file.bin", &big)
        .await
        .expect("large upload");
    let parts = server.calls("PUT", &boat_path("/files"));
    assert_eq!(parts.len(), 3);
    let part_paths: Vec<String> = parts
        .iter()
        .map(|part| part.json()["path"].as_str().expect("path").to_string())
        .collect();
    let dir = part_paths[0]
        .strip_suffix("/000000")
        .expect("numbered part")
        .to_string();
    let nonce = dir.strip_prefix("/tmp/.helmroom-up-").expect("part folder");
    assert!(nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        part_paths,
        vec![
            format!("{dir}/000000"),
            format!("{dir}/000001"),
            format!("{dir}/000002")
        ]
    );
    assert_eq!(
        server.only("POST", &boat_path("/commands")).json(),
        json!({
            "command": format!(
                "set -e; mkdir -p \"$(dirname '/home/user/big file.bin')\"; cat {dir}/000000 {dir}/000001 {dir}/000002 > '/home/user/big file.bin'.helmroom-tmp; mv '/home/user/big file.bin'.helmroom-tmp '/home/user/big file.bin'; rm -rf {dir}"
            ),
            "timeoutSeconds": 300,
        })
    );
    assert!(
        files.lock().get("joined") == Some(&big),
        "the parts join back into the file byte for byte"
    );

    join_fails.store(true, Ordering::SeqCst);
    let failed = driver
        .upload(&ctx, BOAT_VM, "/home/user/big file.bin", &big)
        .await
        .expect_err("join failed");
    assert!(failed.message.contains("No space left on device"));
}

#[tokio::test]
async fn boat_refuses_unsafe_input_and_never_leaks_the_key() {
    let server = mock_server(|r| {
        if r.path.ends_with("/bx_gone0000") {
            return boat_error(404, "sandbox_not_found", &json!({}));
        }
        if r.path.ends_with("/commands") {
            return boat_error(409, "machine_not_running", &json!({ "retryable": false }));
        }
        // A gateway that repeats the credential it was sent.
        let sent = r.header("authorization").unwrap_or("").to_string();
        MockReply::json(
            401,
            &json!({ "ok": false, "code": "unauthorized", "message": format!("invalid credentials: {sent}") }),
        )
    })
    .await;
    let driver = BoatDriver::new();
    let ctx = boat_ctx(&server, &Value::Null);

    let denied = driver
        .inspect(&ctx, BOAT_VM)
        .await
        .expect_err("rejected key");
    assert_eq!(denied.code, ErrorCode::ProviderUnavailable);
    assert!(denied.message.contains("HTTP 401"), "{}", denied.message);
    assert!(!denied.message.contains(BOAT_KEY), "{}", denied.message);
    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(!probe.ok);
    assert!(!probe.detail.contains(BOAT_KEY), "{}", probe.detail);

    let gone = driver
        .inspect(&ctx, "bx_gone0000")
        .await
        .expect_err("missing sandbox");
    assert_eq!(gone.code, ErrorCode::NotFound);
    driver
        .destroy(&ctx, "bx_gone0000")
        .await
        .expect("destroying a sandbox that is already gone succeeds");

    server.clear();
    let stopped = exec_collect(
        &driver,
        &ctx,
        BOAT_VM,
        &ExecSpec::new(["true"]),
        &CancelToken::new(),
        1_024,
    )
    .await
    .expect_err("no machine");
    assert_eq!(stopped.code, ErrorCode::Conflict);
    assert_eq!(
        server.calls("POST", &boat_path("/commands")).len(),
        1,
        "a 409 boat does not mark as safe to repeat is not sent again"
    );

    server.clear();
    for id in BAD_IDS {
        assert_eq!(
            refused_verbs(&driver, &ctx, id, "/home/user/f").await,
            VERBS,
            "{id:?}"
        );
    }
    for path in [
        "relative/file",
        "/home/user/../../etc/passwd",
        "/home/user/./f",
        "",
    ] {
        assert!(driver.upload(&ctx, BOAT_VM, path, b"x").await.is_err());
        assert!(driver.download(&ctx, BOAT_VM, path, 10).await.is_err());
        let command = ExecSpec::new(["true"]).with_cwd(path);
        assert!(
            exec_collect(&driver, &ctx, BOAT_VM, &command, &CancelToken::new(), 10)
                .await
                .is_err()
        );
    }
    let no_key = DriverContext::new(
        profile(
            SandboxKind::Boat,
            &format!("{}/api/v1", server.url),
            &Value::Null,
        ),
        None,
    );
    assert!(driver.inspect(&no_key, BOAT_VM).await.is_err());
    assert!(
        server.requests().is_empty(),
        "bad ids, bad paths and a missing key are refused before any request: {:?}",
        server.requests()
    );

    let plain_http = ctx_for_boat_at("http://boat.example.test/api/v1");
    let insecure = driver
        .inspect(&plain_http, BOAT_VM)
        .await
        .expect_err("plain http");
    assert_eq!(insecure.code, ErrorCode::TransportInsecure);
    let probe = driver.probe(&plain_http).await.expect("probe");
    assert!(
        !probe.ok,
        "the key is never sent over plain http to another machine"
    );
}

fn ctx_for_boat_at(endpoint: &str) -> DriverContext {
    driver_ctx(SandboxKind::Boat, endpoint, BOAT_KEY, &Value::Null)
}

// ---------------------------------------------------------------------------------------------
// E2B
// ---------------------------------------------------------------------------------------------

/// The control API and the sandbox's `envd` are served by one mock; `envd_url` points the driver at it.
fn e2b_ctx(server: &MockServer) -> DriverContext {
    driver_ctx(
        SandboxKind::E2b,
        &server.url,
        E2B_KEY,
        &json!({ "envd_url": server.url }),
    )
}

fn e2b_path(rest: &str) -> String {
    format!("/sandboxes/{E2B_VM}{rest}")
}

fn e2b_sandbox(id: &str, token: &str) -> Value {
    json!({
        "templateID": "tmpl0001",
        "sandboxID": id,
        "alias": "helmroom-base",
        "clientID": "client-1",
        "envdVersion": "0.4.2",
        "envdAccessToken": token,
        "domain": null,
        "cpuCount": 2,
        "memoryMB": 1024,
    })
}

fn e2b_detail(id: &str, state: &str, token: &str) -> Value {
    json!({
        "templateID": "tmpl0001",
        "sandboxID": id,
        "alias": "helmroom-base",
        "clientID": "client-1",
        "envdVersion": "0.4.2",
        "state": state,
        "cpuCount": 2,
        "memoryMB": 1024,
        "diskSizeMB": 5000,
        "metadata": { "name": "hr-nova-cap" },
        "envdAccessToken": token,
        "domain": "sandbox.example.dev",
        "startedAt": "2026-01-01T00:00:00Z",
        "endAt": "2026-01-01T01:00:00Z",
    })
}

fn e2b_error(status: u16, message: &str) -> MockReply {
    MockReply::json(status, &json!({ "code": status, "message": message }))
}

/// One Connect envelope: a flag byte, the length as a big-endian `u32`, then the JSON.
fn envelope(flags: u8, value: &Value) -> Vec<u8> {
    let payload = value.to_string().into_bytes();
    let mut out = vec![flags];
    out.extend_from_slice(&u32::try_from(payload.len()).expect("length").to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

fn open_envelope(bytes: &[u8]) -> (u8, Value) {
    assert!(bytes.len() >= 5, "an envelope has a five byte header");
    let length = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    assert_eq!(
        bytes.len(),
        5 + usize::try_from(length).expect("length"),
        "the header states the payload length"
    );
    (
        bytes[0],
        serde_json::from_slice(&bytes[5..]).expect("envelope json"),
    )
}

fn stdout_event(bytes: &[u8]) -> Vec<u8> {
    envelope(0, &json!({ "event": { "data": { "stdout": b64(bytes) } } }))
}

fn started_event(pid: u32) -> Vec<u8> {
    envelope(0, &json!({ "event": { "start": { "pid": pid } } }))
}

/// The command line a `Start` request asks for, as the mock reads it to pick its answer.
fn started_line(recorded: &Recorded) -> String {
    open_envelope(&recorded.body).1["process"]["args"][2]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn e2b_requests_match_the_api_field_for_field() {
    let state = AtomicBool::new(false);
    let server = mock_server(move |r| {
        let rest = r
            .path
            .strip_prefix(e2b_path("").as_str())
            .map(str::to_string);
        match (r.method.as_str(), r.path.as_str(), rest.as_deref()) {
            ("GET", "/v2/sandboxes", _) => MockReply::json(200, &json!([])),
            ("POST", "/v2/sandboxes", _) => {
                MockReply::json(201, &e2b_sandbox(E2B_VM, "envd_tok_created"))
            }
            ("GET", _, Some("")) => {
                let now = if state.load(Ordering::SeqCst) {
                    "paused"
                } else {
                    "running"
                };
                MockReply::json(200, &e2b_detail(E2B_VM, now, "envd_tok_created"))
            }
            ("POST", _, Some("/pause")) => {
                if state.swap(true, Ordering::SeqCst) {
                    e2b_error(409, "sandbox is already paused")
                } else {
                    MockReply::empty(204)
                }
            }
            ("POST", path, _) if path == format!("/v2/sandboxes/{E2B_VM}/connect") => {
                state.store(false, Ordering::SeqCst);
                MockReply::json(201, &e2b_sandbox(E2B_VM, "envd_tok_resumed"))
            }
            ("POST", _, Some("/fork")) => MockReply::json(
                201,
                &json!([{ "sandbox": e2b_sandbox("ifork00000001", "envd_tok_fork") }]),
            ),
            ("POST", "/sandboxes/ifull00000001/fork", _) => MockReply::json(
                201,
                &json!([{ "error": { "code": 500, "message": "no capacity left on the node" } }]),
            ),
            ("POST", _, Some("/snapshots")) => MockReply::json(
                201,
                &json!({ "snapshotID": "team/hr-snap:default", "names": ["team/hr-snap:default"] }),
            ),
            ("DELETE", _, Some("")) => MockReply::empty(204),
            _ => e2b_error(404, "not found"),
        }
    })
    .await;
    let driver = E2bDriver::new();
    let ctx = e2b_ctx(&server);

    assert_eq!(
        driver.capabilities(),
        SandboxCapabilities::for_kind(SandboxKind::E2b)
    );
    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    let listed = server.only("GET", "/v2/sandboxes");
    assert_eq!(listed.query, "limit=1");
    assert_eq!(listed.header("x-api-key"), Some(E2B_KEY));
    assert_eq!(listed.header("authorization"), None);

    let full = CreateSpec {
        name: "hr-nova-cap".to_string(),
        image: Some("helmroom-base".to_string()),
        vcpu: Some(2),
        memory_mib: Some(1_024),
        disk_gib: Some(20),
        idle_pause_secs: Some(600),
        ttl_secs: Some(86_400),
        network_isolated: true,
        labels: vec![("helmroom.mission".to_string(), "m-1".to_string())],
    };
    let vm = driver.create(&ctx, &full).await.expect("create");
    assert_eq!(vm.vm_id, E2B_VM);
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(vm.state, SandboxState::Running);
    assert_eq!((vm.vcpu, vm.memory_mib), (Some(2), Some(1_024)));
    let create = server.only("POST", "/v2/sandboxes");
    assert_eq!(create.header("x-api-key"), Some(E2B_KEY));
    assert_eq!(
        create.json(),
        json!({
            "templateID": "helmroom-base",
            "timeout": 600,
            "autoPause": true,
            "allow_internet_access": false,
            "metadata": { "name": "hr-nova-cap", "helmroom.mission": "m-1" },
            "cpuCount": 2,
            "memoryMB": 1024,
        }),
        "with an idle pause the one E2B timer is the idle time and pauses instead of ending the sandbox"
    );

    // why: create answered without a domain, so the address falls back to E2B's public one, and it costs no request
    server.clear();
    let port = driver
        .expose_port(&ctx, E2B_VM, 3_000, false)
        .await
        .expect("expose");
    assert_eq!(port.url, "https://3000-iabc123def456.e2b.app");
    assert_eq!(port.port, 3_000);
    assert!(
        port.public,
        "E2B port addresses are open to whoever has them"
    );
    assert!(server.requests().is_empty());

    let plain = CreateSpec {
        name: "plain".to_string(),
        ..CreateSpec::default()
    };
    driver.create(&ctx, &plain).await.expect("plain create");
    assert_eq!(
        server.only("POST", "/v2/sandboxes").json(),
        json!({
            "templateID": "base",
            "timeout": 3600,
            "autoPause": false,
            "allow_internet_access": true,
            "metadata": { "name": "plain" },
        })
    );
    server.clear();
    let fixed_life = CreateSpec {
        ttl_secs: Some(7_200),
        ..plain.clone()
    };
    driver.create(&ctx, &fixed_life).await.expect("ttl create");
    let body = server.only("POST", "/v2/sandboxes").json();
    assert_eq!(
        (&body["timeout"], &body["autoPause"]),
        (&json!(7200), &json!(false))
    );

    server.clear();
    let seen = driver.inspect(&ctx, E2B_VM).await.expect("inspect");
    assert_eq!(seen.state, SandboxState::Running);
    assert_eq!(seen.name, "hr-nova-cap");
    assert_eq!(
        (seen.vcpu, seen.memory_mib, seen.disk_gib),
        (Some(2), Some(1_024), Some(5))
    );
    let inspect = server.only("GET", &e2b_path(""));
    assert_eq!(inspect.header("x-api-key"), Some(E2B_KEY));
    assert!(inspect.query.is_empty() && inspect.body.is_empty());

    // The detail carried the sandbox's real domain, which now replaces the fallback.
    let port = driver
        .expose_port(&ctx, E2B_VM, 8_080, true)
        .await
        .expect("expose");
    assert_eq!(port.url, "https://8080-iabc123def456.sandbox.example.dev");

    let first = driver.pause(&ctx, E2B_VM).await.expect("pause");
    assert_eq!(first.state, SandboxState::Paused);
    let again = driver
        .pause(&ctx, E2B_VM)
        .await
        .expect("pausing a paused sandbox succeeds");
    assert_eq!(again.state, SandboxState::Paused);
    let pauses = server.calls("POST", &e2b_path("/pause"));
    assert_eq!(pauses.len(), 2);
    assert!(pauses[0].body.is_empty());
    assert_eq!(
        driver.inspect(&ctx, E2B_VM).await.expect("inspect").state,
        SandboxState::Paused
    );

    let resumed = driver.resume(&ctx, E2B_VM).await.expect("resume");
    assert_eq!(resumed.vm_id, E2B_VM);
    assert_eq!(resumed.state, SandboxState::Running);
    let connect_path = format!("/v2/sandboxes/{E2B_VM}/connect");
    assert_eq!(
        server.only("POST", &connect_path).json(),
        json!({ "timeout": 3600 })
    );
    server.clear();
    let mut idle_profile = profile(SandboxKind::E2b, &server.url, &Value::Null);
    idle_profile.idle_pause_secs = Some(900);
    let idle_ctx = DriverContext::new(idle_profile, Some(E2B_KEY.to_string()));
    driver.resume(&idle_ctx, E2B_VM).await.expect("resume");
    assert_eq!(
        server.only("POST", &connect_path).json(),
        json!({ "timeout": 900 }),
        "a resumed sandbox gets the profile's idle time again"
    );

    let copy = driver.fork(&ctx, E2B_VM, &plain).await.expect("fork");
    assert_eq!(copy.vm_id, "ifork00000001");
    assert_eq!(copy.name, "plain");
    assert_eq!(copy.state, SandboxState::Running);
    assert_eq!(
        server.only("POST", &e2b_path("/fork")).json(),
        json!({ "timeout": 3600, "count": 1 })
    );
    let full_node = driver
        .fork(&ctx, "ifull00000001", &plain)
        .await
        .expect_err("fork that did not start");
    assert_eq!(full_node.code, ErrorCode::ProviderUnavailable);
    assert!(full_node.message.contains("no capacity left on the node"));

    let snapshot = driver
        .snapshot(&ctx, E2B_VM, "hr-snap")
        .await
        .expect("snapshot");
    assert_eq!(snapshot.snapshot_id, "team/hr-snap:default");
    assert_eq!(snapshot.name, "team/hr-snap:default");
    assert_eq!(
        server.only("POST", &e2b_path("/snapshots")).json(),
        json!({ "name": "hr-snap" })
    );

    driver.destroy(&ctx, E2B_VM).await.expect("destroy");
    let delete = server.only("DELETE", &e2b_path(""));
    assert_eq!(delete.header("x-api-key"), Some(E2B_KEY));

    server.clear();
    assert!(
        driver
            .restore(&ctx, E2B_VM, "team/hr-snap:default")
            .await
            .is_err()
    );
    assert!(
        server.requests().is_empty(),
        "E2B cannot roll a sandbox back in place, so restore fails closed without a request"
    );
}

#[tokio::test]
async fn e2b_exec_streams_connect_envelopes_and_reports_the_exit_code() {
    let mut stream = started_event(4_242);
    stream.extend(stdout_event(b"line 1\n"));
    // Cut inside the next envelope's header, then inside a later payload: pieces never line up with envelopes.
    let first_cut = stream.len() + 3;
    stream.extend(stdout_event(b"line 2\n"));
    stream.extend(envelope(0, &json!({ "event": { "keepalive": {} } })));
    stream.extend(envelope(
        0,
        &json!({ "event": { "data": { "stderr": b64(b"warn: careful\n") } } }),
    ));
    let second_cut = stream.len() + 9;
    stream.extend(stdout_event(&[0, 255, 10]));
    stream.extend(envelope(
        0,
        &json!({ "event": { "end": { "exitCode": 7, "exited": true, "status": "exit status 7" } } }),
    ));
    stream.extend(envelope(2, &json!({})));
    let pieces = vec![
        (0, stream[..2].to_vec()),
        (150, stream[2..first_cut].to_vec()),
        (150, stream[first_cut..second_cut].to_vec()),
        (150, stream[second_cut..].to_vec()),
    ];

    let server = mock_server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", path) if path == e2b_path("") => {
            MockReply::json(200, &e2b_detail(E2B_VM, "running", "envd_tok_1"))
        }
        ("POST", path) if path == e2b_path("/timeout") => MockReply::empty(204),
        ("POST", "/process.Process/Start") => match started_line(r).as_str() {
            "exec make test" => MockReply::chunks(200, "application/connect+json", pieces.clone()),
            "exec refused" => MockReply::bytes(
                200,
                "application/connect+json",
                envelope(
                    2,
                    &json!({ "error": { "code": "invalid_argument", "message": "cwd '/home/user/repo' does not exist" } }),
                ),
            ),
            _ => {
                // The stream breaks off before the command reports how it ended.
                let mut cut_short = started_event(99);
                cut_short.extend(stdout_event(b"partial"));
                MockReply::bytes(200, "application/connect+json", cut_short)
            }
        },
        ("POST", "/process.Process/SendSignal") => MockReply::json(200, &json!({})),
        _ => e2b_error(404, "not found"),
    })
    .await;
    let driver = E2bDriver::new();
    let ctx = e2b_ctx(&server);

    let mut command = ExecSpec::new(["make", "test"]).with_cwd("/home/user/repo");
    command.env = vec![("HELMROOM_TOKEN".to_string(), "hr_tok_secret".to_string())];
    let (outcome, shown, total) = timed_run(&driver, &ctx, E2B_VM, &command).await;

    assert_eq!(outcome.exit_code, 7);
    assert!(!outcome.canceled && !outcome.timed_out);
    let output: Vec<(&str, &[u8])> = shown
        .iter()
        .map(|(_, stream, bytes)| (*stream, bytes.as_slice()))
        .collect();
    assert_eq!(
        output,
        vec![
            ("out", b"line 1\n".as_slice()),
            ("out", b"line 2\n".as_slice()),
            ("err", b"warn: careful\n".as_slice()),
            ("out", [0u8, 255, 10].as_slice()),
        ],
        "every envelope is decoded once and in order, however the stream was cut"
    );
    assert!(
        total.saturating_sub(shown[0].0) >= Duration::from_millis(200),
        "the first line is handed over while the command still runs, not with the rest at the end"
    );

    let start = server.only("POST", "/process.Process/Start");
    assert_eq!(
        start.header("content-type"),
        Some("application/connect+json")
    );
    assert_eq!(start.header("connect-protocol-version"), Some("1"));
    assert_eq!(start.header("x-access-token"), Some("envd_tok_1"));
    assert_eq!(start.header("e2b-sandbox-id"), Some(E2B_VM));
    assert_eq!(start.header("e2b-sandbox-port"), Some("49983"));
    assert_eq!(
        start.header("authorization"),
        Some(format!("Basic {}", b64(b"user:")).as_str()),
        "the guest user is named the way envd expects"
    );
    assert_eq!(
        start.header("x-api-key"),
        None,
        "the API key is for the control API only and never goes to the sandbox"
    );
    assert!(start.query.is_empty());
    assert_eq!(
        open_envelope(&start.body),
        (
            0,
            json!({
                "process": {
                    "cmd": "/bin/bash",
                    "args": ["-l", "-c", "exec make test"],
                    "envs": { "HELMROOM_TOKEN": "hr_tok_secret" },
                    "cwd": "/home/user/repo",
                },
                "stdin": false,
            })
        ),
        "the token travels in envd's envs field, never in the command line"
    );
    let renewals = server.calls("POST", &e2b_path("/timeout"));
    assert!(
        !renewals.is_empty(),
        "a running command pushes the sandbox's timer back"
    );
    assert_eq!(renewals[0].json(), json!({ "timeout": 3600 }));
    assert_eq!(renewals[0].header("x-api-key"), Some(E2B_KEY));

    server.clear();
    let root_ctx = ctx_for_e2b(
        &server,
        &json!({ "envd_url": server.url, "user": "root" }),
        None,
    );
    run(&driver, &root_ctx, E2B_VM, &command).await;
    assert_eq!(
        server
            .only("POST", "/process.Process/Start")
            .header("authorization"),
        Some(format!("Basic {}", b64(b"root:")).as_str())
    );

    let refused = exec_collect(
        &driver,
        &ctx,
        E2B_VM,
        &ExecSpec::new(["refused"]),
        &CancelToken::new(),
        1_024,
    )
    .await
    .expect_err("envd refused the command");
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(
        refused.message.contains("does not exist"),
        "{}",
        refused.message
    );

    server.clear();
    let broken = exec_collect(
        &driver,
        &ctx,
        E2B_VM,
        &ExecSpec::new(["vanish"]),
        &CancelToken::new(),
        1_024,
    )
    .await
    .expect_err("the stream ended early");
    assert_eq!(broken.code, ErrorCode::ProviderUnavailable);
    assert_eq!(
        server.only("POST", "/process.Process/SendSignal").json(),
        json!({ "process": { "pid": 99 }, "signal": "SIGNAL_SIGKILL" }),
        "a command reported as failed is not left running in the sandbox"
    );
}

fn ctx_for_e2b(server: &MockServer, extra: &Value, ttl_secs: Option<u64>) -> DriverContext {
    let mut profile = profile(SandboxKind::E2b, &server.url, extra);
    profile.ttl_secs = ttl_secs;
    DriverContext::new(profile, Some(E2B_KEY.to_string()))
}

#[tokio::test]
async fn e2b_exec_cancel_timeout_and_a_closed_reader_kill_the_process() {
    let server = mock_server(|r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", path) if path == e2b_path("") => {
            MockReply::json(200, &e2b_detail(E2B_VM, "running", "envd_tok_1"))
        }
        ("POST", path) if path == e2b_path("/timeout") => MockReply::empty(204),
        ("POST", "/process.Process/Start") => {
            let mut begun = started_event(4_242);
            begun.extend(stdout_event(b"started\n"));
            // The command prints one line and then runs on for a minute.
            let end = envelope(
                0,
                &json!({ "event": { "end": { "exited": true, "status": "exit status 0" } } }),
            );
            MockReply::chunks(
                200,
                "application/connect+json",
                vec![(0, begun), (60_000, end)],
            )
        }
        ("POST", "/process.Process/SendSignal") => MockReply::json(200, &json!({})),
        _ => e2b_error(404, "not found"),
    })
    .await;
    let driver = E2bDriver::new();
    let ctx = e2b_ctx(&server);
    let forever = ExecSpec::new(["sleep", "600"]);
    let kill = json!({ "process": { "pid": 4242 }, "signal": "SIGNAL_SIGKILL" });

    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            cancel.cancel();
        })
    };
    let begun = Instant::now();
    let stopped = exec_collect(&driver, &ctx, E2B_VM, &forever, &cancel, 1 << 20)
        .await
        .expect("cancelled exec");
    stopper.await.expect("stopper");
    assert!(stopped.outcome.canceled);
    assert_eq!(stopped.stdout_text(), "started\n");
    assert!(
        begun.elapsed() < Duration::from_secs(5),
        "a cancel returns at once instead of waiting for the command"
    );
    let signal = server.only("POST", "/process.Process/SendSignal");
    assert_eq!(
        signal.json(),
        kill,
        "cancelling kills the process in the sandbox"
    );
    assert_eq!(signal.header("content-type"), Some("application/json"));
    assert_eq!(signal.header("connect-protocol-version"), Some("1"));
    assert_eq!(signal.header("x-access-token"), Some("envd_tok_1"));
    assert_eq!(signal.header("x-api-key"), None);

    server.clear();
    let begun = Instant::now();
    let limited = ExecSpec::new(["sleep", "600"]).with_timeout(Duration::from_millis(500));
    let timed = run(&driver, &ctx, E2B_VM, &limited).await;
    assert!(timed.outcome.timed_out && !timed.outcome.canceled);
    assert_eq!(timed.stdout_text(), "started\n");
    assert!(begun.elapsed() >= Duration::from_millis(500));
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert_eq!(
        server.only("POST", "/process.Process/SendSignal").json(),
        kill
    );

    server.clear();
    let (tx, rx) = mpsc::channel::<ExecEvent>(4);
    drop(rx);
    let unread = driver
        .exec_stream(&ctx, E2B_VM, &forever, &tx, &CancelToken::new())
        .await
        .expect("exec without a reader");
    assert!(
        unread.canceled,
        "a command nobody listens to is treated as cancelled"
    );
    assert_eq!(
        server.only("POST", "/process.Process/SendSignal").json(),
        kill
    );

    // why: a fixed lifetime is a promise that the sandbox ends on time, so a command must not push it back
    server.clear();
    let fixed_life = ctx_for_e2b(&server, &json!({ "envd_url": server.url }), Some(7_200));
    let timed = run(&driver, &fixed_life, E2B_VM, &limited).await;
    assert!(timed.outcome.timed_out);
    assert!(server.calls("POST", &e2b_path("/timeout")).is_empty());
}

/// The file content inside a one-part `multipart/form-data` body.
fn multipart_content(recorded: &Recorded) -> Option<Vec<u8>> {
    let boundary = recorded
        .header("content-type")?
        .strip_prefix("multipart/form-data; boundary=")?;
    let start = recorded.body.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let tail = format!("\r\n--{boundary}--\r\n");
    let end = recorded.body.len().checked_sub(tail.len())?;
    (start <= end && recorded.body.ends_with(tail.as_bytes()))
        .then(|| recorded.body[start..end].to_vec())
}

#[tokio::test]
async fn e2b_files_round_trip_and_a_refused_access_token_is_fetched_again() {
    const STALE: &str = "envd_tok_stale_0001";
    const FRESH: &str = "envd_tok_fresh_0002";
    const WRONG: &str = "envd_tok_wrong_0003";
    let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
    let detail_count = AtomicUsize::new(0);
    let store = Arc::clone(&files);
    let server = mock_server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", path) if path == e2b_path("") => {
            // The sandbox was paused and resumed elsewhere, so the token the driver first saw stopped working.
            let token = if detail_count.fetch_add(1, Ordering::SeqCst) == 0 {
                STALE
            } else {
                FRESH
            };
            MockReply::json(200, &e2b_detail(E2B_VM, "running", token))
        }
        ("GET", "/sandboxes/ilocked000001") => {
            MockReply::json(200, &e2b_detail("ilocked000001", "running", WRONG))
        }
        (_, "/files") => {
            let sent = r.header("x-access-token").unwrap_or("");
            if sent != FRESH {
                return e2b_error(401, &format!("access token {sent} is not valid"));
            }
            let path = query_value(r, "path").unwrap_or_default();
            if r.method == "POST" {
                let Some(content) = multipart_content(r) else {
                    return e2b_error(400, "not a multipart upload");
                };
                store.lock().insert(path, content);
                return MockReply::json(200, &json!([{ "name": "data.bin", "type": "file" }]));
            }
            match store.lock().get(&path) {
                Some(bytes) => MockReply::bytes(200, "application/octet-stream", bytes.clone()),
                None => e2b_error(404, "file not found"),
            }
        }
        _ => e2b_error(404, "not found"),
    })
    .await;
    let driver = E2bDriver::new();
    let ctx = e2b_ctx(&server);

    // The driver learns the first token here and keeps it for later calls.
    driver.inspect(&ctx, E2B_VM).await.expect("inspect");
    let content = binary(300_007);
    driver
        .upload(&ctx, E2B_VM, "/home/user/my data.bin", &content)
        .await
        .expect("upload");
    let uploads = server.calls("POST", "/files");
    assert_eq!(uploads.len(), 2, "the refused upload is sent once more");
    assert_eq!(uploads[0].header("x-access-token"), Some(STALE));
    assert_eq!(uploads[1].header("x-access-token"), Some(FRESH));
    assert_eq!(
        server.calls("GET", &e2b_path("")).len(),
        2,
        "one more read of the sandbox fetched the new token"
    );
    let upload = &uploads[1];
    assert_eq!(
        upload.query,
        "path=%2Fhome%2Fuser%2Fmy+data.bin&username=user"
    );
    assert_eq!(upload.header("x-api-key"), None);
    assert_eq!(upload.header("e2b-sandbox-id"), Some(E2B_VM));
    let head = String::from_utf8_lossy(&upload.body[..200.min(upload.body.len())]).to_string();
    assert!(
        head.contains("name=\"file\"; filename=\"my data.bin\""),
        "{head}"
    );
    assert!(
        files.lock().get("/home/user/my data.bin") == Some(&content),
        "the sandbox got the file byte for byte"
    );

    server.clear();
    let back = driver
        .download(&ctx, E2B_VM, "/home/user/my data.bin", 1 << 20)
        .await
        .expect("download");
    assert_eq!(back, content, "binary content survives the round trip");
    let download = server.only("GET", "/files");
    assert_eq!(
        download.query,
        "path=%2Fhome%2Fuser%2Fmy+data.bin&username=user"
    );
    assert_eq!(download.header("x-access-token"), Some(FRESH));
    assert_eq!(
        server.requests().len(),
        1,
        "the token is remembered, so a file costs one request"
    );

    let over = driver
        .download(&ctx, E2B_VM, "/home/user/my data.bin", 300_006)
        .await
        .expect_err("larger than the cap");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    assert!(over.message.contains("larger than 300006 bytes"));
    let missing = driver
        .download(&ctx, E2B_VM, "/home/user/absent.bin", 1 << 20)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);

    // A token that never works: the first try fetched it fresh, the second fetches it again, and both give up.
    server.clear();
    for attempt in 0..2 {
        let locked = driver
            .upload(&ctx, "ilocked000001", "/home/user/f", b"x")
            .await
            .expect_err("refused token");
        assert_eq!(
            locked.code,
            ErrorCode::ProviderUnavailable,
            "attempt {attempt}"
        );
        assert!(locked.message.contains("HTTP 401"), "{}", locked.message);
        assert!(
            !locked.message.contains(WRONG) && !locked.message.contains(E2B_KEY),
            "neither the access token nor the API key shows up in an error: {}",
            locked.message
        );
    }
    assert_eq!(server.calls("POST", "/files").len(), 3);
}

#[tokio::test]
async fn e2b_refuses_unsafe_input_and_never_leaks_the_key() {
    let server = mock_server(|r| {
        if r.path.ends_with("/igone00000001") {
            return e2b_error(404, "sandbox not found");
        }
        // A gateway that repeats the credential it was sent.
        let sent = r.header("x-api-key").unwrap_or("").to_string();
        e2b_error(401, &format!("invalid API key: {sent}"))
    })
    .await;
    let driver = E2bDriver::new();
    let ctx = e2b_ctx(&server);

    let denied = driver
        .inspect(&ctx, E2B_VM)
        .await
        .expect_err("rejected key");
    assert_eq!(denied.code, ErrorCode::ProviderUnavailable);
    assert!(denied.message.contains("HTTP 401"), "{}", denied.message);
    assert!(!denied.message.contains(E2B_KEY), "{}", denied.message);
    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(!probe.ok);
    assert!(!probe.detail.contains(E2B_KEY), "{}", probe.detail);
    let create = driver
        .create(&ctx, &CreateSpec::default())
        .await
        .expect_err("rejected key");
    assert!(!create.message.contains(E2B_KEY), "{}", create.message);

    let gone = driver
        .inspect(&ctx, "igone00000001")
        .await
        .expect_err("missing sandbox");
    assert_eq!(gone.code, ErrorCode::NotFound);
    driver
        .destroy(&ctx, "igone00000001")
        .await
        .expect("destroying a sandbox that is already gone succeeds");

    server.clear();
    for id in BAD_IDS {
        assert_eq!(
            refused_verbs(&driver, &ctx, id, "/home/user/f").await,
            VERBS,
            "{id:?}"
        );
    }
    assert!(driver.snapshot(&ctx, E2B_VM, "../other").await.is_err());
    for path in [
        "relative/file",
        "/home/user/../../etc/passwd",
        "/home/user/./f",
        "",
    ] {
        assert!(driver.upload(&ctx, E2B_VM, path, b"x").await.is_err());
        assert!(driver.download(&ctx, E2B_VM, path, 10).await.is_err());
        let command = ExecSpec::new(["true"]).with_cwd(path);
        assert!(
            exec_collect(&driver, &ctx, E2B_VM, &command, &CancelToken::new(), 10)
                .await
                .is_err()
        );
    }
    let bad_env = ExecSpec {
        env: vec![("NOT A NAME".to_string(), "1".to_string())],
        ..ExecSpec::new(["true"])
    };
    assert!(
        exec_collect(&driver, &ctx, E2B_VM, &bad_env, &CancelToken::new(), 10)
            .await
            .is_err()
    );

    // The sandbox agent's address is held to the same rule as the API's: https unless it is this machine.
    let plain_envd = driver_ctx(
        SandboxKind::E2b,
        &server.url,
        E2B_KEY,
        &json!({ "envd_url": "http://envd.example.test:49983" }),
    );
    let command = ExecSpec::new(["true"]);
    let insecure = exec_collect(
        &driver,
        &plain_envd,
        E2B_VM,
        &command,
        &CancelToken::new(),
        10,
    )
    .await
    .expect_err("plain http envd");
    assert_eq!(insecure.code, ErrorCode::TransportInsecure);
    let insecure = driver
        .upload(&plain_envd, E2B_VM, "/home/user/f", b"x")
        .await
        .expect_err("plain http envd");
    assert_eq!(insecure.code, ErrorCode::TransportInsecure);
    let insecure = driver
        .download(&plain_envd, E2B_VM, "/home/user/f", 10)
        .await
        .expect_err("plain http envd");
    assert_eq!(insecure.code, ErrorCode::TransportInsecure);

    let odd_user = driver_ctx(
        SandboxKind::E2b,
        &server.url,
        E2B_KEY,
        &json!({ "envd_url": server.url, "user": "ro:ot" }),
    );
    let refused = driver
        .upload(&odd_user, E2B_VM, "/home/user/f", b"x")
        .await
        .expect_err("odd user");
    assert_eq!(refused.code, ErrorCode::InvalidInput);

    let no_key = DriverContext::new(profile(SandboxKind::E2b, &server.url, &Value::Null), None);
    assert!(driver.inspect(&no_key, E2B_VM).await.is_err());
    assert!(
        server.requests().is_empty(),
        "bad ids, paths, settings and a missing key are refused before any request: {:?}",
        server.requests()
    );

    let plain_http = driver_ctx(
        SandboxKind::E2b,
        "http://api.example.test",
        E2B_KEY,
        &Value::Null,
    );
    let insecure = driver
        .inspect(&plain_http, E2B_VM)
        .await
        .expect_err("plain http");
    assert_eq!(insecure.code, ErrorCode::TransportInsecure);
    let probe = driver.probe(&plain_http).await.expect("probe");
    assert!(
        !probe.ok,
        "the key is never sent over plain http to another machine"
    );
}
