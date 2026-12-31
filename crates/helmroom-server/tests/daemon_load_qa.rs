#![forbid(unsafe_code)]
//! What a long-lived daemon with a large fleet must keep true: small fleet payloads, and a chat message that
//! is answered quickly while run bookkeeping and database upkeep are writing.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use helmroom_core::auth::Principal;
use helmroom_core::contract::{
    ListWorkersResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, TopologyResponse,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{Mission, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, ChangedSharedFile, MAX_AUTHOR_ROWS_PER_MISSION};
use reqwest::StatusCode;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server() -> Result<TestServerHandle, Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db"))?);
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
    Ok((url, state, tx, tmp))
}

fn operator() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "operator")
}

fn add_mission(store: &CaptainStore, name: &str) -> Result<Mission, Box<dyn std::error::Error>> {
    Ok(store.create_mission_named(
        &operator(),
        Some(name),
        Some("nova"),
        name,
        "Coordinate",
        "",
        "main",
        ProviderPlan::Claude,
    )?)
}

fn add_worker(
    store: &CaptainStore,
    mission: &Mission,
    name: &str,
) -> Result<Worker, Box<dyn std::error::Error>> {
    Ok(store.spawn_worker_nested(
        &operator(),
        &mission.id,
        None,
        Some(name),
        Some("orb"),
        "Task",
        &"A long briefing line. ".repeat(60),
        ProviderPlan::Claude,
    )?)
}

async fn get_text(url: &str, path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let resp = reqwest::Client::new()
        .get(format!("{url}{path}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    assert_eq!(status, StatusCode::OK, "{path}: {text}");
    Ok(text)
}

fn ids(workers: &[Worker]) -> Vec<&str> {
    workers.iter().map(|w| w.id.as_str()).collect()
}

/// Ids in a fixed order, for comparing a listing with crewmates that were created in the same second.
fn sorted_ids(workers: &[Worker]) -> Vec<&str> {
    let mut sorted = ids(workers);
    sorted.sort_unstable();
    sorted
}

#[tokio::test]
async fn fleet_payloads_leave_out_what_finished_crewmates_do_not_need() -> TestResult {
    let (url, state, _tx, _tmp) = spawn_test_server().await?;
    let store = &state.store;
    let mission = add_mission(store, "Alpha")?;
    let mut live = Vec::new();
    let mut finished = Vec::new();
    for i in 0..24 {
        let worker = add_worker(store, &mission, &format!("Crew {i}"))?;
        if i < 4 {
            live.push(worker);
        } else {
            store.abort_worker_subtree(&operator(), &worker.id, "finished")?;
            finished.push(worker);
        }
    }

    let topology: TopologyResponse = serde_json::from_str(&get_text(&url, "/v1/topology").await?)?;
    assert_eq!(topology.workers.len(), 24, "every crewmate is still listed");
    let mut with_state: Vec<&str> = topology
        .worker_run_states
        .keys()
        .map(String::as_str)
        .collect();
    with_state.sort_unstable();
    // why: the web console reads a missing entry as idle, which is all an entry for a finished crewmate said
    assert_eq!(with_state, sorted_ids(&live));

    let full: ListWorkersResponse = serde_json::from_str(&get_text(&url, "/v1/workers").await?)?;
    assert_eq!(full.workers.len(), 24);

    let lite_text = get_text(&url, "/v1/workers?lite=1").await?;
    let lite: ListWorkersResponse = serde_json::from_str(&lite_text)?;
    assert_eq!(ids(&lite.workers), ids(&full.workers));
    for (worker, whole) in lite.workers.iter().zip(&full.workers) {
        // why: the store's own test covers rows longer than the cut; here the list view must agree with the full one
        let cut: String = whole.last_summary.chars().take(240).collect();
        assert_eq!(worker.last_summary, cut);
        assert_eq!(worker.prompt, "");
        assert!(!whole.prompt.is_empty());
    }

    let active_text = get_text(&url, "/v1/workers?lite=1&active_only=1").await?;
    let active: ListWorkersResponse = serde_json::from_str(&active_text)?;
    assert_eq!(sorted_ids(&active.workers), sorted_ids(&live));
    assert!(
        active_text.len() * 4 < lite_text.len(),
        "{} bytes against {} bytes",
        active_text.len(),
        lite_text.len()
    );
    for flag in ["true", "TRUE"] {
        let same: ListWorkersResponse = serde_json::from_str(
            &get_text(&url, &format!("/v1/workers?active_only={flag}")).await?,
        )?;
        assert_eq!(sorted_ids(&same.workers), sorted_ids(&live));
    }

    // why: the three most recently finished crewmates are the last three that were stopped
    let recent: ListWorkersResponse =
        serde_json::from_str(&get_text(&url, "/v1/workers?lite=1&terminal_limit=3").await?)?;
    let kept_finished: Vec<&str> = recent
        .workers
        .iter()
        .filter(|w| w.state.is_terminal())
        .map(|w| w.id.as_str())
        .collect();
    assert_eq!(recent.workers.len(), live.len() + 3);
    assert_eq!(kept_finished.len(), 3);
    assert!(kept_finished.iter().all(|id| ids(&finished).contains(id)));
    assert!(
        ids(&live)
            .iter()
            .all(|id| ids(&recent.workers).contains(id))
    );

    for unchanged in [
        "/v1/workers?lite=1&terminal_limit=500",
        "/v1/workers?lite=1&active_only=0",
        "/v1/workers?lite=1&active_only=",
    ] {
        let all: ListWorkersResponse = serde_json::from_str(&get_text(&url, unchanged).await?)?;
        assert_eq!(ids(&all.workers), ids(&full.workers), "{unchanged}");
    }
    let none_finished: ListWorkersResponse = serde_json::from_str(
        &get_text(
            &url,
            &format!(
                "/v1/workers?terminal_limit=0&mission_id={}",
                mission.id.as_str()
            ),
        )
        .await?,
    )?;
    assert_eq!(sorted_ids(&none_finished.workers), sorted_ids(&live));
    Ok(())
}

/// Keeps a mission's bookkeeping busy the way many agent runs ending on large checkouts do.
fn churn_shared_files(
    store: &CaptainStore,
    mission: &Mission,
    stop: &AtomicBool,
    rows_written: &AtomicUsize,
    first_trim: &tokio::sync::Notify,
) -> Result<(), helmroom_core::error::CaptainError> {
    let ws = WorkspaceId::default_workspace();
    let mut round = 0usize;
    while !stop.load(Ordering::Acquire) {
        let paths: Vec<String> = (0..6_000)
            .map(|i| format!("checkout-{round}/crate-{}/src/file-{i}.rs", i % 40))
            .collect();
        let files: Vec<ChangedSharedFile<'_>> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| ChangedSharedFile {
                path,
                size_bytes: 512,
                mtime: 1_700_000_000 + i64::try_from(round * 10_000 + i).unwrap_or(0),
            })
            .collect();
        let recorded =
            store.record_run_disk_activity(&ws, &mission.id, "Crew", &files, &[], &[])?;
        rows_written.fetch_add(recorded.authored, Ordering::AcqRel);
        let trimmed = store.trim_shared_file_rows_to_cap()?;
        rows_written.fetch_add(trimmed.removed, Ordering::AcqRel);
        if round == 0 {
            first_trim.notify_one();
        }
        // why: none of these files exist, so the upkeep pass has every remaining row to remove
        let pruned = store.prune_missing_shared_file_rows()?;
        rows_written.fetch_add(pruned.removed, Ordering::AcqRel);
        round += 1;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_message_is_answered_quickly_while_bookkeeping_and_upkeep_write() -> TestResult {
    let (url, state, _tx, _tmp) = spawn_test_server().await?;
    let store = Arc::clone(&state.store);
    let ws = WorkspaceId::default_workspace();
    let chat_mission = add_mission(&store, "Chat")?;
    let busy_mission = add_mission(&store, "Busy")?;
    let busy_dir = store.shared_workspace_dir(&busy_mission.id);
    std::fs::create_dir_all(&busy_dir)?;
    std::fs::write(busy_dir.join("kept.md"), "on disk")?;

    // why: a mission from an older version starts over the limit, so the first trim has real work
    for run in 0..3 {
        let paths: Vec<String> = (0..2_000)
            .map(|i| format!("legacy-{run}/file-{i}.rs"))
            .collect();
        let files: Vec<ChangedSharedFile<'_>> = paths
            .iter()
            .map(|path| ChangedSharedFile {
                path,
                size_bytes: 64,
                mtime: 1_600_000_000 + run,
            })
            .collect();
        store.record_run_disk_activity(&ws, &busy_mission.id, "Crew", &files, &[], &[])?;
    }
    const { assert!(3 * 2_000 > MAX_AUTHOR_ROWS_PER_MISSION) };

    let stop = Arc::new(AtomicBool::new(false));
    let rows_written = Arc::new(AtomicUsize::new(0));
    let first_trim = Arc::new(tokio::sync::Notify::new());
    let churn = {
        let first_trim = Arc::clone(&first_trim);
        let (store, mission) = (Arc::clone(&store), busy_mission.clone());
        let (stop, rows_written) = (Arc::clone(&stop), Arc::clone(&rows_written));
        std::thread::spawn(move || {
            churn_shared_files(&store, &mission, &stop, &rows_written, &first_trim)
        })
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut times = Vec::new();
    for i in 0..60 {
        // A fast machine can finish all 60 requests before the first trim.
        // Measure sends on both sides of it, outside the synchronization wait.
        if i == 30
            && tokio::time::timeout(Duration::from_secs(30), first_trim.notified())
                .await
                .is_err()
        {
            stop.store(true, Ordering::Release);
            churn.join().map_err(|_| "bookkeeping thread panicked")??;
            return Err("bookkeeping did not finish its first trim".into());
        }
        let started = Instant::now();
        let resp = client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&json!({ "mission_id": chat_mission.id, "body": format!("status check {i}") }))
            .send()
            .await?;
        let status = resp.status();
        let _ = resp.bytes().await?;
        let elapsed = started.elapsed();
        assert_eq!(status, StatusCode::OK);
        // why: the first sends pay for the connection and cold statement caches
        if i >= 5 {
            times.push(elapsed);
        }
    }
    let written_during_chat = rows_written.load(Ordering::Acquire);
    stop.store(true, Ordering::Release);
    churn.join().map_err(|_| "bookkeeping thread panicked")??;

    times.sort();
    let median = times[times.len() / 2];
    let slowest = times[times.len() - 1];
    assert!(
        written_during_chat > 2_000,
        "bookkeeping wrote only {written_during_chat} rows while chat was measured"
    );
    assert!(
        median < Duration::from_millis(100),
        "median {median:?}, slowest {slowest:?}, {written_during_chat} rows written meanwhile"
    );
    // why: one slow send on a loaded test machine is noise, and a send that waited for a whole run's rows is not
    assert!(
        slowest < Duration::from_secs(2),
        "median {median:?}, slowest {slowest:?}"
    );

    let chat: helmroom_core::contract::ListChatResponse = serde_json::from_str(
        &get_text(
            &url,
            &format!("/v1/chat?mission_id={}&limit=200", chat_mission.id.as_str()),
        )
        .await?,
    )?;
    let sent = chat
        .messages
        .iter()
        .filter(|m| m.body.starts_with("status check"))
        .count();
    assert_eq!(sent, 60, "every message was stored");
    Ok(())
}

/// Run this same test against either version. Earlier daemons ignore the stream
/// query and lack the single-worker route and validators.
#[tokio::test]
#[ignore = "four-second live wire measurement"]
async fn feed_wire_sizes() -> TestResult {
    use helmroom_core::types::AgentRunStatus;
    let (url, state, shutdown, _tmp) = spawn_test_server().await?;
    let mut agents = Vec::new();
    let mut crew = Vec::new();
    for i in 0..6 {
        let mission = add_mission(&state.store, &format!("Captain {i}"))?;
        for j in 0..if i == 0 { 80 } else { 5 } {
            let worker = add_worker(&state.store, &mission, &format!("Crew {i}-{j}"))?;
            if j < 5 {
                agents.push(worker.clone());
            }
            if i == 0 {
                crew.push(worker);
            }
        }
    }
    let client = reqwest::Client::new();
    let mid = crew[0].mission_id.as_str();
    let list = format!("{url}/v1/workers?mission_id={mid}");
    let all = client.get(&list).send().await?.error_for_status()?;
    let tag = all.headers().get("etag").cloned();
    eprintln!("80 workers {} B", all.bytes().await?.len());
    if let Some(tag) = tag {
        let one = client
            .get(format!("{url}/v1/workers/{}", crew[0].id.as_str()))
            .send()
            .await?
            .error_for_status()?;
        eprintln!("One worker {} B", one.bytes().await?.len());
        let poll = client.get(list).header("if-none-match", tag).send().await?;
        assert_eq!(poll.status(), StatusCode::NOT_MODIFIED);
        let header_bytes: usize = poll
            .headers()
            .iter()
            .map(|(k, v)| k.as_str().len() + v.len() + 4)
            .sum();
        eprintln!(
            "304 body {} B, HTTP/1.1 response {} B",
            poll.bytes().await?.len(),
            header_bytes + "HTTP/1.1 304 Not Modified\r\n\r\n".len()
        );
    }
    let mut streams = Vec::new();
    for query in [String::new(), format!("?batch_ms=30&focus_mission={mid}")] {
        let mut resp = client
            .get(format!("{url}/v1/events{query}"))
            .send()
            .await?
            .error_for_status()?;
        streams.push(tokio::spawn(async move {
            let mut bytes = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                bytes.extend_from_slice(&chunk);
            }
            Ok::<_, reqwest::Error>(bytes)
        }));
    }
    let mut ticks = tokio::time::interval(Duration::from_millis(200));
    for tick in 0..20 {
        ticks.tick().await;
        for worker in &agents {
            let mut status =
                AgentRunStatus::idle(worker.provider, &worker.model, true, worker.updated_at);
            status.phase = "thinking".into();
            status.last_output_preview = Some(format!("tick {tick} {}", "x".repeat(100)));
            state.supervisor.set_run_state(
                &worker.workspace_id,
                &worker.mission_id,
                Some(&worker.id),
                status,
            );
        }
    }
    // Include the trailing flush, even if the last tick arrived just after a deadline.
    tokio::time::sleep(Duration::from_millis(350)).await;
    shutdown.send(true)?;
    for stream in streams {
        let bytes = tokio::time::timeout(Duration::from_secs(5), stream).await???;
        let frames = std::str::from_utf8(&bytes)?.matches("\n\n").count();
        eprintln!(
            "4s input, 30 agents at 5Hz: {frames} frames, {} B",
            bytes.len()
        );
    }
    Ok(())
}

#[path = "daemon_load_qa/feed.rs"]
mod feed;
