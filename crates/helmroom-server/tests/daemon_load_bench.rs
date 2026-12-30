#![forbid(unsafe_code)]
//! Fleet payload sizes, chat latency under write load, and what live agent runs cost the daemon, on a fixture
//! shaped like a long-lived install: 32 Captains, 956 crewmates of which 939 are finished, and runs that each
//! work in a checkout of 50,000 files.
//!
//! Ignored by default because seeding takes a while. Run it with
//! `HELMROOM_OFFLINE=1 cargo test -p helmroom-server --release --test daemon_load_bench -- --ignored --nocapture --test-threads 1`.
//! Offline mode keeps the model lists fetched from the network out of the memory measured here.
//! It uses only calls that older versions also have, so the same file measures a release before this one.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use helmroom_core::auth::Principal;
use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{Mission, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, ChangedSharedFile};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CAPTAINS: usize = 32;
const CREWMATES: usize = 956;
const LIVE_CREWMATES: usize = 17;
const WRITER_THREADS: usize = 4;
const CHAT_PHASE_LIMIT: Duration = Duration::from_secs(120);
const CHAT_GIVE_UP_AFTER: Duration = Duration::from_secs(300);

fn env_size(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(default)
}

fn percentile(sorted: &[Duration], pct: usize) -> f64 {
    let idx = ((sorted.len() * pct).div_ceil(100)).clamp(1, sorted.len()) - 1;
    sorted[idx].as_secs_f64() * 1000.0
}

type Crew = (Mission, Vec<Worker>);

fn seed_fleet(
    store: &CaptainStore,
    op: &Principal,
) -> Result<Vec<Crew>, Box<dyn std::error::Error>> {
    let mut crews = Vec::with_capacity(CAPTAINS);
    let mut made = 0usize;
    for c in 0..CAPTAINS {
        let mission = store.create_mission_named(
            op,
            Some(&format!("Captain {c}")),
            Some("nova"),
            &format!("Synthetic crew {c}"),
            "Synthetic load benchmark",
            "",
            "main",
            ProviderPlan::Claude,
        )?;
        let share = (CREWMATES - made).div_ceil(CAPTAINS - c);
        let mut workers = Vec::with_capacity(share);
        for w in 0..share {
            let worker = store.spawn_worker_nested(
                op,
                &mission.id,
                None,
                Some(&format!("Crew {c}-{w}")),
                Some("orb"),
                &format!("Wave {w}: synthetic task with a realistic title length"),
                &"Synthetic prompt line that stands in for a long briefing. ".repeat(40),
                ProviderPlan::Claude,
            )?;
            // why: the first crewmates stay live, one per Captain until the share is used up
            if made >= LIVE_CREWMATES {
                store.abort_worker_subtree(
                    op,
                    &worker.id,
                    "Finished: shipped the change, opened the pull request, reported the test counts and the measured numbers back to the Captain.",
                )?;
            }
            workers.push(worker);
            made += 1;
        }
        crews.push((mission, workers));
    }
    Ok(crews)
}

async fn measure_get(
    client: &reqwest::Client,
    url: &str,
    path: &str,
    samples: usize,
) -> Result<(f64, f64, usize, Value), Box<dyn std::error::Error>> {
    let mut times = Vec::with_capacity(samples);
    let mut last = Vec::new();
    for i in 0..samples + 3 {
        let started = Instant::now();
        let resp = client.get(format!("{url}{path}")).send().await?;
        let status = resp.status();
        let body = resp.bytes().await?;
        let elapsed = started.elapsed();
        assert!(status.is_success(), "GET {path} returned {status}");
        if i >= 3 {
            times.push(elapsed);
            last = body.to_vec();
        }
    }
    times.sort();
    let value = serde_json::from_slice(&last)?;
    Ok((
        percentile(&times, 50),
        percentile(&times, 95),
        last.len(),
        value,
    ))
}

fn run_file_paths(run_files: usize) -> Vec<String> {
    (0..run_files)
        .map(|i| {
            format!(
                "worktrees/wt-{}/crates/pkg-{}/src/module_{i}.rs",
                i % 5,
                i % 23
            )
        })
        .collect()
}

fn changed_files(paths: &[String], mtime: i64) -> Vec<ChangedSharedFile<'_>> {
    paths
        .iter()
        .map(|path| ChangedSharedFile {
            path,
            size_bytes: 512,
            mtime,
        })
        .collect()
}

/// Gives a mission one author row per file, the way many earlier runs left them.
fn seed_author_rows(store: &CaptainStore, mission: &Mission, paths: &[String]) {
    let ws = WorkspaceId::default_workspace();
    // why: one run adds a bounded number of new rows, so a large mission is built from many small runs
    for batch in paths.chunks(1_000) {
        let files = changed_files(batch, 1_600_000_000);
        let _ = store.record_run_disk_activity(&ws, &mission.id, "Crew", &files, &[], &[]);
    }
}

/// What the end of one agent run that touched a whole checkout writes, over and over.
fn record_runs(
    store: &CaptainStore,
    mission: &Mission,
    paths: &[String],
    stop: &AtomicBool,
    runs: &AtomicUsize,
) {
    let ws = WorkspaceId::default_workspace();
    let mut round = 0i64;
    while !stop.load(Ordering::Acquire) {
        let files = changed_files(paths, 1_700_000_000 + round);
        let _ = store.record_run_disk_activity(&ws, &mission.id, "Crew", &files, &[], &[]);
        runs.fetch_add(1, Ordering::AcqRel);
        round += 1;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "seeds a large fleet; run on demand with --release -- --ignored --nocapture"]
async fn fleet_payloads_and_chat_latency_under_write_load() -> TestResult {
    let run_files = env_size("LOAD_BENCH_RUN_FILES", 50_000);
    let chat_sends = env_size("LOAD_BENCH_CHAT_SENDS", 200);
    let samples = env_size("LOAD_BENCH_SAMPLES", 40);

    let tmp = tempfile::tempdir()?;
    let store = Arc::new(CaptainStore::open(tmp.path().join("helmroom.db"))?);
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
    let seed_started = Instant::now();
    let crews = seed_fleet(&store, &op)?;
    println!(
        "seeded {CAPTAINS} captains and {CREWMATES} crewmates ({LIVE_CREWMATES} live) in {:.1}s",
        seed_started.elapsed().as_secs_f64()
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::SimulatedDemo,
        url.clone(),
    ));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(AppState::new(
        Arc::clone(&store),
        supervisor,
        AppConfig {
            listen: addr,
            data_dir: tmp.path().to_path_buf(),
            assets_dir: None,
            secure_cookies: false,
            no_terminal: false,
            allow_unbootstrapped_loopback: true,
        },
        rx,
    )?);
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut shut_rx = tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });

    let mut default_headers = reqwest::header::HeaderMap::new();
    default_headers.insert(
        PROTOCOL_HEADER,
        reqwest::header::HeaderValue::from_str(&PROTOCOL_VERSION.to_string())?,
    );
    let client = reqwest::Client::builder()
        .default_headers(default_headers)
        .timeout(Duration::from_secs(120))
        .build()?;

    println!("\n| endpoint | p50 ms | p95 ms | response KiB | entries |");
    println!("|---|---:|---:|---:|---:|");
    for (path, label, count_key) in [
        ("/v1/topology", "topology", "worker_run_states"),
        ("/v1/workers?lite=1", "workers lite", "workers"),
        (
            "/v1/workers?lite=1&terminal_limit=50",
            "workers lite, 50 finished",
            "workers",
        ),
        (
            "/v1/workers?lite=1&active_only=1",
            "workers lite, live only",
            "workers",
        ),
    ] {
        let (p50, p95, bytes, value) = measure_get(&client, &url, path, samples).await?;
        let entries = match &value[count_key] {
            Value::Array(items) => items.len(),
            Value::Object(map) => map.len(),
            _ => 0,
        };
        println!(
            "| {label} | {p50:.2} | {p95:.2} | {:.0} | {entries} {count_key} |",
            bytes as f64 / 1024.0
        );
    }

    let chat_mission = crews[0].0.clone();
    let paths = Arc::new(run_file_paths(run_files));
    let seed_started = Instant::now();
    for (mission, _) in &crews[1..=WRITER_THREADS] {
        seed_author_rows(&store, mission, &paths);
    }
    println!(
        "\nseeded {run_files} recorded files in each of {WRITER_THREADS} missions in {:.1}s",
        seed_started.elapsed().as_secs_f64()
    );
    let stop = Arc::new(AtomicBool::new(false));
    let runs = Arc::new(AtomicUsize::new(0));
    let writers: Vec<_> = (0..WRITER_THREADS)
        .map(|t| {
            let (store, mission) = (Arc::clone(&store), crews[1 + t].0.clone());
            let (stop, runs, paths) = (Arc::clone(&stop), Arc::clone(&runs), Arc::clone(&paths));
            std::thread::spawn(move || record_runs(&store, &mission, &paths, &stop, &runs))
        })
        .collect();
    // why: the writers need a moment to fill their first transactions before the first send is timed
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut times = Vec::with_capacity(chat_sends);
    let mut unanswered = 0usize;
    let chat_started = Instant::now();
    for i in 0..chat_sends {
        // why: a version that keeps a message waiting for minutes is measured on the sends that fit in the time allowed
        if chat_started.elapsed() > CHAT_PHASE_LIMIT {
            break;
        }
        let started = Instant::now();
        let sent = client
            .post(format!("{url}/v1/chat"))
            .timeout(CHAT_GIVE_UP_AFTER)
            .json(&json!({ "mission_id": chat_mission.id, "body": format!("status check {i}") }))
            .send()
            .await;
        match sent {
            Ok(resp) => {
                let status = resp.status();
                let _ = resp.bytes().await?;
                assert!(status.is_success(), "POST /v1/chat returned {status}");
            }
            Err(err) if err.is_timeout() => unanswered += 1,
            Err(err) => return Err(err.into()),
        }
        times.push(started.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let chat_window = chat_started.elapsed();
    let runs_recorded = runs.load(Ordering::Acquire);
    stop.store(true, Ordering::Release);
    for writer in writers {
        let _ = writer.join();
    }
    times.sort();
    println!(
        "POST /v1/chat while {WRITER_THREADS} threads record runs of {run_files} changed files each ({runs_recorded} runs recorded in {:.1}s):",
        chat_window.as_secs_f64()
    );
    println!(
        "  {} sends, {unanswered} unanswered after {}s: p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, slowest {:.2} ms",
        times.len(),
        CHAT_GIVE_UP_AFTER.as_secs(),
        percentile(&times, 50),
        percentile(&times, 95),
        percentile(&times, 99),
        percentile(&times, 100),
    );

    let _ = tx.send(true);
    Ok(())
}

/// CPU seconds this process has used so far and its anonymous resident memory in MiB, where the OS reports them.
#[cfg(unix)]
fn process_cost() -> Option<(f64, f64)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    // why: Linux reports CPU time in hundredths of a second on every build
    let ticks = fields.get(11)?.parse::<f64>().ok()? + fields.get(12)?.parse::<f64>().ok()?;
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let anon_kib: f64 = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some((ticks / 100.0, anon_kib / 1024.0))
}

/// A stand-in for an agent CLI. It streams reply text and tool calls that name workspace files, 20 lines a
/// second, until the stop file appears.
#[cfg(unix)]
const STREAMING_CLI: &str = r#"#!/usr/bin/env bash
STOP="@STOP@"
FILES=@FILES@
sid="sess-$$"
echo "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"$sid\"}"
i=0
while [ ! -e "$STOP" ] && [ "$SECONDS" -lt @MAX_SECS@ ]; do
  for _ in 1 2 3 4; do
    i=$((i + 1))
    n=$(((i * 37 + $$) % FILES))
    if [ $((i % 4)) -eq 0 ]; then
      echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"sed -n 1,80p worktrees/wt-$((n % 8))/crates/pkg-$((n % 61))/src/dir_$((n % 13))/module_$n.rs\"}}]},\"parent_tool_use_id\":null,\"session_id\":\"$sid\"}"
    else
      echo "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Working through the next step and checking the result before moving on. \"}},\"parent_tool_use_id\":null,\"session_id\":\"$sid\"}"
    fi
  done
  sleep 0.2
done
echo "{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"$sid\",\"result\":\"done\"}"
"#;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs live agent stand-ins in a large workspace; run on demand with --release -- --ignored --nocapture"]
async fn daemon_cost_while_live_runs_stream_in_a_large_workspace() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let files = env_size("LOAD_BENCH_WORKSPACE_FILES", 50_000);
    let live_runs = env_size("LOAD_BENCH_LIVE_RUNS", 17);
    let seconds = env_size("LOAD_BENCH_SECONDS", 15);

    let tmp = tempfile::tempdir()?;
    let stop_file = tmp.path().join("stop");
    let cli = tmp.path().join("streaming-cli");
    std::fs::write(
        &cli,
        STREAMING_CLI
            .replace("@STOP@", &stop_file.display().to_string())
            .replace("@FILES@", &files.to_string())
            .replace("@MAX_SECS@", &(seconds + 90).to_string()),
    )?;
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))?;

    let store = Arc::new(CaptainStore::open(tmp.path().join("helmroom.db"))?);
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::Live,
        url.clone(),
    ));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(AppState::new(
        Arc::clone(&store),
        supervisor,
        AppConfig {
            listen: addr,
            data_dir: tmp.path().to_path_buf(),
            assets_dir: None,
            secure_cookies: false,
            no_terminal: false,
            allow_unbootstrapped_loopback: true,
        },
        rx,
    )?);
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut shut_rx = tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });
    let mut default_headers = reqwest::header::HeaderMap::new();
    default_headers.insert(
        PROTOCOL_HEADER,
        reqwest::header::HeaderValue::from_str(&PROTOCOL_VERSION.to_string())?,
    );
    let client = reqwest::Client::builder()
        .default_headers(default_headers)
        .timeout(Duration::from_secs(120))
        .build()?;

    // why: the account gets a config folder of its own, so its usage check reads no session logs from the machine's real one and adds nothing to the memory measured here
    let cli_home = tmp.path().join("cli-home");
    std::fs::create_dir_all(&cli_home)?;
    let account = client
        .post(format!("{url}/v1/accounts"))
        .json(&json!({
            "provider": ProviderPlan::Claude,
            "label": "Bench seat",
            "auth_method": "setup_token",
            "workspace_ref": "",
            "cli_command": cli.display().to_string(),
            "config_dir": cli_home.display().to_string(),
            "env_var_name": "CLAUDE_CODE_OAUTH_TOKEN",
            "secret_value": "sk-ant-oat01-bench-seat",
            "is_default": true,
        }))
        .send()
        .await?;
    assert!(
        account.status().is_success(),
        "account: {}",
        account.status()
    );

    let mut missions = Vec::new();
    for name in ["Busy", "Quiet"] {
        missions.push(store.create_mission_named(
            &op,
            Some(name),
            Some("nova"),
            &format!("{name} crew"),
            "Synthetic load benchmark",
            "",
            "main",
            ProviderPlan::Claude,
        )?);
    }
    let (busy, quiet) = (&missions[0], &missions[1]);
    let workspace = store.shared_workspace_dir(&busy.id);
    for i in 0..files {
        let path = workspace.join(format!(
            "worktrees/wt-{}/crates/pkg-{}/src/dir_{}/module_{i}.rs",
            i % 8,
            i % 61,
            i % 13
        ));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, "// synthetic\n")?;
    }
    let idle = process_cost();

    for i in 0..live_runs {
        let spawned = client
            .post(format!("{url}/v1/workers"))
            .json(&json!({
                "mission_id": busy.id,
                "parent_worker_id": null,
                "name": format!("Crew {i}"),
                "avatar": null,
                "title": format!("Synthetic task {i}"),
                "prompt": "Work through the checkout.",
                "provider": ProviderPlan::Claude,
                "model": null,
                "reasoning_effort": null,
            }))
            .send()
            .await?;
        assert!(spawned.status().is_success(), "spawn: {}", spawned.status());
    }
    let mut streaming = 0;
    let wait_started = Instant::now();
    while streaming < live_runs && wait_started.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let topology: Value = client
            .get(format!("{url}/v1/topology"))
            .send()
            .await?
            .json()
            .await?;
        streaming = topology["worker_run_states"]
            .as_object()
            .map_or(0, |states| {
                states
                    .values()
                    .filter(|status| status["pid"].as_u64().is_some())
                    .count()
            });
    }
    // why: the runs need a moment after start before their cost is steady
    tokio::time::sleep(Duration::from_secs(2)).await;

    let before = process_cost();
    let window_started = Instant::now();
    let mut times = Vec::new();
    while window_started.elapsed() < Duration::from_secs(seconds as u64) {
        let started = Instant::now();
        let resp = client
            .post(format!("{url}/v1/chat"))
            .json(
                &json!({ "mission_id": quiet.id, "body": format!("status check {}", times.len()) }),
            )
            .send()
            .await?;
        let status = resp.status();
        let _ = resp.bytes().await?;
        times.push(started.elapsed());
        assert!(status.is_success(), "POST /v1/chat returned {status}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let window = window_started.elapsed().as_secs_f64();
    let after = process_cost();
    times.sort();

    println!(
        "\n{streaming} of {live_runs} agent runs streaming 20 lines a second each, in one workspace of {files} files, for {window:.0}s:"
    );
    if let (Some(idle), Some(before), Some(after)) = (idle, before, after) {
        println!(
            "  daemon CPU: {:.0} % of a core",
            (after.0 - before.0) / window * 100.0
        );
        println!(
            "  daemon memory (RssAnon): {:.0} MiB before the runs, {:.0} MiB with them",
            idle.1, after.1
        );
    }
    println!(
        "  POST /v1/chat, {} sends: p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, slowest {:.2} ms",
        times.len(),
        percentile(&times, 50),
        percentile(&times, 95),
        percentile(&times, 99),
        percentile(&times, 100),
    );

    // why: the stand-ins are separate processes that outlive this test unless they are told to finish
    std::fs::write(&stop_file, "")?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let _ = tx.send(true);
    Ok(())
}
