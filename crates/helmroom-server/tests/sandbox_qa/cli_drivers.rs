//! The two drivers that run a program on the Helmroom host, boxd and custom_cli, against stand-in programs that log how they were called.
#![cfg(unix)]
#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind, SandboxState};
use helmroom_core::{CaptainError, ErrorCode};
use helmroom_server::sandbox::boxd::BoxdDriver;
use helmroom_server::sandbox::custom_cli::CustomCliDriver;
use helmroom_server::sandbox::{
    CancelToken, CreateSpec, DriverContext, ExecEvent, ExecOutcome, ExecSpec, SandboxDriver,
    sh_quote,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::support::{profile, run, write_script};

const BOXD_TOKEN: &str = "boxd_tok_secret_0123456789";
const MOCK_TOKEN: &str = "mock_tok_secret_0123456789";

/// A stand-in for the boxd CLI. It logs every call beside itself, keeps machine states in files and treats this machine as the guest.
const MOCK_BOXD: &str = r##"#!/bin/sh
dir=$(dirname "$0")
{
  printf 'ARGV'
  for a in "$@"; do printf ' [%s]' "$a"; done
  printf '\n'
} >> "$dir/argv.log"
env | sed 's/=.*//' | sort | tr '\n' ' ' >> "$dir/env.log"
printf '\n' >> "$dir/env.log"
printf '%s|%s|%s\n' "${BOXD_TOKEN:-}" "${BOXD_API_URL:-}" "${BOXD_REGION:-}" >> "$dir/auth.log"

machine_json() {
  printf '{"name":"%s","id":"vm_abc123","status":"%s","size":"2x8G","url":"https://%s.boxd.sh","ssh":"ssh %s.boxd","vcpu":2,"memory_bytes":8589934592}\n' "$1" "$2" "$1" "$1"
}
missing() { echo "error: machine \"$1\" not found" >&2; exit 1; }
confirmed() {
  case " $* " in
    *" -y "*) ;;
    *) echo "error: this command needs -y/--confirm" >&2; exit 2 ;;
  esac
}

[ "$1" = "--version" ] && { echo "boxd 9.9.9-test"; exit 0; }
[ "$1" = "machine" ] || { echo "error: unexpected argument '$1'" >&2; exit 2; }
shift
verb=$1
shift
case "$verb" in
  list) echo '[{"name":"one","status":"running"},{"name":"two","status":"standby"}]' ;;
  new)
    echo running > "$dir/vm-$1"
    printf '{"name":"%s","id":"vm_abc123","url":"https://%s.boxd.sh","source":"standalone","boot":"1.9s","paused_automations":0}\n' "$1" "$1" ;;
  get)
    [ "$1" = hang ] && sleep 30
    [ -f "$dir/vm-$1" ] || missing "$1"
    machine_json "$1" "$(cat "$dir/vm-$1")" ;;
  pause)
    [ -f "$dir/vm-$1" ] || missing "$1"
    echo standby > "$dir/vm-$1"
    printf '{"name":"%s","status":"standby","suspend_us":120}\n' "$1" ;;
  resume|wake|start)
    [ -f "$dir/vm-$1" ] || missing "$1"
    echo running > "$dir/vm-$1"
    printf '{"name":"%s","status":"running"}\n' "$1" ;;
  fork)
    [ -f "$dir/vm-$1" ] || missing "$1"
    echo running > "$dir/vm-$2"
    printf '{"name":"%s","id":"vm_fork1","url":"https://%s.boxd.sh","source":"fork/%s","boot":"starting","paused_automations":0}\n' "$2" "$2" "$1" ;;
  checkpoint)
    sub=$1; vm=$2; name=$3
    shift 3
    case "$sub" in
      save)
        : > "$dir/ckpt-$vm-$name"
        printf '{"name":"%s","status":"ready"}\n' "$name" ;;
      restore)
        confirmed "$@"
        [ -f "$dir/ckpt-$vm-$name" ] || { echo "error: checkpoint \"$name\" not found" >&2; exit 1; }
        echo running > "$dir/vm-$vm"
        echo '{}' ;;
    esac ;;
  proxy)
    [ -f "$dir/proxy-$2" ] && { echo "error: proxy \"$2\" already exists" >&2; exit 1; }
    : > "$dir/proxy-$2"
    printf '{"name":"%s","vm":"%s","port":%s,"ready":true,"org_domain":null}\n' "$2" "$4" "$6" ;;
  remove)
    vm=$1
    shift
    confirmed "$@"
    [ -f "$dir/vm-$vm" ] || missing "$vm"
    rm -f "$dir/vm-$vm"
    printf '{"name":"%s","status":"destroyed"}\n' "$vm" ;;
  cp)
    if [ "$1" = "-" ]; then
      cat > "${2#*:}" || exit 1
    else
      cat "${1#*:}" || exit 1
    fi ;;
  exec)
    while [ "$1" != "--" ]; do shift; done
    shift
    tee -a "$dir/stdin.log" | "$@" ;;
  *) echo "error: unexpected argument '$verb'" >&2; exit 2 ;;
esac
"##;

/// A stand-in sandbox driver program that speaks the custom_cli protocol and treats this machine as the guest.
const MOCK_DRIVER: &str = r##"#!/bin/sh
dir=$(dirname "$0")
verb=$1
req=$(cat)
printf '%s %s\n' "$#" "$verb" >> "$dir/argv.log"
printf '%s\n' "$req" >> "$dir/requests.ndjson"
env | sed 's/=.*//' | sort | tr '\n' ' ' >> "$dir/env.log"
printf '\n' >> "$dir/env.log"
printf '%s|%s|%s\n' "${HELMROOM_SANDBOX_TOKEN:-}" "${HELMROOM_SANDBOX_PROTOCOL:-}" "${MYCLOUD_API_KEY:-}" >> "$dir/auth.log"

field() { printf '%s' "$req" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
vm_id=$(field vm_id)
vm_json() {
  printf '{"ok":true,"vm":{"id":"%s","name":"%s","state":"%s","preview_url":"https://%s.mock.test","vcpu":2,"memory_mib":4096,"disk_gib":20,"future_field":true}}\n' "$1" "$2" "$3" "$1"
}
fail() { printf '{"ok":false,"error":{"code":"%s","message":"%s"}}\n' "$1" "$2"; exit 0; }
known() { [ -f "$dir/vm-$vm_id" ] || fail not_found "no vm $vm_id"; }
emit() { printf '{"type":"%s","data_b64":"%s"}\n' "$1" "$(printf '%s' "$2" | base64 | tr -d '\n')"; }

case "$verb" in
  probe)
    printf '{"ok":true,"protocol":1,"version":"mock 1.2.3","detail":"mock cloud reachable","capabilities":{"pause_resume":true,"fork":true,"snapshot_restore":true,"expose_port":true}}\n' ;;
  create)
    n=$(( $(cat "$dir/count" 2>/dev/null || echo 0) + 1 ))
    echo "$n" > "$dir/count"
    echo running > "$dir/vm-cvm-$n"
    vm_json "cvm-$n" "$(field name)" starting ;;
  inspect)
    [ "$vm_id" = hang ] && sleep 30
    [ "$vm_id" = crash ] && { echo "boom: upstream said token=$HELMROOM_SANDBOX_TOKEN is bad" >&2; exit 3; }
    [ "$vm_id" = garbage ] && { echo "this is not json"; exit 0; }
    [ "$vm_id" = evil ] && { printf '{"ok":true,"vm":{"id":"../../etc","name":"x","state":"running"}}\n'; exit 0; }
    [ "$vm_id" = odd ] && { printf '{"ok":true,"vm":{"id":"odd","state":"levitating"}}\n'; exit 0; }
    [ "$vm_id" = busy ] && fail conflict "vm is busy; token $HELMROOM_SANDBOX_TOKEN"
    known
    vm_json "$vm_id" "$vm_id" "$(cat "$dir/vm-$vm_id")" ;;
  pause) known; echo paused > "$dir/vm-$vm_id"; vm_json "$vm_id" "$vm_id" paused ;;
  resume) known; echo running > "$dir/vm-$vm_id"; vm_json "$vm_id" "$vm_id" running ;;
  fork) known; echo running > "$dir/vm-$vm_id-fork"; vm_json "$vm_id-fork" "$(field name)" running ;;
  snapshot) known; printf '{"ok":true,"snapshot":{"id":"snap-7","name":"%s"}}\n' "$(field name)" ;;
  restore) known; vm_json "$vm_id" "$vm_id" running ;;
  expose_port)
    known
    port=$(printf '%s' "$req" | sed -n 's/.*"port":\([0-9]*\).*/\1/p')
    printf '{"ok":true,"url":"https://%s-%s.mock.test","public":true}\n' "$port" "$vm_id" ;;
  destroy) known; rm -f "$dir/vm-$vm_id"; echo '{"ok":true}' ;;
  upload)
    path=$(field path)
    mkdir -p "$(dirname "$path")"
    field content_b64 | base64 -d > "$path" && echo '{"ok":true}' ;;
  download)
    path=$(field path)
    [ -f "$path" ] || fail not_found "no such file"
    printf '{"ok":true,"content_b64":"%s"}\n' "$(base64 < "$path" | tr -d '\n')" ;;
  exec)
    scenario=$(printf '%s' "$req" | sed -n 's/.*"argv":\["\([^"]*\)".*/\1/p')
    case "$scenario" in
      emit)
        emit stdout "one
"
        sleep 1
        emit stderr "warn
"
        emit stdout "who=$(field WHO) cwd=$(field cwd)
"
        printf '\n{"type":"note","text":"a kind this version does not know"}\n'
        printf '{"type":"exit","exit_code":5}\n'
        emit stdout "late" ;;
      slow)
        emit stdout "started
"
        trap 'echo term >> "$dir/signals"; kill "$child" 2>/dev/null; exit 143' TERM
        sleep 30 &
        child=$!
        wait "$child" ;;
      selftimeout)
        emit stdout "begin
"
        sleep 1
        printf '{"type":"exit","exit_code":124,"timed_out":true}\n' ;;
      noexit)
        emit stdout "half
"
        echo "driver crashed holding $HELMROOM_SANDBOX_TOKEN" >&2
        exit 4 ;;
      garbage) echo "plain text, not an event" ;;
      vmgone) printf '{"type":"error","code":"not_found","message":"vm vanished"}\n' ;;
      unterminated) printf '{"type":"exit","exit_code":0}' ;;
    esac ;;
  *) fail unsupported "unknown verb $verb" ;;
esac
"##;

const ALL_OPTIONAL: SandboxCapabilities = SandboxCapabilities {
    pause_resume: true,
    fork: true,
    snapshot: true,
    snapshot_restore: true,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: false,
};

/// A context whose profile runs `program`, with `capabilities` as a stored probe result would set them.
fn cli_ctx(
    kind: SandboxKind,
    program: &str,
    secret: &str,
    extra: &Value,
    capabilities: SandboxCapabilities,
) -> DriverContext {
    let mut profile = profile(kind, "", extra);
    profile.cli_command = program.to_string();
    profile.capabilities = capabilities;
    DriverContext::new(profile, Some(secret.to_string()))
}

struct Mock {
    dir: tempfile::TempDir,
    program: PathBuf,
}

impl Mock {
    fn new(name: &str, body: &str) -> Self {
        let dir = tempfile::tempdir().expect("mock dir");
        let program = write_script(dir.path(), name, body);
        Self { dir, program }
    }

    fn program(&self) -> String {
        self.program.display().to_string()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.path(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Reads a log and empties it, so the next step sees only its own calls.
    fn drain(&self, name: &str) -> Vec<String> {
        let lines = self.lines(name);
        let _ = std::fs::remove_file(self.path(name));
        lines
    }

    fn requests(&self) -> Vec<Value> {
        self.drain("requests.ndjson")
            .iter()
            .map(|line| serde_json::from_str(line).expect("request is one JSON line"))
            .collect()
    }

    fn set_state(&self, vm: &str, state: &str) {
        std::fs::write(self.path(&format!("vm-{vm}")), format!("{state}\n")).expect("set state");
    }

    /// Every variable any call saw, checked against what a driver program may inherit.
    fn assert_env_scrubbed(&self, own: &[&str]) {
        let inherited = [
            "PATH", "HOME", "LANG", "LC_ALL", "TMPDIR", "PWD", "OLDPWD", "SHLVL", "_",
        ];
        let seen = self.lines("env.log");
        assert!(!seen.is_empty(), "the mock logged its environment");
        for line in seen {
            for name in line.split_whitespace() {
                assert!(
                    inherited.contains(&name) || own.contains(&name),
                    "the driver program saw {name}, which it must not inherit"
                );
            }
        }
    }
}

fn spec(name: &str) -> CreateSpec {
    CreateSpec {
        name: name.to_string(),
        image: Some("base-image".to_string()),
        vcpu: Some(2),
        memory_mib: Some(8_192),
        disk_gib: Some(20),
        idle_pause_secs: Some(600),
        ttl_secs: Some(86_400),
        network_isolated: true,
        labels: vec![
            ("helmroom/mission".to_string(), "m-1".to_string()),
            ("Bad Key".to_string(), "dropped".to_string()),
        ],
    }
}

/// Runs a command and notes when each piece of output arrived.
async fn timed_exec(
    driver: &dyn SandboxDriver,
    ctx: &DriverContext,
    vm_id: &str,
    spec: &ExecSpec,
    cancel: &CancelToken,
) -> (
    Result<ExecOutcome, CaptainError>,
    Vec<(Duration, ExecEvent)>,
    Duration,
) {
    let (tx, mut rx) = mpsc::channel(32);
    let begun = Instant::now();
    let run = async move { driver.exec_stream(ctx, vm_id, spec, &tx, cancel).await };
    let read = async {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push((begun.elapsed(), event));
        }
        events
    };
    let (outcome, events) = tokio::join!(run, read);
    (outcome, events, begun.elapsed())
}

fn stdout_of(events: &[(Duration, ExecEvent)]) -> String {
    let bytes: Vec<u8> = events
        .iter()
        .filter_map(|(_, event)| match event {
            ExecEvent::Stdout(bytes) => Some(bytes.clone()),
            ExecEvent::Stderr(_) => None,
        })
        .flatten()
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn stderr_of(events: &[(Duration, ExecEvent)]) -> String {
    let bytes: Vec<u8> = events
        .iter()
        .filter_map(|(_, event)| match event {
            ExecEvent::Stderr(bytes) => Some(bytes.clone()),
            ExecEvent::Stdout(_) => None,
        })
        .flatten()
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn boxd_ctx(mock: &Mock, extra: &Value) -> DriverContext {
    cli_ctx(
        SandboxKind::Boxd,
        &mock.program(),
        BOXD_TOKEN,
        extra,
        SandboxCapabilities::for_kind(SandboxKind::Boxd),
    )
}

#[tokio::test]
async fn boxd_lifecycle_runs_the_documented_commands() {
    let mock = Mock::new("boxd", MOCK_BOXD);
    let driver = BoxdDriver::new();
    let mut ctx = boxd_ctx(&mock, &json!({ "region": "nyc" }));
    ctx.profile.endpoint_url = "https://api.boxd.example".to_string();

    assert_eq!(
        driver.capabilities(),
        SandboxCapabilities::for_kind(SandboxKind::Boxd)
    );
    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    assert!(probe.detail.contains("2 machine"), "{}", probe.detail);
    assert_eq!(probe.version.as_deref(), Some("boxd 9.9.9-test"));
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [list] [--json]", "ARGV [--version]"]
    );

    let vm = driver
        .create(&ctx, &spec("hr-nova-cap"))
        .await
        .expect("create");
    assert_eq!(vm.vm_id, "hr-nova-cap");
    assert_eq!(vm.state, SandboxState::Running);
    assert_eq!(
        vm.preview_url.as_deref(),
        Some("https://hr-nova-cap.boxd.sh/")
    );
    assert_eq!(
        mock.drain("argv.log"),
        [
            "ARGV [machine] [new] [hr-nova-cap] [--json] [--vcpu] [2] [--memory] [8G] [--from-snapshot] [base-image] [--auto-suspend-timeout=600] [--delete-after=86400] [--isolated] [--label] [helmroom/mission=m-1]"
        ]
    );

    let seen = driver.inspect(&ctx, "hr-nova-cap").await.expect("inspect");
    assert_eq!(seen.state, SandboxState::Running);
    assert_eq!((seen.vcpu, seen.memory_mib), (Some(2), Some(8_192)));
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [get] [hr-nova-cap] [--json]"]
    );
    for (status, state) in [
        ("standby", SandboxState::Paused),
        ("hibernated", SandboxState::Hibernated),
        ("stopped", SandboxState::Stopped),
        ("starting", SandboxState::Starting),
        ("destroying", SandboxState::Destroying),
        ("failed", SandboxState::Failed),
        ("something-new", SandboxState::Failed),
    ] {
        mock.set_state("hr-nova-cap", status);
        let got = driver.inspect(&ctx, "hr-nova-cap").await.expect("inspect");
        assert_eq!(got.state, state, "{status}");
    }
    let stuck = driver
        .resume(&ctx, "hr-nova-cap")
        .await
        .expect_err("a failed machine cannot be woken");
    assert_eq!(stuck.code, ErrorCode::Conflict);
    mock.set_state("hr-nova-cap", "running");
    mock.drain("argv.log");

    let paused = driver.pause(&ctx, "hr-nova-cap").await.expect("pause");
    assert_eq!(paused.state, SandboxState::Paused);
    assert_eq!(
        mock.drain("argv.log"),
        [
            "ARGV [machine] [pause] [hr-nova-cap] [--json]",
            "ARGV [machine] [get] [hr-nova-cap] [--json]"
        ]
    );

    // why: boxd has one wake command per kind of sleep, and resume must pick the right one
    for (status, verb) in [
        ("standby", "resume"),
        ("hibernated", "wake"),
        ("stopped", "start"),
    ] {
        mock.set_state("hr-nova-cap", status);
        let woken = driver.resume(&ctx, "hr-nova-cap").await.expect("resume");
        assert_eq!(woken.state, SandboxState::Running, "{status}");
        assert_eq!(
            mock.drain("argv.log"),
            [
                "ARGV [machine] [get] [hr-nova-cap] [--json]".to_string(),
                format!("ARGV [machine] [{verb}] [hr-nova-cap] [--json]"),
                "ARGV [machine] [get] [hr-nova-cap] [--json]".to_string(),
            ],
            "{status}"
        );
    }
    driver
        .resume(&ctx, "hr-nova-cap")
        .await
        .expect("resume a running machine");
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [get] [hr-nova-cap] [--json]"],
        "a running machine is left alone"
    );

    let fork = driver
        .fork(&ctx, "hr-nova-cap", &spec("hr-nova-scout"))
        .await
        .expect("fork");
    assert_eq!(fork.vm_id, "hr-nova-scout");
    assert_eq!(
        fork.state,
        SandboxState::Starting,
        "boot \"starting\" means not ready yet"
    );
    assert_eq!(
        mock.drain("argv.log"),
        [
            "ARGV [machine] [fork] [hr-nova-cap] [hr-nova-scout] [--json] [--auto-suspend-timeout=600] [--delete-after=86400] [--isolated] [--label] [helmroom/mission=m-1]"
        ]
    );

    let snapshot = driver
        .snapshot(&ctx, "hr-nova-cap", "before-refactor")
        .await
        .expect("snapshot");
    assert_eq!(snapshot.snapshot_id, "before-refactor");
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [checkpoint] [save] [hr-nova-cap] [before-refactor] [--json]"]
    );
    let restored = driver
        .restore(&ctx, "hr-nova-cap", "before-refactor")
        .await
        .expect("restore");
    assert_eq!(restored.state, SandboxState::Running);
    assert_eq!(
        mock.drain("argv.log"),
        [
            "ARGV [machine] [checkpoint] [restore] [hr-nova-cap] [before-refactor] [-y] [--json]",
            "ARGV [machine] [get] [hr-nova-cap] [--json]"
        ]
    );
    let no_such = driver
        .restore(&ctx, "hr-nova-cap", "never-saved")
        .await
        .expect_err("unknown checkpoint");
    assert_eq!(no_such.code, ErrorCode::NotFound);
    mock.drain("argv.log");

    let private = driver
        .expose_port(&ctx, "hr-nova-cap", 3000, false)
        .await
        .expect_err("boxd has no private preview");
    assert_eq!(private.code, ErrorCode::InvalidInput);
    assert!(
        mock.drain("argv.log").is_empty(),
        "nothing is published unless a public port was asked for"
    );
    for _ in 0..2 {
        let port = driver
            .expose_port(&ctx, "hr-nova-cap", 3000, true)
            .await
            .expect("expose");
        assert_eq!(port.url, "https://p3000.hr-nova-cap.boxd.sh/");
        assert!(port.public);
        assert_eq!(
            mock.drain("argv.log"),
            [
                "ARGV [machine] [proxy] [add] [p3000] [--vm] [hr-nova-cap] [--port] [3000] [--json]",
                "ARGV [machine] [get] [hr-nova-cap] [--json]"
            ],
            "exposing a port twice gives the same address"
        );
    }

    driver.destroy(&ctx, "hr-nova-cap").await.expect("destroy");
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [remove] [hr-nova-cap] [-y] [--json]"]
    );
    driver
        .destroy(&ctx, "hr-nova-cap")
        .await
        .expect("destroying a machine that is gone succeeds");
    let gone = driver.inspect(&ctx, "hr-nova-cap").await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);

    let auth = mock.lines("auth.log");
    assert!(!auth.is_empty());
    for line in auth {
        assert_eq!(
            line,
            format!("{BOXD_TOKEN}|https://api.boxd.example|nyc"),
            "token, API address and region reach every call through the environment"
        );
    }
    mock.assert_env_scrubbed(&["BOXD_TOKEN", "BOXD_API_URL", "BOXD_REGION"]);
}

#[tokio::test]
async fn boxd_exec_streams_output_keeps_secrets_off_argv_and_stops_on_cancel_or_timeout() {
    let mock = Mock::new("boxd", MOCK_BOXD);
    let driver = BoxdDriver::new();
    let ctx = boxd_ctx(&mock, &Value::Null);
    let guest = tempfile::tempdir().expect("guest dir");
    let cwd = std::fs::canonicalize(guest.path())
        .expect("canonical")
        .display()
        .to_string();

    let mut streamed =
        ExecSpec::shell("echo one; sleep 1; echo \"two $WHO\"; echo warn >&2; pwd; cat; exit 7")
            .with_cwd(cwd.clone());
    streamed.env = vec![("WHO".to_string(), "s3cr3t-val; `id` $HOME it's".to_string())];
    let (outcome, events, took) =
        timed_exec(&driver, &ctx, "hr-exec", &streamed, &CancelToken::new()).await;
    assert_eq!(outcome.expect("exec"), ExecOutcome::exited(7));
    assert_eq!(
        stdout_of(&events),
        format!("one\ntwo s3cr3t-val; `id` $HOME it's\n{cwd}\n"),
        "the environment value arrives untouched and the command reads no stray stdin"
    );
    assert_eq!(stderr_of(&events), "warn\n");
    assert!(
        took.saturating_sub(events[0].0) >= Duration::from_millis(700),
        "the first line arrives while the command still runs, not when it ends: first at {:?} of {took:?}",
        events[0].0
    );
    assert_eq!(
        mock.drain("argv.log"),
        ["ARGV [machine] [exec] [hr-exec] [--] [sh] [-s]"],
        "the host command line holds only fixed words"
    );
    let script = mock.drain("stdin.log").join("\n");
    assert!(
        script.contains("export WHO='s3cr3t-val; `id` $HOME it'\\''s'"),
        "the environment travels on stdin, quoted: {script}"
    );
    assert!(script.contains(&format!("cd {cwd} ||")));

    let missing_dir = ExecSpec::shell("echo never").with_cwd("/no/such/helmroom/dir");
    let got = run(&driver, &ctx, "hr-exec", &missing_dir).await;
    assert_eq!(got.outcome.exit_code, 96);
    assert_eq!(got.stdout_text(), "");
    assert!(got.stderr_text().contains("working directory"));
    mock.drain("argv.log");

    let marker = guest.path().join("kept-running");
    let slow = ExecSpec::shell(format!(
        "echo started; sleep 2; touch {}; sleep 60",
        sh_quote(&marker.display().to_string())
    ));
    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel.cancel();
        })
    };
    let (outcome, events, took) = timed_exec(&driver, &ctx, "hr-exec", &slow, &cancel).await;
    stopper.await.expect("stopper");
    assert!(outcome.expect("cancelled exec").canceled);
    assert_eq!(stdout_of(&events), "started\n");
    assert!(took < Duration::from_secs(12), "{took:?}");
    assert_eq!(
        mock.drain("argv.log"),
        [
            "ARGV [machine] [exec] [hr-exec] [--] [sh] [-s]",
            "ARGV [machine] [exec] [hr-exec] [--] [sh] [-s]"
        ],
        "a second call stops the command inside the machine"
    );
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    assert!(
        !marker.exists(),
        "cancelling stops the guest command, which runs in its own session, instead of leaving it behind"
    );

    let limited = ExecSpec::shell(format!(
        "echo begin; sleep 2; touch {}; sleep 60",
        sh_quote(&marker.display().to_string())
    ))
    .with_timeout(Duration::from_millis(500));
    let (outcome, events, took) =
        timed_exec(&driver, &ctx, "hr-exec", &limited, &CancelToken::new()).await;
    let outcome = outcome.expect("timed out exec");
    assert!(outcome.timed_out && !outcome.canceled);
    assert_eq!(outcome.exit_code, 124);
    assert_eq!(stdout_of(&events), "begin\n");
    assert!(took < Duration::from_secs(12), "{took:?}");
    assert_eq!(
        mock.drain("argv.log")[0],
        "ARGV [machine] [exec] [hr-exec] [--timeout] [30] [--] [sh] [-s]",
        "boxd is told a later limit as a backstop"
    );
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    assert!(!marker.exists(), "a timed-out command is stopped too");

    for line in mock.lines("auth.log") {
        assert!(line.starts_with(&format!("{BOXD_TOKEN}|")));
    }
    let everything_on_argv = std::fs::read_to_string(mock.path("argv.log")).unwrap_or_default();
    assert!(!everything_on_argv.contains("s3cr3t") && !everything_on_argv.contains(BOXD_TOKEN));
}

#[tokio::test]
async fn boxd_files_round_trip_and_missing_folders_are_made() {
    let mock = Mock::new("boxd", MOCK_BOXD);
    let driver = BoxdDriver::new();
    let ctx = boxd_ctx(&mock, &Value::Null);
    let guest = tempfile::tempdir().expect("guest dir");
    let root = std::fs::canonicalize(guest.path()).expect("canonical");

    let flat = format!("{}/notes.md", root.display());
    driver
        .upload(&ctx, "hr-files", &flat, b"# hello\n")
        .await
        .expect("upload into an existing folder");
    assert_eq!(std::fs::read(&flat).expect("on disk"), b"# hello\n");
    assert_eq!(
        mock.drain("argv.log"),
        [format!("ARGV [machine] [cp] [-] [hr-files:{flat}]")],
        "one copy is enough when the folder exists"
    );

    let binary: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    let deep = format!("{}/build/deep er/it's out.bin", root.display());
    driver
        .upload(&ctx, "hr-files", &deep, &binary)
        .await
        .expect("upload into a missing folder");
    assert!(
        std::fs::read(&deep).expect("deep on disk") == binary,
        "the bytes arrive unchanged"
    );
    assert_eq!(
        mock.drain("argv.log"),
        [
            format!("ARGV [machine] [cp] [-] [hr-files:{deep}]"),
            "ARGV [machine] [exec] [hr-files] [--] [sh] [-s]".to_string(),
            format!("ARGV [machine] [cp] [-] [hr-files:{deep}]"),
        ],
        "the folder is made only after a copy failed, then the copy is repeated"
    );

    let back = driver
        .download(&ctx, "hr-files", &deep, 1024 * 1024)
        .await
        .expect("download");
    assert!(back == binary);
    assert_eq!(
        mock.drain("argv.log"),
        [format!("ARGV [machine] [cp] [hr-files:{deep}] [-]")]
    );

    let over = driver
        .download(&ctx, "hr-files", &deep, 1_000)
        .await
        .expect_err("over the limit");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, "hr-files", &format!("{}/nope", root.display()), 1_000)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound, "{missing:?}");
}

#[tokio::test]
async fn boxd_refuses_unsafe_input_reports_a_missing_cli_and_times_out() {
    let mock = Mock::new("boxd", MOCK_BOXD);
    let driver = BoxdDriver::new();
    let ctx = boxd_ctx(&mock, &json!({ "cli_timeout_secs": 1 }));
    let (tx, _rx) = mpsc::channel(4);
    let cancel = CancelToken::new();

    for bad_id in [
        "../vm", "vm/1", "vm 1", "", "-rf", "--json", "a..b", "vm;id", "vm:x",
    ] {
        assert!(driver.inspect(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.destroy(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.pause(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.resume(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.fork(&ctx, bad_id, &spec("ok")).await.is_err());
        assert!(driver.fork(&ctx, "ok", &spec(bad_id)).await.is_err());
        assert!(
            driver.create(&ctx, &spec(bad_id)).await.is_err(),
            "{bad_id}"
        );
        assert!(driver.snapshot(&ctx, "ok", bad_id).await.is_err());
        assert!(driver.restore(&ctx, "ok", bad_id).await.is_err());
        assert!(driver.expose_port(&ctx, bad_id, 80, true).await.is_err());
        assert!(driver.upload(&ctx, bad_id, "/tmp/x", b"x").await.is_err());
        assert!(driver.download(&ctx, bad_id, "/tmp/x", 9).await.is_err());
        assert!(
            driver
                .exec_stream(&ctx, bad_id, &ExecSpec::new(["true"]), &tx, &cancel)
                .await
                .is_err()
        );
    }
    for bad_path in [
        "relative/file",
        "/work/../etc/passwd",
        "/a/./b",
        "/a\\b",
        "",
    ] {
        assert!(
            driver.upload(&ctx, "ok", bad_path, b"x").await.is_err(),
            "{bad_path}"
        );
        assert!(
            driver.download(&ctx, "ok", bad_path, 9).await.is_err(),
            "{bad_path}"
        );
    }
    let mut bad_image = spec("ok");
    bad_image.image = Some("--fork=other".to_string());
    assert!(driver.create(&ctx, &bad_image).await.is_err());
    let bad_env = ExecSpec {
        env: vec![("A B".to_string(), "1".to_string())],
        ..ExecSpec::new(["true"])
    };
    assert!(
        driver
            .exec_stream(&ctx, "ok", &bad_env, &tx, &cancel)
            .await
            .is_err()
    );
    assert!(
        driver
            .exec_stream(&ctx, "ok", &ExecSpec::default(), &tx, &cancel)
            .await
            .is_err()
    );
    assert!(
        mock.lines("argv.log").is_empty(),
        "nothing unsafe ever starts the CLI"
    );

    // why: a command with arguments or shell syntax as cli_command would run on the Helmroom host
    for bad_program in [
        "boxd --token x",
        "sh -c id",
        "/tmp/x; id",
        "./boxd",
        "bin/boxd",
        "../boxd",
        "-boxd",
    ] {
        let bad = cli_ctx(
            SandboxKind::Boxd,
            bad_program,
            BOXD_TOKEN,
            &Value::Null,
            SandboxCapabilities::NONE,
        );
        let err = driver.inspect(&bad, "ok").await.expect_err(bad_program);
        assert!(
            matches!(
                err.code,
                ErrorCode::InvalidInput | ErrorCode::WorktreeEscape
            ),
            "{bad_program}: {err:?}"
        );
    }

    let absent = cli_ctx(
        SandboxKind::Boxd,
        "/nonexistent/helmroom-test/boxd",
        BOXD_TOKEN,
        &Value::Null,
        SandboxCapabilities::NONE,
    );
    let err = driver.inspect(&absent, "ok").await.expect_err("no CLI");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("was not found"), "{}", err.message);
    let report = driver
        .probe(&absent)
        .await
        .expect("probe reports, never throws");
    assert!(!report.ok);
    assert!(!report.detail.contains(BOXD_TOKEN));

    let begun = Instant::now();
    let hung = driver.inspect(&ctx, "hang").await.expect_err("hangs");
    assert_eq!(hung.code, ErrorCode::ProviderUnavailable);
    assert!(hung.message.contains("did not finish"), "{}", hung.message);
    assert!(
        begun.elapsed() < Duration::from_secs(8),
        "a hanging CLI is stopped at the limit: {:?}",
        begun.elapsed()
    );
}

fn mock_ctx(mock: &Mock, extra: &Value, capabilities: SandboxCapabilities) -> DriverContext {
    cli_ctx(
        SandboxKind::CustomCli,
        &mock.program(),
        MOCK_TOKEN,
        extra,
        capabilities,
    )
}

#[tokio::test]
async fn custom_cli_probe_reports_capabilities_and_optional_verbs_fail_closed_until_probed() {
    let mock = Mock::new("helmroom-sandbox-mock", MOCK_DRIVER);
    let driver = CustomCliDriver::new();
    let unprobed = mock_ctx(&mock, &json!({ "region": "eu" }), SandboxCapabilities::NONE);

    assert_eq!(driver.capabilities(), SandboxCapabilities::NONE);
    for refused in [
        driver.pause(&unprobed, "cvm-1").await.map(|_| ()),
        driver.resume(&unprobed, "cvm-1").await.map(|_| ()),
        driver
            .fork(&unprobed, "cvm-1", &spec("f"))
            .await
            .map(|_| ()),
        driver.snapshot(&unprobed, "cvm-1", "s").await.map(|_| ()),
        driver.restore(&unprobed, "cvm-1", "s").await.map(|_| ()),
        driver
            .expose_port(&unprobed, "cvm-1", 80, false)
            .await
            .map(|_| ()),
    ] {
        let err = refused.expect_err("optional verbs are off until a probe turned them on");
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
    assert!(
        mock.lines("argv.log").is_empty(),
        "a refused verb never starts the program"
    );

    let report = driver.probe(&unprobed).await.expect("probe");
    assert!(report.ok, "{}", report.detail);
    assert_eq!(report.detail, "mock cloud reachable");
    assert_eq!(report.version.as_deref(), Some("mock 1.2.3"));
    assert_eq!(
        report.capabilities,
        Some(ALL_OPTIONAL),
        "what the program named is on, what it left out stays off"
    );
    assert_eq!(
        mock.drain("argv.log"),
        ["1 probe"],
        "the verb is the only argument"
    );
    assert_eq!(
        mock.requests(),
        [json!({
            "protocol": 1,
            "verb": "probe",
            "profile": {
                "id": "sbx-0123456789abcdef0123456789abcdef",
                "name": unprobed.profile.name,
                "endpoint_url": "",
                "default_image": "",
                "network_isolated": false,
                "extra_config": { "region": "eu" }
            }
        })]
    );
    assert_eq!(mock.lines("auth.log"), [format!("{MOCK_TOKEN}|1|")]);
    mock.assert_env_scrubbed(&["HELMROOM_SANDBOX_TOKEN", "HELMROOM_SANDBOX_PROTOCOL"]);

    // why: the credential variable is the profile's choice, and the program must find it under that name only
    let mut renamed = mock_ctx(&mock, &Value::Null, SandboxCapabilities::NONE);
    renamed.profile.auth_env_var = "MYCLOUD_API_KEY".to_string();
    assert!(driver.probe(&renamed).await.expect("probe").ok);
    assert_eq!(mock.lines("auth.log")[1], format!("|1|{MOCK_TOKEN}"));
    mock.assert_env_scrubbed(&[
        "HELMROOM_SANDBOX_TOKEN",
        "HELMROOM_SANDBOX_PROTOCOL",
        "MYCLOUD_API_KEY",
    ]);
}

#[tokio::test]
async fn custom_cli_lifecycle_speaks_the_protocol() {
    let mock = Mock::new("helmroom-sandbox-mock", MOCK_DRIVER);
    let driver = CustomCliDriver::new();
    let ctx = mock_ctx(&mock, &Value::Null, ALL_OPTIONAL);
    let profile_json = json!({
        "id": "sbx-0123456789abcdef0123456789abcdef",
        "name": ctx.profile.name,
        "endpoint_url": "",
        "default_image": "",
        "network_isolated": false,
        "extra_config": null
    });
    let spec_json = |name: &str| {
        json!({
            "name": name,
            "image": "base-image",
            "vcpu": 2,
            "memory_mib": 8192,
            "disk_gib": 20,
            "idle_pause_secs": 600,
            "ttl_secs": 86400,
            "network_isolated": true,
            "labels": { "helmroom/mission": "m-1", "Bad Key": "dropped" }
        })
    };

    let vm = driver
        .create(&ctx, &spec("hr-nova-cap"))
        .await
        .expect("create");
    assert_eq!(vm.vm_id, "cvm-1");
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(vm.state, SandboxState::Starting);
    assert_eq!(vm.preview_url.as_deref(), Some("https://cvm-1.mock.test/"));
    assert_eq!(
        (vm.vcpu, vm.memory_mib, vm.disk_gib),
        (Some(2), Some(4_096), Some(20))
    );
    assert_eq!(
        mock.requests(),
        [json!({
            "protocol": 1, "verb": "create", "profile": profile_json,
            "spec": spec_json("hr-nova-cap")
        })]
    );

    let seen = driver.inspect(&ctx, "cvm-1").await.expect("inspect");
    assert_eq!(seen.state, SandboxState::Running);
    let paused = driver.pause(&ctx, "cvm-1").await.expect("pause");
    assert_eq!(paused.state, SandboxState::Paused);
    assert_eq!(
        driver.inspect(&ctx, "cvm-1").await.expect("inspect").state,
        SandboxState::Paused
    );
    let resumed = driver.resume(&ctx, "cvm-1").await.expect("resume");
    assert_eq!(resumed.state, SandboxState::Running);
    let by_id = |verb: &str| json!({ "protocol": 1, "verb": verb, "profile": profile_json, "vm_id": "cvm-1" });
    assert_eq!(
        mock.requests(),
        [
            by_id("inspect"),
            by_id("pause"),
            by_id("inspect"),
            by_id("resume")
        ]
    );

    let fork = driver
        .fork(&ctx, "cvm-1", &spec("hr-nova-scout"))
        .await
        .expect("fork");
    assert_eq!(fork.vm_id, "cvm-1-fork");
    assert_eq!(fork.name, "hr-nova-scout");
    let snapshot = driver
        .snapshot(&ctx, "cvm-1", "before-refactor")
        .await
        .expect("snapshot");
    assert_eq!(snapshot.snapshot_id, "snap-7");
    assert_eq!(snapshot.name, "before-refactor");
    driver
        .restore(&ctx, "cvm-1", "snap-7")
        .await
        .expect("restore");
    let port = driver
        .expose_port(&ctx, "cvm-1", 8080, false)
        .await
        .expect("expose");
    assert_eq!(port.url, "https://8080-cvm-1.mock.test/");
    assert!(
        port.public,
        "a program that could only publish the port openly says so, and that is reported"
    );
    assert_eq!(
        mock.requests(),
        [
            json!({
                "protocol": 1, "verb": "fork", "profile": profile_json,
                "vm_id": "cvm-1", "spec": spec_json("hr-nova-scout")
            }),
            json!({
                "protocol": 1, "verb": "snapshot", "profile": profile_json,
                "vm_id": "cvm-1", "name": "before-refactor"
            }),
            json!({
                "protocol": 1, "verb": "restore", "profile": profile_json,
                "vm_id": "cvm-1", "snapshot_id": "snap-7"
            }),
            json!({
                "protocol": 1, "verb": "expose_port", "profile": profile_json,
                "vm_id": "cvm-1", "port": 8080, "public": false
            }),
        ]
    );

    driver.destroy(&ctx, "cvm-1").await.expect("destroy");
    driver
        .destroy(&ctx, "cvm-1")
        .await
        .expect("destroying a VM that is gone succeeds");
    let gone = driver.inspect(&ctx, "cvm-1").await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);
    assert!(gone.message.contains("no vm cvm-1"), "{}", gone.message);
    assert_eq!(
        mock.drain("argv.log"),
        [
            "1 create",
            "1 inspect",
            "1 pause",
            "1 inspect",
            "1 resume",
            "1 fork",
            "1 snapshot",
            "1 restore",
            "1 expose_port",
            "1 destroy",
            "1 destroy",
            "1 inspect"
        ]
    );
    for line in mock.lines("auth.log") {
        assert_eq!(line, format!("{MOCK_TOKEN}|1|"));
    }
    mock.assert_env_scrubbed(&["HELMROOM_SANDBOX_TOKEN", "HELMROOM_SANDBOX_PROTOCOL"]);
}

#[tokio::test]
async fn custom_cli_exec_streams_events_and_stops_on_cancel_or_timeout() {
    let mock = Mock::new("helmroom-sandbox-mock", MOCK_DRIVER);
    let driver = CustomCliDriver::new();
    let ctx = mock_ctx(&mock, &Value::Null, ALL_OPTIONAL);
    let scenario = |name: &str| ExecSpec::new([name.to_string()]);

    let mut emit =
        ExecSpec::new(["emit", "--flag", "the secret prompt; $(id)"]).with_cwd("/workspace/app");
    emit.env = vec![("WHO".to_string(), "it's $HOME; id".to_string())];
    emit.timeout = Some(Duration::from_secs(90));
    let (outcome, events, took) =
        timed_exec(&driver, &ctx, "cvm-1", &emit, &CancelToken::new()).await;
    assert_eq!(outcome.expect("exec"), ExecOutcome::exited(5));
    assert_eq!(
        stdout_of(&events),
        "one\nwho=it's $HOME; id cwd=/workspace/app\n",
        "output after the exit event and unknown event kinds are ignored"
    );
    assert_eq!(stderr_of(&events), "warn\n");
    assert!(
        took.saturating_sub(events[0].0) >= Duration::from_millis(700),
        "the first event is passed on while the command still runs: first at {:?} of {took:?}",
        events[0].0
    );
    assert_eq!(
        mock.drain("argv.log"),
        ["1 exec"],
        "arguments, prompt and environment are on stdin, never on the host command line"
    );
    let request = mock.requests().remove(0);
    assert_eq!(request["vm_id"], "cvm-1");
    assert_eq!(
        request["argv"],
        json!(["emit", "--flag", "the secret prompt; $(id)"])
    );
    assert_eq!(request["cwd"], "/workspace/app");
    assert_eq!(request["env"], json!({ "WHO": "it's $HOME; id" }));
    assert_eq!(request["timeout_secs"], 90);

    let (outcome, events, _) = timed_exec(
        &driver,
        &ctx,
        "cvm-1",
        &scenario("unterminated"),
        &CancelToken::new(),
    )
    .await;
    assert_eq!(
        outcome.expect("exit event without a line end"),
        ExecOutcome::exited(0)
    );
    assert!(events.is_empty());
    assert_eq!(mock.requests()[0]["timeout_secs"], Value::Null);

    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel.cancel();
        })
    };
    let (outcome, events, took) =
        timed_exec(&driver, &ctx, "cvm-1", &scenario("slow"), &cancel).await;
    stopper.await.expect("stopper");
    assert!(outcome.expect("cancelled exec").canceled);
    assert_eq!(stdout_of(&events), "started\n");
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert_eq!(
        mock.drain("signals"),
        ["term"],
        "the program is asked to stop with SIGTERM so it can stop the guest command"
    );

    // why: a program that ignores the limit it was given is stopped by Helmroom a few seconds later
    let ignored = scenario("slow").with_timeout(Duration::from_millis(300));
    let (outcome, _, took) =
        timed_exec(&driver, &ctx, "cvm-1", &ignored, &CancelToken::new()).await;
    let outcome = outcome.expect("timed out exec");
    assert!(outcome.timed_out && !outcome.canceled);
    assert!(
        took >= Duration::from_secs(3) && took < Duration::from_secs(12),
        "{took:?}"
    );
    assert_eq!(mock.drain("signals"), ["term"]);
    assert_eq!(
        mock.requests().last().expect("request")["timeout_secs"],
        1,
        "a limit under a second is rounded up, not dropped"
    );

    let honoured = scenario("selftimeout").with_timeout(Duration::from_millis(900));
    let (outcome, events, took) =
        timed_exec(&driver, &ctx, "cvm-1", &honoured, &CancelToken::new()).await;
    assert_eq!(
        outcome.expect("program reported the timeout"),
        ExecOutcome::timed_out()
    );
    assert_eq!(stdout_of(&events), "begin\n");
    assert!(took < Duration::from_secs(3), "{took:?}");

    let (outcome, events, _) = timed_exec(
        &driver,
        &ctx,
        "cvm-1",
        &scenario("noexit"),
        &CancelToken::new(),
    )
    .await;
    let err = outcome.expect_err("no exit event");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("exit code 4"), "{}", err.message);
    assert!(err.message.contains("without an exit event"));
    assert!(
        !err.message.contains(MOCK_TOKEN) && err.message.contains("[redacted]"),
        "the program's stderr is shown without the credential: {}",
        err.message
    );
    assert_eq!(stdout_of(&events), "half\n");

    let (outcome, _, _) = timed_exec(
        &driver,
        &ctx,
        "cvm-1",
        &scenario("garbage"),
        &CancelToken::new(),
    )
    .await;
    assert_eq!(
        outcome.expect_err("not an event").code,
        ErrorCode::ProviderUnavailable
    );
    let (outcome, _, _) = timed_exec(
        &driver,
        &ctx,
        "cvm-1",
        &scenario("vmgone"),
        &CancelToken::new(),
    )
    .await;
    let err = outcome.expect_err("error event");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(err.message.contains("vm vanished"));
}

#[tokio::test]
async fn custom_cli_files_round_trip_within_limits() {
    let mock = Mock::new("helmroom-sandbox-mock", MOCK_DRIVER);
    let driver = CustomCliDriver::new();
    let ctx = mock_ctx(&mock, &Value::Null, SandboxCapabilities::NONE);
    let guest = tempfile::tempdir().expect("guest dir");
    let root = std::fs::canonicalize(guest.path()).expect("canonical");

    let binary: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let path = format!("{}/build/deep er/out.bin", root.display());
    driver
        .upload(&ctx, "cvm-1", &path, &binary)
        .await
        .expect("upload");
    assert!(std::fs::read(&path).expect("on disk") == binary);
    let request = mock.requests().remove(0);
    assert_eq!(request["verb"], "upload");
    assert_eq!(request["vm_id"], "cvm-1");
    assert_eq!(request["path"], path.as_str());

    let back = driver
        .download(&ctx, "cvm-1", &path, 1024 * 1024)
        .await
        .expect("download");
    assert!(back == binary, "a file comes back byte for byte");
    let request = mock.requests().remove(0);
    assert_eq!(request["verb"], "download");
    assert_eq!(request["max_bytes"], 1024 * 1024);

    let over = driver
        .download(&ctx, "cvm-1", &path, 1_000)
        .await
        .expect_err("the program sent more than was asked for");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, "cvm-1", &format!("{}/nope", root.display()), 1_000)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);

    let huge = vec![0u8; 32 * 1024 * 1024 + 1];
    mock.drain("argv.log");
    let too_big = driver
        .upload(&ctx, "cvm-1", &path, &huge)
        .await
        .expect_err("over the transfer limit");
    assert_eq!(too_big.code, ErrorCode::InvalidInput);
    assert!(
        mock.lines("argv.log").is_empty(),
        "a file over the limit never starts the program"
    );
}

#[tokio::test]
async fn custom_cli_rejects_bad_programs_bad_replies_and_bad_input() {
    let mock = Mock::new("helmroom-sandbox-mock", MOCK_DRIVER);
    let driver = CustomCliDriver::new();
    let ctx = mock_ctx(&mock, &json!({ "cli_timeout_secs": 1 }), ALL_OPTIONAL);
    let (tx, _rx) = mpsc::channel(4);
    let cancel = CancelToken::new();

    // why: cli_command names a program that runs on the Helmroom host, so only one `helmroom-sandbox-*` program with no arguments is ever started
    for bad_program in [
        "",
        "rm",
        "sh -c x",
        "/tmp/x; id",
        "/usr/bin/env",
        "./helmroom-sandbox-x",
        "bin/helmroom-sandbox-x",
        "../helmroom-sandbox-x",
        "/opt/../bin/helmroom-sandbox-x",
        "helmroom-sandbox-",
        "-helmroom-sandbox-x",
        "helmroom-sandbox-x --flag",
        "helmroom-sandbox-x|id",
        "$(helmroom-sandbox-x)",
    ] {
        let bad = cli_ctx(
            SandboxKind::CustomCli,
            bad_program,
            MOCK_TOKEN,
            &Value::Null,
            ALL_OPTIONAL,
        );
        for err in [
            driver.inspect(&bad, "cvm-1").await.map(|_| ()),
            driver.create(&bad, &spec("x")).await.map(|_| ()),
            driver.destroy(&bad, "cvm-1").await,
            driver.upload(&bad, "cvm-1", "/tmp/x", b"x").await,
            driver
                .exec_stream(&bad, "cvm-1", &ExecSpec::new(["true"]), &tx, &cancel)
                .await
                .map(|_| ()),
        ] {
            let err = err.expect_err(bad_program);
            assert!(
                matches!(
                    err.code,
                    ErrorCode::InvalidInput | ErrorCode::WorktreeEscape
                ),
                "{bad_program}: {err:?}"
            );
        }
        let report = driver
            .probe(&bad)
            .await
            .expect("probe reports, never throws");
        assert!(!report.ok, "{bad_program}");
    }

    let absent = cli_ctx(
        SandboxKind::CustomCli,
        "/nonexistent/helmroom-test/helmroom-sandbox-missing",
        MOCK_TOKEN,
        &Value::Null,
        ALL_OPTIONAL,
    );
    let err = driver
        .inspect(&absent, "cvm-1")
        .await
        .expect_err("no program");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("was not found"), "{}", err.message);
    assert!(!driver.probe(&absent).await.expect("probe").ok);

    for bad_id in ["../vm", "vm/1", "vm 1", "", "-rf", "a..b", "vm;id"] {
        assert!(driver.inspect(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.destroy(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.pause(&ctx, bad_id).await.is_err(), "{bad_id}");
        assert!(driver.fork(&ctx, bad_id, &spec("ok")).await.is_err());
        assert!(
            driver.create(&ctx, &spec(bad_id)).await.is_err(),
            "{bad_id}"
        );
        assert!(driver.snapshot(&ctx, "ok", bad_id).await.is_err());
        assert!(driver.restore(&ctx, "ok", bad_id).await.is_err());
        assert!(driver.expose_port(&ctx, bad_id, 80, true).await.is_err());
        assert!(driver.upload(&ctx, bad_id, "/tmp/x", b"x").await.is_err());
        assert!(
            driver
                .exec_stream(&ctx, bad_id, &ExecSpec::new(["true"]), &tx, &cancel)
                .await
                .is_err()
        );
    }
    for bad_path in [
        "relative/file",
        "/work/../etc/passwd",
        "/a/./b",
        "/a\\b",
        "",
    ] {
        assert!(driver.upload(&ctx, "ok", bad_path, b"x").await.is_err());
        assert!(driver.download(&ctx, "ok", bad_path, 9).await.is_err());
        let bad_cwd = ExecSpec::new(["true"]).with_cwd(bad_path);
        if !bad_path.is_empty() {
            assert!(
                driver
                    .exec_stream(&ctx, "ok", &bad_cwd, &tx, &cancel)
                    .await
                    .is_err(),
                "{bad_path}"
            );
        }
    }
    let mut insecure = mock_ctx(&mock, &Value::Null, ALL_OPTIONAL);
    insecure.profile.endpoint_url = "http://mycloud.example.com".to_string();
    assert_eq!(
        driver
            .inspect(&insecure, "cvm-1")
            .await
            .expect_err("plain http off this machine")
            .code,
        ErrorCode::TransportInsecure
    );
    assert!(
        mock.lines("argv.log").is_empty(),
        "nothing unsafe ever starts the program"
    );

    let crashed = driver.inspect(&ctx, "crash").await.expect_err("exit 3");
    assert_eq!(crashed.code, ErrorCode::ProviderUnavailable);
    assert!(
        crashed.message.contains("exit code 3"),
        "{}",
        crashed.message
    );
    assert!(
        !crashed.message.contains(MOCK_TOKEN) && crashed.message.contains("[redacted]"),
        "a program that prints the credential cannot make it appear in an error: {}",
        crashed.message
    );
    let busy = driver.inspect(&ctx, "busy").await.expect_err("ok:false");
    assert_eq!(busy.code, ErrorCode::Conflict);
    assert!(busy.message.contains("vm is busy") && !busy.message.contains(MOCK_TOKEN));

    for (vm, why) in [
        ("garbage", "a reply that is not JSON"),
        ("evil", "a VM id that could not be a safe argument"),
        ("odd", "a state the protocol does not define"),
    ] {
        let err = driver.inspect(&ctx, vm).await.expect_err(why);
        assert_eq!(err.code, ErrorCode::ProviderUnavailable, "{why}: {err:?}");
    }

    let begun = Instant::now();
    let hung = driver.inspect(&ctx, "hang").await.expect_err("hangs");
    assert_eq!(hung.code, ErrorCode::ProviderUnavailable);
    assert!(hung.message.contains("did not finish"), "{}", hung.message);
    assert!(
        begun.elapsed() < Duration::from_secs(8),
        "a hanging program is stopped at the limit: {:?}",
        begun.elapsed()
    );
}
