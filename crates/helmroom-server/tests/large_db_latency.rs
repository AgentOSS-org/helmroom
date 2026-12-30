#![forbid(unsafe_code)]
//! Latency of the hot read endpoints against a large synthetic database.
//!
//! Ignored by default because seeding takes a while. Run it with
//! `cargo test -p helmroom-server --release --test large_db_latency -- --ignored --nocapture`.
//! `LARGE_DB_SHARED_FILES`, `LARGE_DB_CHAT_MESSAGES` and `LARGE_DB_SAMPLES` change the sizes.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use helmroom_core::auth::Principal;
use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{ChatRelation, Mission, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, ChangedSharedFile};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Crew = (Mission, Vec<Worker>);

const CAPTAINS: usize = 25;
const WORKERS_PER_CAPTAIN: usize = 26;
const DISK_FILES_BUSY_CAPTAIN: usize = 3_000;
const DISK_FILES_OTHER_CAPTAINS: usize = 60;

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

fn seed_crew(
    store: &CaptainStore,
    op: &Principal,
) -> Result<Vec<Crew>, Box<dyn std::error::Error>> {
    let mut crews = Vec::with_capacity(CAPTAINS);
    for c in 0..CAPTAINS {
        let mission = store.create_mission_named(
            op,
            Some(&format!("Captain {c}")),
            Some("nova"),
            &format!("Synthetic crew {c}"),
            "Synthetic latency benchmark",
            "",
            "main",
            ProviderPlan::Claude,
        )?;
        let mut workers: Vec<Worker> = Vec::with_capacity(WORKERS_PER_CAPTAIN);
        for w in 0..WORKERS_PER_CAPTAIN {
            // why: six direct crewmates, the rest nested under them, like a real deep fleet
            let parent = (w >= 6).then(|| workers[(w - 6) / 4 % workers.len()].id.clone());
            let worker = store.spawn_worker_nested(
                op,
                &mission.id,
                parent.as_ref(),
                Some(&format!("Crew {c}-{w}")),
                Some("orb"),
                &format!("Synthetic task {w}"),
                &"Synthetic prompt line that stands in for a long briefing. ".repeat(40),
                ProviderPlan::Claude,
            )?;
            workers.push(worker);
        }
        crews.push((mission, workers));
    }
    Ok(crews)
}

fn seed_chat(store: &CaptainStore, op: &Principal, crews: &[Crew], total: usize) -> TestResult {
    let ws = WorkspaceId::default_workspace();
    let body = "Synthetic chat message with enough text to look like a real status update. ";
    for i in 0..total {
        let (mission, workers) = &crews[i % crews.len()];
        let worker = &workers[i % workers.len()];
        match i % 4 {
            0 => {
                store.send_chat_message(op, &mission.id, None, None, None, &body.repeat(3))?;
            }
            1 => {
                store.append_chat_reply(
                    &ws,
                    &mission.id,
                    None,
                    &mission.captain_name,
                    "captain",
                    &body.repeat(8),
                )?;
            }
            2 => {
                store.append_captain_routed_reply(
                    &ws,
                    &mission.id,
                    &mission.captain_name,
                    &mission.id,
                    Some(&worker.id),
                    &worker.name,
                    ChatRelation::ParentChild,
                    &body.repeat(4),
                )?;
            }
            _ => {
                store.append_chat_reply(
                    &ws,
                    &mission.id,
                    Some(&worker.id),
                    &worker.name,
                    "worker",
                    &body.repeat(6),
                )?;
            }
        }
    }
    Ok(())
}

/// Writes real files for every Captain and records an author row for each of them.
fn seed_disk_files(
    store: &CaptainStore,
    crews: &[Crew],
) -> Result<usize, Box<dyn std::error::Error>> {
    let ws = WorkspaceId::default_workspace();
    let mut written = 0;
    for (c, (mission, workers)) in crews.iter().enumerate() {
        let root = store.shared_workspace_dir(&mission.id);
        let count = if c == 0 {
            DISK_FILES_BUSY_CAPTAIN
        } else {
            DISK_FILES_OTHER_CAPTAINS
        };
        for f in 0..count {
            let rel = format!(
                "worktrees/wt-{}/crates/pkg-{}/src/file_{f}.rs",
                f % 5,
                f % 23
            );
            let path = root.join(&rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, format!("// synthetic file {f}\n"))?;
            store.record_disk_file_author(
                &ws,
                &mission.id,
                &rel,
                &workers[f % workers.len()].name,
                20,
                1_700_000_000 + i64::try_from(f)?,
            )?;
            written += 1;
        }
    }
    Ok(written)
}

/// Records author rows for files that are no longer on disk, the way old checkouts leave them behind.
fn seed_stale_rows(store: &CaptainStore, crews: &[Crew], total: usize) -> TestResult {
    let ws = WorkspaceId::default_workspace();
    for i in 0..total {
        // why: a few Captains own most of the rows in real databases
        let (mission, workers) = &crews[(i % 7) % crews.len()];
        let rel = format!(
            "worktrees/gone-{}/crates/pkg-{}/src/deep/module_{}/file_{i}.rs",
            i % 40,
            i % 31,
            i % 13
        );
        store.record_disk_file_author(
            &ws,
            &mission.id,
            &rel,
            &workers[i % workers.len()].name,
            2_048,
            1_700_000_000,
        )?;
    }
    Ok(())
}

async fn seed_over_http(client: &reqwest::Client, url: &str, crews: &[Crew]) {
    for (i, (mission, workers)) in crews.iter().enumerate() {
        for p in 0..4 {
            let _ = client
                .post(format!("{url}/v1/pins"))
                .json(&json!({
                    "scope": "mission",
                    "mission_id": mission.id,
                    "title": format!("Synthetic pin {i}-{p}"),
                    "body": "Synthetic pinned note for the latency benchmark.",
                    "tags": ["bench"],
                    "include_in_agent_context": p == 0,
                }))
                .send()
                .await;
        }
        let _ = client
            .post(format!("{url}/v1/schedules"))
            .json(&json!({
                "mission_id": mission.id,
                "worker_id": workers[0].id,
                "name": format!("Synthetic timer {i}"),
                "prompt": "Synthetic scheduled prompt.",
                "kind": "interval",
                "interval_secs": 3_600,
            }))
            .send()
            .await;
        if i < 12 {
            let _ = client
                .post(format!("{url}/v1/skills"))
                .json(&json!({
                    "slug": format!("synthetic-skill-{i}"),
                    "name": format!("Synthetic skill {i}"),
                    "description": "Synthetic skill for the latency benchmark.",
                    "skill_md": "# Synthetic skill\n\nNothing to see here.\n",
                }))
                .send()
                .await;
        }
    }
}

async fn measure(
    client: &reqwest::Client,
    url: &str,
    path: &str,
    samples: usize,
) -> Result<(f64, f64, usize), Box<dyn std::error::Error>> {
    let mut times = Vec::with_capacity(samples);
    let mut bytes = 0;
    for i in 0..samples + 3 {
        let started = Instant::now();
        let resp = client.get(format!("{url}{path}")).send().await?;
        let status = resp.status();
        let body = resp.bytes().await?;
        let elapsed = started.elapsed();
        assert!(status.is_success(), "GET {path} returned {status}");
        // why: the first calls pay for connection setup and cold caches
        if i >= 3 {
            times.push(elapsed);
            bytes = body.len();
        }
    }
    times.sort();
    Ok((percentile(&times, 50), percentile(&times, 95), bytes))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "seeds a large database; run on demand with --ignored --nocapture"]
async fn hot_endpoints_stay_fast_on_a_large_database() -> TestResult {
    let shared_file_rows = env_size("LARGE_DB_SHARED_FILES", 200_000);
    let chat_messages = env_size("LARGE_DB_CHAT_MESSAGES", 10_000);
    let samples = env_size("LARGE_DB_SAMPLES", 60);

    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("helmroom.db");
    let store = Arc::new(CaptainStore::open(&db_path)?);
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");

    let seed_started = Instant::now();
    let crews = seed_crew(&store, &op)?;
    seed_chat(&store, &op, &crews, chat_messages)?;
    let on_disk = seed_disk_files(&store, &crews)?;
    seed_stale_rows(&store, &crews, shared_file_rows.saturating_sub(on_disk))?;
    println!(
        "seeded {CAPTAINS} captains, {} workers, {shared_file_rows} shared_files rows ({on_disk} on disk), {chat_messages} chat messages in {:.1}s",
        CAPTAINS * WORKERS_PER_CAPTAIN,
        seed_started.elapsed().as_secs_f64()
    );

    // why: reopening is what a daemon restart does, and it is when startup maintenance runs
    drop(store);
    let reopen_started = Instant::now();
    let store = Arc::new(CaptainStore::open(&db_path)?);
    println!(
        "reopened in {:.0} ms, database is {:.1} MiB",
        reopen_started.elapsed().as_secs_f64() * 1000.0,
        std::fs::metadata(&db_path)?.len() as f64 / 1_048_576.0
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
        store,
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
        // why: a request that never ends must fail the run instead of hanging it
        .timeout(Duration::from_secs(60))
        .build()?;
    seed_over_http(&client, &url, &crews).await;

    let (busy, busy_workers) = &crews[0];
    let mid = busy.id.as_str();
    let wid = busy_workers[0].id.as_str();
    let endpoints = [
        ("/v1/topology".to_string(), "topology"),
        ("/v1/missions".to_string(), "missions"),
        (format!("/v1/missions/{mid}?lite=1"), "missions/:id lite"),
        (format!("/v1/missions/{mid}"), "missions/:id full"),
        ("/v1/workers?lite=1".to_string(), "workers lite"),
        (
            format!("/v1/workers?mission_id={mid}"),
            "workers of one captain",
        ),
        (format!("/v1/chat?mission_id={mid}"), "chat captain room"),
        (
            format!("/v1/chat?mission_id={mid}&worker_id={wid}"),
            "chat crewmate room",
        ),
        ("/v1/pins".to_string(), "pins"),
        ("/v1/skills".to_string(), "skills"),
        ("/v1/schedules".to_string(), "schedules"),
        (
            format!("/v1/missions/{mid}/workspace?mode=browse"),
            "workspace browse",
        ),
        (
            format!("/v1/missions/{mid}/workspace?dir=worktrees/wt-0/crates/pkg-0/src"),
            "workspace one folder",
        ),
        (
            format!("/v1/missions/{mid}/workspace"),
            "workspace full scan",
        ),
        ("/v1/events/recent?since=0".to_string(), "events recent"),
        ("/v1/inbox".to_string(), "inbox"),
        ("/v1/usage".to_string(), "usage"),
    ];

    println!("\n| endpoint | p50 ms | p95 ms | response KiB |");
    println!("|---|---:|---:|---:|");
    for (path, label) in &endpoints {
        let (p50, p95, bytes) = measure(&client, &url, path, samples).await?;
        println!(
            "| {label} | {p50:.2} | {p95:.2} | {:.0} |",
            bytes as f64 / 1024.0
        );
    }

    measure_write_path_and_upkeep(&state.store, busy, &db_path)?;

    let _ = tx.send(true);
    Ok(())
}

/// Times what an agent run that changed a whole checkout costs to record, and one upkeep pass over the table.
fn measure_write_path_and_upkeep(
    store: &CaptainStore,
    mission: &Mission,
    db_path: &Path,
) -> TestResult {
    let ws = WorkspaceId::default_workspace();
    let flood = env_size("LARGE_DB_RUN_FILES", 20_000);
    let one_by_one: Vec<String> = (0..flood)
        .map(|i| {
            format!(
                "checkout-a/crate-{}/src/mod-{}/file-{i}.rs",
                i % 40,
                i % 300
            )
        })
        .collect();
    let started = Instant::now();
    for path in &one_by_one {
        store.record_disk_file_author(&ws, &mission.id, path, "Crew 0-0", 512, 1_700_000_000)?;
    }
    let row_at_a_time = started.elapsed();

    let batched: Vec<String> = (0..flood)
        .map(|i| {
            format!(
                "checkout-b/crate-{}/src/mod-{}/file-{i}.rs",
                i % 40,
                i % 300
            )
        })
        .collect();
    let files: Vec<ChangedSharedFile<'_>> = batched
        .iter()
        .map(|path| ChangedSharedFile {
            path,
            size_bytes: 512,
            mtime: 1_700_000_000,
        })
        .collect();
    let started = Instant::now();
    let summary = store.record_run_disk_activity(&ws, &mission.id, "Crew 0-0", &files, &[], &[])?;
    let in_one_pass = started.elapsed();
    println!(
        "\nrecording a run that changed {flood} files: {:.0} ms a row at a time ({flood} rows), {:.0} ms in one pass ({} rows)",
        row_at_a_time.as_secs_f64() * 1000.0,
        in_one_pass.as_secs_f64() * 1000.0,
        summary.authored
    );

    let started = Instant::now();
    let pruned = store.prune_missing_shared_file_rows()?;
    println!(
        "upkeep pass: checked {} rows and removed {} in {:.1} s",
        pruned.checked,
        pruned.removed,
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    store.refresh_planner_statistics()?;
    println!(
        "planner statistics refreshed in {:.0} ms, database file is {:.1} MiB",
        started.elapsed().as_secs_f64() * 1000.0,
        std::fs::metadata(db_path)?.len() as f64 / 1_048_576.0
    );
    Ok(())
}
