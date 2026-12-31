//! Drives the real `helmroom` binary against a stand-in daemon and checks every sandbox request it sends.
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const PROFILE: &str = "sbx-0123456789abcdef0123456789abcdef";
const OTHER_PROFILE: &str = "sbx-fedcba9876543210fedcba9876543210";
const INSTANCE: &str = "sbi-0123456789abcdef0123456789abcdef";
const FORK: &str = "sbi-fedcba9876543210fedcba9876543210";
const TOKEN: &str = "hr_test_bearer_token";
const SECRET: &str = "rb_tok_live_secret_value";

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempHome {
    path: PathBuf,
}

impl TempHome {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "helmroom-sandbox-cli-{}-{nanos}-{seq}",
            std::process::id()
        ));
        if let Err(err) = std::fs::create_dir_all(&path) {
            panic!("temp home {}: {err}", path.display());
        }
        Self { path }
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// One request the stand-in daemon received.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    /// Path with its query string.
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn line(&self) -> String {
        format!("{} {}", self.method, self.target)
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Seen> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_string();
    let target = request_line.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    let length: usize = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = raw[head_end..].to_vec();
    while body.len() < length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    Some(Seen {
        method,
        target,
        headers,
        body,
    })
}

/// A daemon stand-in on a loopback port: it records each request and answers from a function.
struct MockDaemon {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockDaemon {
    fn start(route: impl Fn(&Seen) -> (u16, Value) + Send + 'static) -> Self {
        let bound = TcpListener::bind("127.0.0.1:0").and_then(|listener| {
            listener.set_nonblocking(true)?;
            let addr = listener.local_addr()?;
            Ok((listener, addr))
        });
        let (listener, addr) = match bound {
            Ok(bound) => bound,
            Err(err) => panic!("stand-in daemon could not listen: {err}"),
        };
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (seen_in, stop_in) = (Arc::clone(&seen), Arc::clone(&stop));
        let handle = std::thread::spawn(move || {
            while !stop_in.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // why: on some platforms an accepted socket inherits the listener's non-blocking mode
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Some(request) = read_request(&mut stream) else {
                            continue;
                        };
                        let (status, reply) = route(&request);
                        seen_in
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(request);
                        let body = reply.to_string();
                        let response = format!(
                            "HTTP/1.1 {status} Stand-In\r\nContent-Type: application/json\r\nX-Helmroom-Protocol: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            seen,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn lines(&self) -> Vec<String> {
        self.seen().iter().map(Seen::line).collect()
    }

    /// Returns the requests recorded so far and forgets them.
    fn take(&self) -> Vec<Seen> {
        std::mem::take(
            &mut *self
                .seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// The CLI with a clean environment that points at the stand-in daemon.
fn cli(home: &Path, url: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_helmroom"));
    for prefix in ["HELMROOM", "CAPTAIN"] {
        for name in [
            "URL",
            "TOKEN",
            "MISSION_ID",
            "CREWMATE_ID",
            "WORKER_ID",
            "DATA_DIR",
        ] {
            cmd.env_remove(format!("{prefix}_{name}"));
        }
    }
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("HELMROOM_URL", url)
        .env("HELMROOM_TOKEN", TOKEN)
        .stdin(Stdio::null());
    cmd
}

fn run(cmd: &mut Command) -> Output {
    match cmd.output() {
        Ok(output) => output,
        Err(err) => panic!("helmroom did not run: {err}"),
    }
}

fn run_with_stdin(cmd: &mut Command, input: &str) -> Output {
    let piped = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(input.as_bytes())?;
            }
            child.wait_with_output()
        });
    match piped {
        Ok(output) => output,
        Err(err) => panic!("helmroom did not run with piped stdin: {err}"),
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {} / stderr: {}",
            stdout(output),
            stderr(output)
        )
    })
}

fn profile_json(id: &str, name: &str, is_default: bool) -> Value {
    json!({
        "id": id,
        "workspace_id": "default",
        "name": name,
        "kind": "rackbay",
        "has_secret": true,
        "endpoint_url": "https://rack.example.com",
        "auth_env_var": "",
        "cli_command": "",
        "default_image": "",
        "default_vcpu": null,
        "default_memory_mib": null,
        "default_disk_gib": null,
        "idle_pause_secs": null,
        "ttl_secs": null,
        "topology": "shared_captain",
        "network_isolated": false,
        "callback_url": "",
        "extra_config_json": "",
        "enabled": true,
        "is_default": is_default,
        "capabilities": {
            "pause_resume": true, "fork": true, "snapshot_restore": true,
            "expose_port": true, "host_bound_secrets": false, "desktop_stream": false
        },
        "last_probe_ok": null,
        "last_probe_detail": "",
        "last_probed_at": null,
        "created_at": 1_700_000_000,
        "updated_at": 1_700_000_000
    })
}

fn instance_json(id: &str, state: &str) -> Value {
    json!({
        "id": id,
        "workspace_id": "default",
        "profile_id": PROFILE,
        "mission_id": "m-0b188170bb",
        "worker_id": null,
        "provider_kind": "rackbay",
        "provider_vm_id": "vm-0001",
        "provider_vm_name": "hr-nova-cap",
        "state": state,
        "preview_url": null,
        "vcpu": 2,
        "memory_mib": 2048,
        "disk_gib": 10,
        "last_error": null,
        "last_active_at": 1_700_000_100,
        "created_at": 1_700_000_000,
        "updated_at": 1_700_000_100
    })
}

fn stand_in_refusal() -> (u16, Value) {
    (
        409,
        json!({ "error": { "code": "E_CONFLICT", "message": "stand-in daemon stops here", "hint": "none" } }),
    )
}

#[test]
fn profile_add_sends_the_secret_from_the_environment_and_never_prints_it() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|request| {
        if request.line() == "POST /v1/sandboxes/profiles" {
            (201, profile_json(PROFILE, "Rack one", false))
        } else {
            (404, json!({}))
        }
    });

    let output = run(cli(&home.path, &daemon.url())
        .env("MY_RACK_TOKEN", SECRET)
        .args([
            "sandbox",
            "profile",
            "add",
            "--name",
            "Rack one",
            "--kind",
            "rackbay",
            "--endpoint",
            "https://rack.example.com",
            "--secret-env",
            "MY_RACK_TOKEN",
            "--vcpu",
            "4",
            "--topology",
            "isolated_per_agent",
            "--json",
        ]));
    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout_json(&output);
    assert_eq!(printed["id"], PROFILE);
    assert_eq!(printed["has_secret"], true);

    let seen = daemon.take();
    assert_eq!(seen.len(), 1, "{:?}", daemon.lines());
    let request = &seen[0];
    assert_eq!(request.line(), "POST /v1/sandboxes/profiles");
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(request.header("x-helmroom-protocol"), Some("1"));
    assert_eq!(
        request.json(),
        json!({
            "name": "Rack one",
            "kind": "rackbay",
            "endpoint_url": "https://rack.example.com",
            "auth_env_var": "",
            "cli_command": "",
            "secret_value": SECRET,
            "default_image": "",
            "default_vcpu": 4,
            "default_memory_mib": null,
            "default_disk_gib": null,
            "idle_pause_secs": null,
            "ttl_secs": null,
            "topology": "isolated_per_agent",
            "network_isolated": false,
            "callback_url": "",
            "extra_config_json": "",
            "enabled": null,
            "is_default": false
        })
    );
    assert!(
        !stdout(&output).contains(SECRET) && !stderr(&output).contains(SECRET),
        "the credential is sent to the daemon and shown nowhere"
    );

    let plain = run(cli(&home.path, &daemon.url())
        .env("MY_RACK_TOKEN", SECRET)
        .args([
            "sandbox",
            "profile",
            "add",
            "--name",
            "Rack one",
            "--kind",
            "rackbay",
            "--secret-env",
            "MY_RACK_TOKEN",
        ]));
    assert!(plain.status.success(), "{}", stderr(&plain));
    let text = stdout(&plain);
    assert!(
        text.contains(PROFILE) && text.contains("credential=stored"),
        "{text}"
    );
    assert!(!text.contains(SECRET) && !stderr(&plain).contains(SECRET));
    daemon.take();

    let unset = run(cli(&home.path, &daemon.url()).args([
        "sandbox",
        "profile",
        "add",
        "--name",
        "Rack one",
        "--kind",
        "rackbay",
        "--secret-env",
        "NOT_SET_ANYWHERE",
    ]));
    assert_eq!(unset.status.code(), Some(2));
    assert!(stderr(&unset).contains("NOT_SET_ANYWHERE"));
    assert!(
        daemon.seen().is_empty(),
        "nothing is created without the credential that was asked for"
    );
}

#[test]
fn profile_add_and_update_read_the_secret_from_one_line_of_stdin() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|_| (200, profile_json(PROFILE, "Box", false)));

    let output = run_with_stdin(
        cli(&home.path, &daemon.url()).args([
            "sandbox",
            "profile",
            "add",
            "--name",
            "Box",
            "--kind",
            "boxd",
            "--secret-stdin",
            "--json",
        ]),
        &format!("{SECRET}\nnot part of the credential\n"),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let seen = daemon.take();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].json()["secret_value"], SECRET);
    assert_eq!(seen[0].json()["kind"], "boxd");
    assert!(!stdout(&output).contains(SECRET) && !stderr(&output).contains(SECRET));

    let update = run_with_stdin(
        cli(&home.path, &daemon.url()).args([
            "sandbox",
            "profile",
            "update",
            PROFILE,
            "--secret-stdin",
        ]),
        &format!("{SECRET}\r\n"),
    );
    assert!(update.status.success(), "{}", stderr(&update));
    let seen = daemon.take();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].line(),
        format!("PATCH /v1/sandboxes/profiles/{PROFILE}")
    );
    assert_eq!(seen[0].json(), json!({ "secret_value": SECRET }));
    assert!(!stdout(&update).contains(SECRET) && !stderr(&update).contains(SECRET));

    let empty = run_with_stdin(
        cli(&home.path, &daemon.url()).args([
            "sandbox",
            "profile",
            "add",
            "--name",
            "Box",
            "--kind",
            "boxd",
            "--secret-stdin",
        ]),
        "\n",
    );
    assert_eq!(empty.status.code(), Some(2));

    // why: the bearer token and the credential cannot both come from the one stdin
    let clash = run_with_stdin(
        cli(&home.path, &daemon.url())
            .env_remove("HELMROOM_TOKEN")
            .args([
                "--token-stdin",
                "sandbox",
                "profile",
                "add",
                "--name",
                "Box",
                "--kind",
                "boxd",
                "--secret-stdin",
            ]),
        &format!("{TOKEN}\n{SECRET}\n"),
    );
    assert_eq!(clash.status.code(), Some(2));
    assert!(stderr(&clash).contains("--token-stdin"));
    assert!(!stderr(&clash).contains(SECRET));
    assert!(daemon.seen().is_empty());
}

#[test]
fn profile_list_update_probe_and_remove_use_the_documented_routes() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|request| match request.line().as_str() {
        "GET /v1/sandboxes/profiles" => (
            200,
            json!({ "profiles": [
                profile_json(PROFILE, "Rack one", false),
                profile_json(OTHER_PROFILE, "Rack two", true)
            ] }),
        ),
        line if line == format!("PATCH /v1/sandboxes/profiles/{PROFILE}") => {
            (200, profile_json(PROFILE, "Renamed", false))
        }
        line if line == format!("POST /v1/sandboxes/profiles/{PROFILE}/probe") => (
            200,
            json!({
                "profile_id": PROFILE, "kind": "rackbay", "ok": true,
                "detail": "Rackbay is reachable and accepted the credential.",
                "version": "0.9.0",
                "capabilities": profile_json(PROFILE, "x", false)["capabilities"],
                "probed_at": 1_700_000_200
            }),
        ),
        line if line == format!("POST /v1/sandboxes/profiles/{OTHER_PROFILE}/probe") => (
            200,
            json!({
                "profile_id": OTHER_PROFILE, "kind": "rackbay", "ok": false,
                "detail": "connection refused",
                "version": null,
                "capabilities": profile_json(PROFILE, "x", false)["capabilities"],
                "probed_at": 1_700_000_200
            }),
        ),
        line if line == format!("DELETE /v1/sandboxes/profiles/{PROFILE}") => {
            (200, json!({ "deleted": true, "id": PROFILE }))
        }
        _ => (404, json!({})),
    });
    let url = daemon.url();

    let list = run(cli(&home.path, &url).args(["sandbox", "profile", "list"]));
    assert!(list.status.success(), "{}", stderr(&list));
    let text = stdout(&list);
    assert!(
        text.contains(PROFILE) && text.contains("Rack one"),
        "{text}"
    );
    assert!(text.contains("Rack two (default)"), "{text}");
    let listed = stdout_json(&run(
        cli(&home.path, &url).args(["sandbox", "profiles", "list", "--json"])
    ));
    assert_eq!(listed["profiles"].as_array().map(Vec::len), Some(2));
    daemon.take();

    let update = run(cli(&home.path, &url).args([
        "sandbox",
        "profile",
        "update",
        PROFILE,
        "--name",
        "Renamed",
        "--vcpu",
        "none",
        "--disable",
        "--json",
    ]));
    assert!(update.status.success(), "{}", stderr(&update));
    assert_eq!(stdout_json(&update)["name"], "Renamed");
    let seen = daemon.take();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].json(),
        json!({ "name": "Renamed", "default_vcpu": null, "enabled": false }),
        "only the fields that were named are sent"
    );

    let nothing = run(cli(&home.path, &url).args(["sandbox", "profile", "update", PROFILE]));
    assert_eq!(nothing.status.code(), Some(2));
    assert!(daemon.seen().is_empty());

    let probe = run(cli(&home.path, &url).args(["sandbox", "profile", "probe", PROFILE]));
    assert!(probe.status.success(), "{}", stderr(&probe));
    assert!(stdout(&probe).starts_with("Probe OK"), "{}", stdout(&probe));
    assert!(stdout(&probe).contains("version 0.9.0"));
    let seen = daemon.take();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.is_empty(), "probe sends no body");

    let failed =
        run(cli(&home.path, &url).args(["sandbox", "profile", "probe", OTHER_PROFILE, "--json"]));
    assert_eq!(
        failed.status.code(),
        Some(1),
        "a profile that cannot reach its provider is a failure for scripts"
    );
    let report = stdout_json(&failed);
    assert_eq!(report["ok"], false);
    assert_eq!(report["detail"], "connection refused");
    let envelope: Value = serde_json::from_str(stderr(&failed).trim()).expect("error envelope");
    assert_eq!(envelope["error"]["code"], "E_PROVIDER_UNAVAILABLE");
    daemon.take();

    let remove = run(cli(&home.path, &url).args(["sandbox", "profile", "remove", PROFILE]));
    assert!(remove.status.success(), "{}", stderr(&remove));
    assert_eq!(
        stdout(&remove).trim(),
        format!("Removed sandbox profile {PROFILE}.")
    );
    assert_eq!(
        daemon.lines(),
        vec![format!("DELETE /v1/sandboxes/profiles/{PROFILE}")]
    );
}

#[test]
fn instance_commands_use_the_documented_routes_and_bodies() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|request| {
        let line = request.line();
        let base = format!("/v1/sandboxes/instances/{INSTANCE}");
        if request.method == "GET" && request.target.starts_with("/v1/sandboxes/instances?") {
            return (
                200,
                json!({ "instances": [instance_json(INSTANCE, "running")] }),
            );
        }
        match line.as_str() {
            "GET /v1/sandboxes/instances" => (200, json!({ "instances": [] })),
            l if l == format!("GET {base}") => (200, instance_json(INSTANCE, "running")),
            l if l == format!("POST {base}/pause") => (200, instance_json(INSTANCE, "paused")),
            l if l == format!("POST {base}/resume") => (200, instance_json(INSTANCE, "running")),
            l if l == format!("POST {base}/restore") => (200, instance_json(INSTANCE, "running")),
            l if l == format!("POST {base}/fork") => {
                let mut fork = instance_json(FORK, "running");
                fork["provider_vm_name"] = json!("try-two");
                fork["forked_from"] = json!(INSTANCE);
                fork["detached"] = json!(true);
                (201, fork)
            }
            l if l == format!("POST {base}/snapshot") => (
                200,
                json!({ "instance_id": INSTANCE, "snapshot_id": "snap-0001", "name": "before" }),
            ),
            l if l == format!("POST {base}/expose-port") => (
                200,
                json!({
                    "instance_id": INSTANCE, "port": 3000,
                    "url": "https://rack.example.com/preview/vm-0001/3000/", "public": true
                }),
            ),
            l if l == format!("POST {base}/destroy") => {
                (200, json!({ "destroyed": true, "id": INSTANCE }))
            }
            _ => stand_in_refusal(),
        }
    });
    let url = daemon.url();

    // why: an agent's own mission is the filter when it names none, and `--all` lifts it
    let own = run(cli(&home.path, &url)
        .env("HELMROOM_MISSION_ID", "m-0b188170bb")
        .args(["sandbox", "list"]));
    assert!(own.status.success(), "{}", stderr(&own));
    assert!(stdout(&own).contains(INSTANCE) && stdout(&own).contains("m-0b188170bb/captain"));
    let all = run(cli(&home.path, &url)
        .env("HELMROOM_MISSION_ID", "m-0b188170bb")
        .args(["sandbox", "list", "--all"]));
    assert!(
        stdout(&all).starts_with("No sandbox VMs."),
        "{}",
        stdout(&all)
    );
    let filtered = run(cli(&home.path, &url).args([
        "sandbox",
        "list",
        "--mission",
        "m-0b188170bb",
        "--crewmate",
        "w-2a4f4645",
        "--json",
    ]));
    assert_eq!(
        stdout_json(&filtered)["instances"][0]["id"],
        INSTANCE,
        "{}",
        stderr(&filtered)
    );
    assert_eq!(
        daemon.take().iter().map(Seen::line).collect::<Vec<_>>(),
        vec![
            "GET /v1/sandboxes/instances?mission_id=m-0b188170bb",
            "GET /v1/sandboxes/instances",
            "GET /v1/sandboxes/instances?mission_id=m-0b188170bb&worker_id=w-2a4f4645",
        ]
    );

    let show = run(cli(&home.path, &url).args(["sandbox", "show", INSTANCE]));
    assert!(show.status.success(), "{}", stderr(&show));
    let text = stdout(&show);
    assert!(text.contains("state       : running"), "{text}");
    assert!(
        text.contains("2 vCPU, 2048 MiB memory, 10 GiB disk"),
        "{text}"
    );

    let paused = stdout_json(&run(
        cli(&home.path, &url).args(["sandbox", "pause", INSTANCE, "--json"])
    ));
    assert_eq!(paused["state"], "paused");
    let resumed = run(cli(&home.path, &url).args(["sandbox", "resume", INSTANCE]));
    assert_eq!(
        stdout(&resumed).trim(),
        format!("Resumed sandbox {INSTANCE} (state=running).")
    );

    let fork = run(cli(&home.path, &url).args(["sandbox", "fork", INSTANCE, "--name", "try-two"]));
    assert!(fork.status.success(), "{}", stderr(&fork));
    assert!(stdout(&fork).contains(FORK) && stdout(&fork).contains("try-two"));

    let snapshot = run(cli(&home.path, &url).args(["sandbox", "snapshot", INSTANCE]));
    assert!(
        stdout(&snapshot).contains("snap-0001"),
        "{}",
        stderr(&snapshot)
    );
    let restore = run(cli(&home.path, &url).args([
        "sandbox",
        "restore",
        INSTANCE,
        "--snapshot",
        "snap-0001",
    ]));
    assert!(restore.status.success(), "{}", stderr(&restore));
    let expose =
        run(cli(&home.path, &url)
            .args(["sandbox", "expose", INSTANCE, "--port", "3000", "--public"]));
    assert!(
        stdout(&expose).contains("https://rack.example.com/preview/vm-0001/3000/"),
        "{}",
        stderr(&expose)
    );
    let destroy = run(cli(&home.path, &url).args(["sandbox", "destroy", INSTANCE, "--json"]));
    assert_eq!(
        stdout_json(&destroy),
        json!({ "destroyed": true, "id": INSTANCE })
    );

    let seen = daemon.take();
    let base = format!("/v1/sandboxes/instances/{INSTANCE}");
    assert_eq!(
        seen.iter().map(Seen::line).collect::<Vec<_>>(),
        vec![
            format!("GET {base}"),
            format!("POST {base}/pause"),
            format!("POST {base}/resume"),
            format!("POST {base}/fork"),
            format!("POST {base}/snapshot"),
            format!("POST {base}/restore"),
            format!("POST {base}/expose-port"),
            format!("POST {base}/destroy"),
        ]
    );
    assert!(seen[1].body.is_empty() && seen[2].body.is_empty() && seen[7].body.is_empty());
    assert_eq!(seen[3].json(), json!({ "name": "try-two" }));
    assert_eq!(seen[4].json(), json!({ "name": null }));
    assert_eq!(seen[5].json(), json!({ "snapshot_id": "snap-0001" }));
    assert_eq!(seen[6].json(), json!({ "port": 3000, "public": true }));
    for request in &seen {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
    }

    // why: the stand-in has no crewmate to return, so these stop at its refusal; the request is what is checked
    let assign = run(cli(&home.path, &url).args([
        "sandbox",
        "assign",
        "--crewmate",
        "w-2a4f4645",
        "--profile",
        PROFILE,
    ]));
    assert_eq!(assign.status.code(), Some(5));
    let clear = run(cli(&home.path, &url).args([
        "sandbox",
        "assign",
        "--crewmate",
        "w-2a4f4645",
        "--clear",
    ]));
    assert_eq!(clear.status.code(), Some(5));
    let seen = daemon.take();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].line(), "PATCH /v1/workers/w-2a4f4645/sandbox");
    assert_eq!(seen[0].json(), json!({ "sandbox_profile_id": PROFILE }));
    assert_eq!(seen[1].json(), json!({ "sandbox_profile_id": null }));
}

#[test]
fn the_sandbox_flag_reaches_mission_crewmate_and_project_requests() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|request| {
        if request.line() == "GET /v1/sandboxes/profiles" {
            (
                200,
                json!({ "profiles": [
                    profile_json(PROFILE, "Rack one", false),
                    profile_json(OTHER_PROFILE, "Rack two", true)
                ] }),
            )
        } else {
            // why: the stand-in creates nothing; each command stops here after its request was recorded
            stand_in_refusal()
        }
    });
    let url = daemon.url();

    let create = run(cli(&home.path, &url).args([
        "mission",
        "create",
        "--title",
        "Crew",
        "--goal",
        "Ship it",
        "--sandbox",
        PROFILE,
    ]));
    assert_eq!(create.status.code(), Some(5), "{}", stderr(&create));
    let seen = daemon.take();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].line(), "POST /v1/missions");
    assert_eq!(seen[0].json()["sandbox_profile_id"], PROFILE);
    assert_eq!(seen[0].json()["title"], "Crew");

    let host =
        run(cli(&home.path, &url)
            .args(["mission", "create", "--title", "Crew", "--goal", "Ship it"]));
    assert_eq!(host.status.code(), Some(5));
    assert_eq!(
        daemon.take()[0].json()["sandbox_profile_id"],
        Value::Null,
        "without the flag a Captain is created with no sandbox of its own"
    );

    // why: `default` is looked up first, then sent as an ordinary profile ID
    let spawn = run(cli(&home.path, &url).args([
        "crewmate",
        "spawn",
        "--mission",
        "m-0b188170bb",
        "--title",
        "Scout",
        "--prompt",
        "Look around",
        "--sandbox",
        "default",
    ]));
    assert_eq!(spawn.status.code(), Some(5), "{}", stderr(&spawn));
    let seen = daemon.take();
    assert_eq!(
        seen.iter().map(Seen::line).collect::<Vec<_>>(),
        vec!["GET /v1/sandboxes/profiles", "POST /v1/workers"]
    );
    assert_eq!(seen[1].json()["sandbox_profile_id"], OTHER_PROFILE);
    assert_eq!(seen[1].json()["mission_id"], "m-0b188170bb");

    let project = run(cli(&home.path, &url).args([
        "project",
        "create",
        "--name",
        "Lab",
        "--sandbox",
        PROFILE,
    ]));
    assert_eq!(project.status.code(), Some(5));
    let seen = daemon.take();
    assert_eq!(seen[0].line(), "POST /v1/projects");
    assert_eq!(seen[0].json()["sandbox_profile_id"], PROFILE);

    let set = run(cli(&home.path, &url).args([
        "mission",
        "update",
        "m-0b188170bb",
        "--sandbox",
        PROFILE,
    ]));
    assert_eq!(set.status.code(), Some(5));
    let clear =
        run(cli(&home.path, &url).args(["mission", "update", "m-0b188170bb", "--no-sandbox"]));
    assert_eq!(clear.status.code(), Some(5));
    let rename =
        run(cli(&home.path, &url).args(["mission", "update", "m-0b188170bb", "--name", "Vega"]));
    assert_eq!(rename.status.code(), Some(5));
    let seen = daemon.take();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].line(), "PATCH /v1/missions/m-0b188170bb");
    assert_eq!(seen[0].json(), json!({ "sandbox_profile_id": PROFILE }));
    assert_eq!(
        seen[1].json(),
        json!({ "sandbox_profile_id": null }),
        "clearing sends an explicit null"
    );
    assert_eq!(
        seen[2].json(),
        json!({ "captain_name": "Vega" }),
        "an update that does not mention the sandbox leaves it alone"
    );
}

#[test]
fn the_default_sandbox_needs_a_human_and_a_default_profile() {
    let home = TempHome::new();
    let forbidden = MockDaemon::start(|_| {
        (
            403,
            json!({ "error": {
                "code": "E_FORBIDDEN",
                "message": "Only a human administrator may manage sandbox profiles.",
                "hint": "Sign in as a human operator."
            } }),
        )
    });
    let agent = run(cli(&home.path, &forbidden.url()).args([
        "crewmate",
        "spawn",
        "--mission",
        "m-0b188170bb",
        "--title",
        "Scout",
        "--prompt",
        "Look around",
        "--sandbox",
        "default",
    ]));
    assert_eq!(agent.status.code(), Some(3));
    assert!(
        stderr(&agent).contains("Pass the profile ID itself"),
        "{}",
        stderr(&agent)
    );
    assert_eq!(
        forbidden.lines(),
        vec!["GET /v1/sandboxes/profiles"],
        "no crewmate is spawned when the sandbox it asked for cannot be resolved"
    );

    let none_default = MockDaemon::start(|_| {
        (
            200,
            json!({ "profiles": [profile_json(PROFILE, "Rack one", false)] }),
        )
    });
    let human = run(cli(&home.path, &none_default.url()).args([
        "mission",
        "create",
        "--title",
        "Crew",
        "--goal",
        "Ship it",
        "--sandbox",
        "default",
    ]));
    assert_eq!(human.status.code(), Some(4));
    assert!(stderr(&human).contains("No sandbox profile is marked as the default"));
    assert_eq!(none_default.lines(), vec!["GET /v1/sandboxes/profiles"]);
}

#[test]
fn bad_ids_are_refused_before_any_request() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|_| (200, json!({})));
    let url = daemon.url();
    let cases: Vec<Vec<&str>> = vec![
        vec!["sandbox", "show", "vm-0001"],
        vec!["sandbox", "pause", PROFILE],
        vec!["sandbox", "resume", "sbi-"],
        vec![
            "sandbox",
            "fork",
            "sbi-0123456789abcdef0123456789abcdef/../x",
        ],
        vec!["sandbox", "snapshot", "../etc/passwd"],
        vec!["sandbox", "restore", "nope", "--snapshot", "snap-1"],
        vec!["sandbox", "expose", "sbi-xyz?x=1", "--port", "80"],
        vec!["sandbox", "destroy", ""],
        vec!["sandbox", "profile", "probe", INSTANCE],
        vec!["sandbox", "profile", "remove", "sbx-a.b"],
        vec!["sandbox", "profile", "update", "profile-1", "--name", "X"],
        vec![
            "sandbox",
            "assign",
            "--crewmate",
            "w-2a4f4645",
            "--profile",
            "rackbay",
        ],
        vec!["sandbox", "list", "--mission", "not a mission"],
        vec![
            "mission",
            "create",
            "--title",
            "T",
            "--goal",
            "G",
            "--sandbox",
            "sbi-1",
        ],
        vec![
            "crewmate",
            "spawn",
            "--mission",
            "m-0b188170bb",
            "--title",
            "T",
            "--prompt",
            "P",
            "--sandbox",
            "../sbx-1",
        ],
        vec!["mission", "update", "m-0b188170bb", "--sandbox", "nope"],
        vec!["project", "create", "--name", "Lab", "--sandbox", "nope"],
        vec![
            "sandbox", "profile", "add", "--name", "X", "--kind", "vmware",
        ],
        vec![
            "sandbox",
            "profile",
            "add",
            "--name",
            "X",
            "--kind",
            "boxd",
            "--extra-config",
            "[]",
        ],
    ];
    for case in cases {
        let output = run(cli(&home.path, &url).args(&case));
        assert_eq!(
            output.status.code(),
            Some(2),
            "{case:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains("E_INVALID_INPUT"),
            "{case:?}: {}",
            stderr(&output)
        );
    }
    assert!(
        daemon.seen().is_empty(),
        "nothing malformed ever reaches the daemon: {:?}",
        daemon.lines()
    );
}

/// The widest walks of the command tree, with the main thread held to half the stack a Windows program gets.
// why: Windows gives a main thread 1 MiB where Linux and macOS give 8 MiB, and Windows tests are not part of pull-request CI, so an overflow there would otherwise first show up in a release build
#[cfg(unix)]
#[test]
fn the_cli_does_not_depend_on_the_size_of_the_main_threads_stack() {
    let home = TempHome::new();
    let cases: Vec<Vec<&str>> = vec![
        vec!["completions", "bash"],
        vec!["completions", "powershell"],
        vec!["--help"],
        vec!["sandbox", "profile", "update", "--help"],
    ];
    for case in cases {
        let mut limited = Command::new("sh");
        limited
            .arg("-c")
            .arg("ulimit -s 512 && exec \"$0\" \"$@\"")
            .arg(env!("CARGO_BIN_EXE_helmroom"))
            .args(&case)
            .env("HOME", &home.path)
            .env("XDG_CONFIG_HOME", home.path.join("cfg"))
            .stdin(Stdio::null());
        let output = run(&mut limited);
        assert!(output.status.success(), "{case:?}: {}", stderr(&output));
        assert!(!output.stdout.is_empty(), "{case:?}");
    }
}

#[test]
fn policy_show_and_set_use_mission_routes_and_preserve_order() {
    let home = TempHome::new();
    let daemon = MockDaemon::start(|_| stand_in_refusal());
    let mid = "m-0b188170bb";
    let show = run(cli(&home.path, &daemon.url()).args(["sandbox", "policy", "show", mid]));
    assert_eq!(show.status.code(), Some(5), "{}", stderr(&show));
    assert_eq!(daemon.take()[0].line(), format!("GET /v1/missions/{mid}"));
    let set = run(cli(&home.path, &daemon.url()).args([
        "sandbox",
        "policy",
        "set",
        mid,
        "--mode",
        "on",
        "--profiles",
        &format!("{OTHER_PROFILE},{PROFILE}"),
        "--routing",
        "balance",
        "--scope",
        "crew-only",
        "--max-parallel",
        "4",
        "--fallback",
        "queue",
    ]));
    assert_eq!(set.status.code(), Some(5), "{}", stderr(&set));
    let seen = daemon.take();
    assert_eq!(
        seen[0].line(),
        format!("PATCH /v1/missions/{mid}/sandbox-policy")
    );
    assert_eq!(
        seen[0].json(),
        json!({"mode":"on","profile_ids":[OTHER_PROFILE,PROFILE],"routing":"balance_load","scope":"crew_only","max_parallel":4,"fallback":"queue"})
    );
}
