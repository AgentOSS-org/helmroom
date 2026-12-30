#![allow(clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use helmroom_core::auth::Principal;
use helmroom_core::clock::Timestamp;
use helmroom_core::contract::{
    CreateAccountRequest, PROTOCOL_HEADER, PROTOCOL_VERSION, PlanUsageResponse,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{Event, PlanUsageSummary, ProviderAccount, UsageBucket, WorkspaceId};
use helmroom_server::live_probe::{
    LiveProbeEndpoints, LiveUsageTiming, refresh_accounts_live_api_with_endpoints,
};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{AccountProbeUpdate, CaptainStore};
use parking_lot::Mutex;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{Barrier, broadcast, watch};

#[derive(Default)]
struct Upstream {
    claude_inflight: AtomicUsize,
    claude_max_inflight: AtomicUsize,
    claude_starts: Mutex<Vec<Instant>>,
    claude_calls: Mutex<HashMap<String, usize>>,
    claude_messages: AtomicUsize,
    codex_calls: AtomicUsize,
    go_calls: AtomicUsize,
    go_delay_ms: AtomicUsize,
    barrier: Mutex<Option<Arc<Barrier>>>,
}

impl Upstream {
    async fn meet_other_provider(&self) {
        let barrier = self.barrier.lock().clone();
        if let Some(b) = barrier {
            b.wait().await;
            *self.barrier.lock() = None;
        }
    }
}

async fn claude_usage(State(up): State<Arc<Upstream>>, headers: HeaderMap) -> Response {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    up.claude_starts.lock().push(Instant::now());
    let running = up.claude_inflight.fetch_add(1, Ordering::SeqCst) + 1;
    up.claude_max_inflight.fetch_max(running, Ordering::SeqCst);
    up.meet_other_provider().await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    up.claude_inflight.fetch_sub(1, Ordering::SeqCst);
    let call = {
        let mut calls = up.claude_calls.lock();
        let n = calls.entry(token.clone()).or_default();
        *n += 1;
        *n
    };
    if token.contains("always429") || (token.contains("once429") && call == 1) {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]).into_response();
    }
    Json(json!({
        "five_hour": { "utilization": 40.0, "resets_at": "2099-01-01T00:00:00Z" },
        "seven_day": { "utilization": 1.0, "resets_at": "2099-01-01T00:00:00Z" }
    }))
    .into_response()
}

async fn claude_messages(State(up): State<Arc<Upstream>>) -> Response {
    up.claude_messages.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::TOO_MANY_REQUESTS,
        [
            ("anthropic-ratelimit-unified-5h-utilization", "0.9"),
            ("anthropic-ratelimit-unified-7d-utilization", "1.0"),
        ],
    )
        .into_response()
}

async fn codex_usage(State(up): State<Arc<Upstream>>) -> Response {
    up.codex_calls.fetch_add(1, Ordering::SeqCst);
    Json(json!({ "rate_limit": {
        "primary_window": { "used_percent": 100, "limit_window_seconds": 604_800, "reset_at": 4_070_908_800_i64 },
        "secondary_window": null
    } }))
    .into_response()
}

async fn go_usage(State(up): State<Arc<Upstream>>) -> Response {
    up.go_calls.fetch_add(1, Ordering::SeqCst);
    up.meet_other_provider().await;
    let delay = u64::try_from(up.go_delay_ms.load(Ordering::SeqCst)).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(delay)).await;
    Json(json!({ "usage": {
        "rolling": { "percent": 0.0, "resetInSec": 7200 },
        "weekly": { "percent": 18.0, "resetInSec": 259_200 }
    } }))
    .into_response()
}

async fn go_models() -> Response {
    Json(json!({ "data": [{ "id": "openai/gpt-5.4" }] })).into_response()
}

async fn spawn_upstream() -> (Arc<Upstream>, LiveProbeEndpoints) {
    let up = Arc::new(Upstream::default());
    let app = Router::new()
        .route("/claude/usage", get(claude_usage))
        .route("/claude/messages", post(claude_messages))
        .route("/codex/usage", get(codex_usage))
        .route("/go/usage", get(go_usage))
        .route("/go/models", get(go_models))
        .with_state(Arc::clone(&up));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let base = format!("http://{}", listener.local_addr().expect("upstream addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let missing = std::path::PathBuf::from("/nonexistent/helmroom-test-cli");
    let endpoints = LiveProbeEndpoints {
        anthropic_usage_url: format!("{base}/claude/usage"),
        anthropic_messages_url: format!("{base}/claude/messages"),
        codex_usage_url: format!("{base}/codex/usage"),
        codex_token_url: format!("{base}/codex/token"),
        agy_binary_override: Some(missing.clone()),
        grok_binary_override: Some(missing),
        opencode_models_url: format!("{base}/go/models"),
        opencode_go_models_url: format!("{base}/go/models"),
        opencode_go_usage_url: format!("{base}/go/usage"),
        openrouter_key_url: format!("{base}/none"),
        openrouter_auth_key_url: format!("{base}/none"),
        openrouter_credits_url: format!("{base}/none"),
    };
    (up, endpoints)
}

fn add_account(
    store: &CaptainStore,
    provider: ProviderPlan,
    label: &str,
    secret: &str,
    config_dir: &Path,
) -> ProviderAccount {
    store
        .create_provider_account(
            &Principal::operator(WorkspaceId::default_workspace(), "qa"),
            &CreateAccountRequest {
                provider,
                label: label.to_string(),
                auth_method: "setup_token".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: config_dir.display().to_string(),
                env_var_name: String::new(),
                secret_value: secret.to_string(),
                is_default: false,
            },
        )
        .expect("create account")
}

fn account(store: &CaptainStore, label: &str) -> ProviderAccount {
    store
        .list_provider_accounts(&WorkspaceId::default_workspace(), None)
        .expect("list accounts")
        .into_iter()
        .find(|a| a.label == label)
        .expect("account by label")
}

fn plan(store: &CaptainStore, provider: ProviderPlan) -> PlanUsageSummary {
    store
        .compute_plan_usage(&WorkspaceId::default_workspace(), &[])
        .expect("plan usage")
        .into_iter()
        .find(|p| p.plan == provider)
        .expect("plan row")
}

struct Rig {
    tmp: tempfile::TempDir,
    store: Arc<CaptainStore>,
    supervisor: Arc<Supervisor>,
    upstream: Arc<Upstream>,
    endpoints: LiveProbeEndpoints,
}

async fn rig() -> Rig {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db")).expect("store"));
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::Live,
        "http://127.0.0.1:0".to_string(),
    ));
    let (upstream, endpoints) = spawn_upstream().await;
    supervisor
        .usage_refresher()
        .set_endpoints(endpoints.clone());
    Rig {
        tmp,
        store,
        supervisor,
        upstream,
        endpoints,
    }
}

async fn next_usage_event(rx: &mut broadcast::Receiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ev = rx.recv().await.expect("event stream open");
            if ev.kind == "usage.updated" {
                return ev;
            }
        }
    })
    .await
    .expect("usage.updated event")
}

#[tokio::test]
async fn claude_seats_probe_one_at_a_time_while_other_providers_run_in_parallel() {
    let r = rig().await;
    for n in 1..=3 {
        add_account(
            &r.store,
            ProviderPlan::Claude,
            &format!("seat{n}"),
            &format!("tok-ok-{n}"),
            Path::new(""),
        );
    }
    add_account(
        &r.store,
        ProviderPlan::OpenCodeGo,
        "go",
        "go-key",
        Path::new(""),
    );
    *r.upstream.barrier.lock() = Some(Arc::new(Barrier::new(2)));

    let ws = WorkspaceId::default_workspace();
    tokio::time::timeout(
        Duration::from_secs(7),
        refresh_accounts_live_api_with_endpoints(&r.store, &ws, &r.endpoints),
    )
    .await
    .expect("Claude and OpenCode Go must overlap in flight");

    assert_eq!(r.upstream.claude_max_inflight.load(Ordering::SeqCst), 1);
    let starts = r.upstream.claude_starts.lock().clone();
    assert_eq!(starts.len(), 3);
    for pair in starts.windows(2) {
        assert!(pair[1].duration_since(pair[0]) >= Duration::from_millis(350));
    }
    for n in 1..=3 {
        let seat = account(&r.store, &format!("seat{n}"));
        assert_eq!(seat.five_hour_left_pct, Some(60));
        assert_eq!(seat.weekly_left_pct, Some(99), "1.0 means 1% used here");
        assert!(seat.last_probed_at.is_some());
    }
    let go = account(&r.store, "go");
    assert_eq!(go.five_hour_left_pct, Some(100));
    assert_eq!(go.weekly_left_pct, Some(82));
    assert_eq!(plan(&r.store, ProviderPlan::OpenCodeGo).utilization_pct, 18);
}

#[tokio::test]
async fn claude_429_retries_once_then_falls_back_to_unified_headers() {
    let r = rig().await;
    let ws = WorkspaceId::default_workspace();
    add_account(
        &r.store,
        ProviderPlan::Claude,
        "once",
        "tok-once429",
        Path::new(""),
    );
    refresh_accounts_live_api_with_endpoints(&r.store, &ws, &r.endpoints).await;
    assert_eq!(account(&r.store, "once").five_hour_left_pct, Some(60));
    assert_eq!(r.upstream.claude_messages.load(Ordering::SeqCst), 0);

    add_account(
        &r.store,
        ProviderPlan::Claude,
        "always",
        "tok-always429",
        Path::new(""),
    );
    refresh_accounts_live_api_with_endpoints(&r.store, &ws, &r.endpoints).await;
    let seat = account(&r.store, "always");
    assert_eq!(seat.five_hour_left_pct, Some(10));
    assert_eq!(seat.weekly_left_pct, Some(0));
    assert_eq!(seat.status_note, "Live Claude usage refreshed");
    assert_eq!(r.upstream.claude_messages.load(Ordering::SeqCst), 1);
    let calls = r.upstream.claude_calls.lock().clone();
    assert_eq!(calls.get("Bearer tok-always429"), Some(&2));
}

#[tokio::test]
async fn reading_usage_keeps_remote_codex_numbers_and_probe_time() {
    let r = rig().await;
    let ws = WorkspaceId::default_workspace();
    let home = r.tmp.path().join("codex-home");
    let sessions = home.join("sessions/2026/12/23");
    fs::create_dir_all(&sessions).expect("mkdir sessions");
    fs::write(
        home.join("auth.json"),
        json!({ "tokens": { "access_token": "codex-token" } }).to_string(),
    )
    .expect("auth.json");
    let acc = add_account(&r.store, ProviderPlan::Codex, "codex", "", &home);
    refresh_accounts_live_api_with_endpoints(&r.store, &ws, &r.endpoints).await;
    let probed = account(&r.store, "codex");
    assert_eq!(probed.weekly_left_pct, Some(0));
    assert_eq!(probed.five_hour_left_pct, None);
    let probed_at = probed.last_probed_at.expect("remote probe time");

    let stale = json!({
        "timestamp": Timestamp::from_unix_secs(probed_at.unix_secs() - 60).to_rfc3339(),
        "payload": { "type": "token_count", "rate_limits": {
            "limit_id": "codex",
            "primary": { "used_percent": 71.0, "window_minutes": 10_080, "resets_at": 4_070_908_800_i64 }
        } }
    });
    fs::write(sessions.join("rollout-stale.jsonl"), format!("{stale}\n")).expect("rollout");

    let (tx, rx) = watch::channel(false);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind api");
    let addr: SocketAddr = listener.local_addr().expect("api addr");
    let state = Arc::new(
        AppState::new(
            Arc::clone(&r.store),
            Arc::clone(&r.supervisor),
            AppConfig {
                listen: addr,
                data_dir: r.tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let router = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    tokio::time::sleep(Duration::from_millis(1100)).await;
    let client = reqwest::Client::new();
    for _ in 0..3 {
        let usage: PlanUsageResponse = client
            .get(format!("http://{addr}/v1/usage"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("usage")
            .json()
            .await
            .expect("usage json");
        let codex = usage
            .plans
            .iter()
            .find(|p| p.plan == ProviderPlan::Codex)
            .expect("codex plan");
        assert_eq!(codex.pooled_weekly_left_pct, Some(0));
        assert_eq!(codex.utilization_pct, 100);
        assert_eq!(codex.accounts[0].last_probed_at, Some(probed_at));
    }

    helmroom_server::live_probe::probe_accounts_local(&r.store, &ws);
    let after_local = account(&r.store, "codex");
    assert_eq!(after_local.weekly_left_pct, Some(0));
    assert_eq!(after_local.last_probed_at, Some(probed_at));

    let lost_race = AccountProbeUpdate {
        five_hour_left_pct: None,
        five_hour_resets_at: String::new(),
        weekly_left_pct: Some(29),
        weekly_resets_at: String::new(),
        credit_balance_micros: None,
        local_tokens_5h: 0,
        local_tokens_7d: 0,
        cache_hit_pct: 0,
        estimated_cost_micros: 0,
        status_note: String::new(),
        usage_buckets: Vec::new(),
    };
    assert!(
        !r.store
            .update_account_local_snapshot(&ws, &acc.id, &lost_race, None, None)
            .expect("guarded write"),
        "a local snapshot taken before the remote refresh must be dropped"
    );

    let mut events = r.supervisor.subscribe_events();
    let calls_before = r.upstream.codex_calls.load(Ordering::SeqCst);
    r.supervisor.usage_refresher().refresh_due(&ws).await;
    let refreshed = client
        .post(format!("http://{addr}/v1/usage/refresh"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("manual refresh");
    assert_eq!(refreshed.status(), 200);
    assert_eq!(
        r.upstream.codex_calls.load(Ordering::SeqCst),
        calls_before + 2,
        "manual refresh must bypass the cooldown"
    );
    let ev = next_usage_event(&mut events).await;
    assert_eq!(ev.workspace_id, ws);
    let _ = tx.send(true);
}

#[tokio::test]
async fn refresher_is_single_flight_and_respects_cooldown() {
    let r = rig().await;
    let ws = WorkspaceId::default_workspace();
    add_account(
        &r.store,
        ProviderPlan::OpenCodeGo,
        "go",
        "go-key",
        Path::new(""),
    );
    let refresher = r.supervisor.usage_refresher();
    let calls = || r.upstream.go_calls.load(Ordering::SeqCst);

    r.upstream.go_delay_ms.store(300, Ordering::SeqCst);
    tokio::join!(
        refresher.refresh_now(&ws),
        refresher.refresh_now(&ws),
        refresher.refresh_now(&ws),
        refresher.refresh_due(&ws),
    );
    assert_eq!(calls(), 1, "overlapping triggers must share one flight");

    assert_eq!(refresher.refresh_due(&ws).await, 0);
    assert_eq!(calls(), 1, "cooldown must block automatic refreshes");
    refresher.refresh_now(&ws).await;
    assert_eq!(calls(), 2, "manual refresh must ignore the cooldown");
}

#[tokio::test]
async fn post_turn_refresh_is_debounced_and_never_dropped_by_cooldown() {
    let r = rig().await;
    let ws = WorkspaceId::default_workspace();
    add_account(
        &r.store,
        ProviderPlan::OpenCodeGo,
        "go",
        "go-key",
        Path::new(""),
    );
    let refresher = r.supervisor.usage_refresher();
    refresher.set_timing(LiveUsageTiming {
        post_turn_cooldown: Duration::from_millis(600),
        post_turn_debounce: Duration::from_millis(50),
        ..LiveUsageTiming::default()
    });
    let calls = || r.upstream.go_calls.load(Ordering::SeqCst);
    let mut events = r.supervisor.subscribe_events();

    refresher.schedule_post_turn(&ws, ProviderPlan::OpenCodeGo);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(calls(), 0, "inactive until the daemon enables refreshing");

    refresher.set_automatic(true);
    for _ in 0..5 {
        refresher.schedule_post_turn(&ws, ProviderPlan::OpenCodeGo);
    }
    next_usage_event(&mut events).await;
    assert_eq!(calls(), 1);

    let finished = Instant::now();
    for _ in 0..5 {
        refresher.schedule_post_turn(&ws, ProviderPlan::OpenCodeGo);
    }
    next_usage_event(&mut events).await;
    assert_eq!(calls(), 2);
    assert!(finished.elapsed() >= Duration::from_millis(500));
}

#[tokio::test]
async fn background_loop_refreshes_periodically_and_stops_on_shutdown() {
    let r = rig().await;
    add_account(
        &r.store,
        ProviderPlan::OpenCodeGo,
        "go",
        "go-key",
        Path::new(""),
    );
    let refresher = Arc::clone(r.supervisor.usage_refresher());
    refresher.set_timing(LiveUsageTiming {
        interval: Duration::from_millis(100),
        min_cooldown: Duration::from_millis(20),
        ..LiveUsageTiming::default()
    });
    let mut events = r.supervisor.subscribe_events();
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(refresher.run_background_loop(WorkspaceId::default_workspace(), rx));
    for _ in 0..3 {
        next_usage_event(&mut events).await;
    }
    tx.send(true).expect("signal shutdown");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("loop must stop on shutdown")
        .expect("loop task");
    let settled = r.upstream.go_calls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(r.upstream.go_calls.load(Ordering::SeqCst), settled);
}

#[test]
fn plan_utilization_follows_the_most_constrained_window() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("store");
    let ws = WorkspaceId::default_workspace();
    for (provider, five, week, bucket, expected) in [
        (ProviderPlan::OpenCodeGo, Some(100), Some(82), None, 18),
        (ProviderPlan::Grok, None, Some(0), None, 100),
        (ProviderPlan::Gemini, Some(97), Some(37), Some(90), 63),
        (ProviderPlan::Claude, Some(80), Some(60), Some(5), 95),
        (ProviderPlan::Codex, None, None, None, 0),
    ] {
        let acc = add_account(
            &store,
            provider,
            provider.display_name(),
            "k",
            Path::new(""),
        );
        store
            .update_account_probe_snapshot(
                &ws,
                &acc.id,
                &AccountProbeUpdate {
                    five_hour_left_pct: five,
                    five_hour_resets_at: String::new(),
                    weekly_left_pct: week,
                    weekly_resets_at: String::new(),
                    credit_balance_micros: None,
                    local_tokens_5h: 0,
                    local_tokens_7d: 0,
                    cache_hit_pct: 0,
                    estimated_cost_micros: 0,
                    status_note: String::new(),
                    usage_buckets: bucket
                        .map(|left| UsageBucket {
                            id: "extra".to_string(),
                            label: "Extra".to_string(),
                            left_pct: Some(left),
                            resets_at: String::new(),
                            detail: String::new(),
                        })
                        .into_iter()
                        .collect(),
                },
            )
            .expect("snapshot");
        assert_eq!(
            plan(&store, provider).utilization_pct,
            expected,
            "{provider:?}"
        );
    }
}
