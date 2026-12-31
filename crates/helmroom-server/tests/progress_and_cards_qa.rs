use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::contract::{
    CreateMissionRequest, PROTOCOL_HEADER, PROTOCOL_VERSION, SpawnWorkerRequest,
    WriteWorkspaceFileRequest,
};
use helmroom_core::progress::{ChatCard, MissionProgress, RespondChatCardResponse};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{Mission, Worker, WorkerRole, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server(mode: RuntimeMode) -> Result<TestServerHandle, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
    if mode == RuntimeMode::SimulatedDemo {
        supervisor
            .seed_demo_workspace()
            .map_err(|e| e.to_string())?;
    }
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                allow_unbootstrapped_loopback: true,
                no_terminal: false,
            },
            rx,
        )
        .map_err(|e| e.to_string())?,
    );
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

#[tokio::test]
async fn progress_sealed_vaults_fleet_pause_and_interactive_cards_end_to_end() {
    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();

    // Create a dedicated hillclimber mission as local operator
    let create_resp = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            captain_name: Some("Remnant".to_string()),
            captain_avatar: Some("coral".to_string()),
            title: "Memory Hillclimb".to_string(),
            goal: "Climb memory benchmark accuracy safely".to_string(),
            repo_path: String::new(),
            target_branch: Some("main".to_string()),
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-opus-4-6".to_string()),
            captain_reasoning: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission");
    assert_eq!(create_resp.status(), 200);
    let mission: Mission = create_resp.json().await.expect("mission json");
    assert!(
        !mission.hillclimb_enabled,
        "new rooms start outside Hillclimb mode"
    );
    let mid = mission.id.as_str().to_string();

    // 1. Zero-tax default: new mission has progress: null and rejects role-routing until Hillclimb mode is enabled
    let empty_prog: Value = client
        .get(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get empty progress")
        .json()
        .await
        .expect("empty progress json");
    assert!(empty_prog["progress"].is_null());

    let rr_before_hc = client
        .put(format!("{url}/v1/missions/{mid}/role-routing"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "roles": [], "allow_any_free_models": false, "approved_free_models": [] }))
        .send()
        .await
        .expect("role routing gated on hillclimb");
    assert_eq!(
        rr_before_hc.status(),
        409,
        "role routing must require Hillclimb mode"
    );

    // Mint Captain and Worker tokens to test real authority boundaries
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator:test");
    let (_, captain_tok) = state
        .store
        .mint_token(
            &op,
            "captain-hillclimb",
            ActorType::Captain,
            &format!("captain:{mid}"),
            Some(&mission.id),
            None,
            Scope::captain_scopes(),
            Some(3600),
        )
        .expect("mint captain token");

    // Captain cannot toggle Hillclimb mode via operator endpoint; disabling is always rejected (409)
    let cap_hc = client
        .post(format!("{url}/v1/missions/{mid}/hillclimb"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .expect("captain hillclimb forbidden");
    assert_eq!(cap_hc.status(), 403);

    let hc_disable_before = client
        .post(format!("{url}/v1/missions/{mid}/hillclimb"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("disable rejected");
    assert_eq!(hc_disable_before.status(), 409);

    let hc_enable = client
        .post(format!("{url}/v1/missions/{mid}/hillclimb"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .expect("enable hillclimb");
    assert_eq!(hc_enable.status(), 200);
    let enabled_mission: Mission = hc_enable.json().await.expect("enabled mission");
    assert!(enabled_mission.hillclimb_enabled);

    // One-way: attempting to disable after enabling must fail with 409 Conflict
    let hc_disable_after = client
        .post(format!("{url}/v1/missions/{mid}/hillclimb"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("disable rejected after enable");
    assert_eq!(hc_disable_after.status(), 409);

    // Spawn an initial worker while fleet is NOT paused
    let worker_resp = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("Scout".to_string()),
            avatar: None,
            title: "Explore training split".to_string(),
            role: Some(WorkerRole::Scout),
            prompt: "Analyze discovery patterns".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-opus-4-6".to_string()),
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn worker");
    assert_eq!(worker_resp.status(), 200);
    let worker: Worker = worker_resp.json().await.expect("worker json");
    assert_eq!(worker.role, WorkerRole::Scout);

    let (_, worker_tok) = state
        .store
        .mint_token(
            &op,
            "worker-scout",
            ActorType::Worker,
            &format!("worker:{}", worker.id.as_str()),
            Some(&mission.id),
            Some(&worker.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint worker token");

    // 2. Captain publishes structured MissionProgress with a sealed holdout vault
    let progress_payload = json!({
        "title": "Memory Accuracy",
        "our_label": "Remnant",
        "sparkline": { "kind": "line", "values": [48, 52, 56, 61] },
        "slots": [
            { "label": "Leaderboard", "value": "#1 of 7", "delta": "61% (+13%)", "tone": "ok" },
            { "label": "Active experiments", "value": "1 ready · 3 testing", "tone": "accent" },
            { "label": "Final exams", "value": "5 of 5 sealed", "tone": "warn", "locked": true }
        ],
        "benchmark_groups": [
            {
                "id": "scale",
                "name": "Scale (10K->100K)",
                "metric_note": "Right value first at 10K-100K turns",
                "overlay_default": false
            }
        ],
        "benchmarks": [
            {
                "id": "drift-100k",
                "name": "DriftBench-100K",
                "category": "Scale (10K->100K)",
                "metric": "Right Value First",
                "unit": "%",
                "higher_is_better": true,
                "split": "open",
                "x_axis_kind": "time",
                "pinned": true,
                "our_points": [
                    { "label": "Dec 23", "value": 48.0 },
                    { "label": "Today", "value": 61.0, "note": "61.0% today" }
                ],
                "competitors": [
                    { "id": "claude-mem", "name": "claude-mem", "score": 54.0 },
                    { "id": "mem0", "name": "Mem0", "score": 46.0 }
                ],
                "provenance": {
                    "origin": "handcrafted",
                    "how_made": "Synthetic 100K-turn memory update stress suite with 30 forced delete checks.",
                    "made_by": "Remnant",
                    "audited_by": "AuditBot",
                    "sample_size": "100,000 turns"
                }
            },
            {
                "id": "sealed-vault-b",
                "name": "BridgeHop-Blind-v1",
                "category": "Multi-Hop",
                "metric": "Exact Answer",
                "unit": "%",
                "higher_is_better": true,
                "split": "sealed",
                "x_axis_kind": "time",
                "pinned": false,
                "our_points": [
                    { "label": "Locked", "value": 71.5 }
                ],
                "competitors": [],
                "provenance": {
                    "origin": "handcrafted",
                    "how_made": "SECRET_METHOD_NEVER_LEAK_TO_WORKER",
                    "source_url": "https://private.example.com/sealed-eval",
                    "file_path": "study/holdout_vault/labels.jsonl",
                    "looks_used": 0,
                    "looks_budget": 1
                }
            }
        ],
        "lineage": [
            { "id": "base", "label": "Base", "score_label": "48%" },
            { "id": "current", "label": "Current", "score_label": "61%" },
            { "id": "next", "label": "Next", "score_label": "64.5%", "projected": true }
        ],
        "chart": {
            "title": "Accuracy at 100K memory scale",
            "subtitle": "9.3 ms lookup · 0 leaked deletions",
            "unit": "%",
            "points": [
                { "label": "Dec 23", "value": 48 },
                { "label": "Dec 27", "value": 55 },
                { "label": "Today", "value": 61, "note": "61% today" },
                { "label": "Next", "value": 64, "note": "Next ready ↑", "projected": true }
            ],
            "baselines": [
                { "label": "Best rival (54%)", "value": 54 }
            ]
        },
        "ideas": [
            {
                "id": "multihop",
                "title": "Multi-hop memory",
                "summary": "Solved 24 more hard questions (+29%) with zero regressions.",
                "status_label": "Ready for you",
                "stage": "ready",
                "tone": "ok",
                "plan": "Connect facts across separate sessions via anchor graph.",
                "result_label": "+29% QA",
                "from_node_id": "current",
                "merged_into_node_id": "next",
                "owner_role": "implementer",
                "owner_name": "Multi-Hop Engine",
                "owner_worker_id": worker.id.as_str(),
                "claimed": true,
                "trail": ["researcher", "implementer", "reviewer", "evaluator"]
            }
        ],
        "learnings": [
            {
                "id": "oss-gift",
                "title": "Concrete proof in first 2 seconds",
                "impact_label": "Strong win",
                "bar_pct": 88,
                "verdict": "proven"
            }
        ],
        "brief": {
            "version": "Cycle 23 (e3252d42)",
            "summary": "Deterministic lexical + anchor memory index with zero write-time LLM calls.",
            "specs": [
                { "label": "Query P50", "value": "9.3 ms", "tone": "ok" },
                { "label": "Delete leaks", "value": "0 / 30", "tone": "ok" }
            ],
            "components": [
                { "name": "Secrets Filter", "detail": "Redacts credentials before ingest", "status": "99.3%", "tone": "ok" }
            ],
            "gaps": ["Cross-session 3-hop alias drift"]
        },
        "research": {
            "summary": "29 benchmarks & 12 rival engines tracked.",
            "stats": [
                { "label": "Sources", "value": "41" },
                { "label": "Rivals", "value": "12" }
            ],
            "sources": [
                { "kind": "Benchmarks", "count": 29 },
                { "kind": "Papers", "count": 12 }
            ],
            "findings": [
                {
                    "id": "order-escort",
                    "title": "Keep superseded facts ordered instead of hiding",
                    "source_kind": "Blind Audit",
                    "found_by": "Scout",
                    "found_by_role": "scout",
                    "takeaway": "Eliminates temporal history amnesia."
                }
            ]
        },
        "splits": [
            {
                "id": "train",
                "step": 1,
                "title": "Learn patterns",
                "subtitle": "256 post pairs · open to researchers",
                "status_label": "Active",
                "tone": "ok",
                "sealed": false
            },
            {
                "id": "holdout",
                "step": 2,
                "title": "Final exam",
                "subtitle": "79 unseen pairs · hidden from agents",
                "status_label": "Sealed",
                "tone": "warn",
                "sealed": true,
                "vault_path": "study/holdout_vault"
            }
        ]
    });

    // Worker cannot mutate mission progress
    let worker_set = client
        .put(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .json(&progress_payload)
        .send()
        .await
        .expect("worker progress set");
    assert_eq!(worker_set.status(), 403);

    // Only policy will change between these two browse requests.
    let root = state.store.shared_workspace_dir(&mission.id);
    std::fs::create_dir_all(root.join("study/holdout_vault")).expect("vault");
    std::fs::write(root.join("study/holdout_vault/labels.jsonl"), "test").expect("labels");
    let browse = || {
        client
            .get(format!("{url}/v1/missions/{mid}/workspace?mode=browse"))
            .bearer_auth(&worker_tok)
    };
    let open = browse().send().await.expect("unsealed listing");
    let open_tag = open.headers()["etag"].clone();
    assert!(
        open.text()
            .await
            .expect("listing")
            .contains("holdout_vault/labels.jsonl")
    );

    // Captain publishes mission progress cleanly
    let cap_set = client
        .put(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&progress_payload)
        .send()
        .await
        .expect("captain progress set");
    assert_eq!(cap_set.status(), 200);
    let saved_prog: MissionProgress = cap_set.json().await.expect("progress json");
    assert_eq!(saved_prog.payload.slots.len(), 3);
    assert_eq!(saved_prog.payload.benchmarks.len(), 2);
    assert_eq!(saved_prog.payload.lineage.len(), 3);
    assert!(saved_prog.payload.brief.is_some());
    assert!(saved_prog.payload.research.is_some());
    assert!(!saved_prog.paused);

    let sealed = browse()
        .header("if-none-match", &open_tag)
        .send()
        .await
        .expect("sealed listing");
    assert_eq!(sealed.status(), 200);
    assert_ne!(sealed.headers()["etag"], open_tag);
    assert!(
        !sealed
            .text()
            .await
            .expect("listing")
            .contains("holdout_vault")
    );

    // 2a. Server-side redaction of sealed benchmark provenance for Worker principals
    let op_prog_resp: helmroom_core::progress::MissionProgressResponse = client
        .get(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("operator get progress")
        .json()
        .await
        .expect("op progress json");
    let op_sealed = op_prog_resp
        .progress
        .expect("op progress")
        .payload
        .benchmarks
        .into_iter()
        .find(|b| b.id == "sealed-vault-b")
        .expect("op sees sealed suite");
    assert_eq!(op_sealed.our_points.len(), 1);
    assert_eq!(
        op_sealed
            .provenance
            .as_ref()
            .and_then(|p| p.how_made.as_deref()),
        Some("SECRET_METHOD_NEVER_LEAK_TO_WORKER")
    );

    let worker_prog_resp: helmroom_core::progress::MissionProgressResponse = client
        .get(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker get progress")
        .json()
        .await
        .expect("worker progress json");
    let worker_sealed = worker_prog_resp
        .progress
        .expect("worker progress")
        .payload
        .benchmarks
        .into_iter()
        .find(|b| b.id == "sealed-vault-b")
        .expect("worker sees sealed name only");
    assert!(
        worker_sealed.our_points.is_empty(),
        "sealed points must be stripped for workers"
    );
    assert!(
        worker_sealed
            .provenance
            .as_ref()
            .and_then(|p| p.how_made.as_ref())
            .is_none(),
        "sealed how_made must be stripped for workers"
    );
    assert!(
        worker_sealed
            .provenance
            .as_ref()
            .and_then(|p| p.file_path.as_ref())
            .is_none(),
        "sealed file_path must be stripped for workers"
    );

    // 2b. Operator tweaks specialist role routing (Reviewer -> Codex / gpt-5.4 / high)
    let rp_resp = client
        .patch(format!("{url}/v1/missions/{mid}/progress/role-profiles"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "role_profiles": [
                {
                    "role": "reviewer",
                    "provider": "codex",
                    "model": "gpt-5.4",
                    "reasoning_effort": "high"
                }
            ]
        }))
        .send()
        .await
        .expect("patch role profiles");
    assert_eq!(rp_resp.status(), 200);
    let rp_prog: MissionProgress = rp_resp.json().await.expect("role profiles json");
    assert_eq!(rp_prog.payload.role_profiles.len(), 1);

    // Spawning a Reviewer without explicit provider/model uses the configured role override
    let routed_resp = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("AuditBot".to_string()),
            avatar: None,
            title: "Blind review".to_string(),
            role: Some(WorkerRole::Reviewer),
            prompt: "Audit patch".to_string(),
            provider: None,
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn routed reviewer");
    assert_eq!(routed_resp.status(), 200);
    let routed_worker: Worker = routed_resp.json().await.expect("routed worker json");
    assert_eq!(routed_worker.role, WorkerRole::Reviewer);
    assert_eq!(routed_worker.provider, ProviderPlan::Codex);
    assert_eq!(routed_worker.model, "gpt-5.4");
    assert_eq!(
        routed_worker.reasoning_effort,
        helmroom_core::ReasoningEffort::High
    );

    // Subsequent Captain progress update omitting role_profiles preserves operator routing
    let cap_reupdate = client
        .put(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&progress_payload)
        .send()
        .await
        .expect("re-update progress");
    assert_eq!(cap_reupdate.status(), 200);
    let reupdated: MissionProgress = cap_reupdate.json().await.expect("reupdated json");
    assert_eq!(reupdated.payload.role_profiles.len(), 1);

    // 2c. Dedicated operator-owned /role-routing API: Council diversity, Cheapest fail-closed, Reviewer cross-provider
    // Captain CANNOT modify operator-owned role routing
    let cap_rr_forbidden = client
        .put(format!("{url}/v1/missions/{mid}/role-routing"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&json!({ "roles": [], "approved_free_models": [] }))
        .send()
        .await
        .expect("captain role routing forbidden");
    assert_eq!(cap_rr_forbidden.status(), 403);

    // Operator configures Researcher = Council (Claude, Codex, Gemini) + Scout = Cheapest (any free, no approved free yet)
    let rr_save = client
        .put(format!("{url}/v1/missions/{mid}/role-routing"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "roles": [
                {
                    "role": "researcher",
                    "strategy": "council",
                    "entries": [
                        { "id": "r-claude", "selector": { "kind": "exact", "provider": "claude", "model": "claude-opus-4-6" }, "effort": "high" },
                        { "id": "r-codex", "selector": { "kind": "exact", "provider": "codex", "model": "gpt-5.4" }, "effort": "high" },
                        { "id": "r-gemini", "selector": { "kind": "exact", "provider": "gemini", "model": "gemini-4-neon" }, "effort": "high" }
                    ]
                },
                {
                    "role": "scout",
                    "strategy": "cheapest",
                    "entries": [
                        { "id": "s-free", "selector": { "kind": "match", "providers": [], "max_cost": "free" }, "effort": "low" }
                    ]
                }
            ],
            "approved_free_models": []
        }))
        .send()
        .await
        .expect("save role routing");
    assert_eq!(rr_save.status(), 200);

    // Spawning 3 Researchers fills 3 distinct Council seats (Claude -> Codex -> Gemini)
    let mut council_providers = Vec::new();
    for idx in 1..=3 {
        let resp = client
            .post(format!("{url}/v1/workers"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&captain_tok)
            .json(&SpawnWorkerRequest {
                mission_id: mission.id.clone(),
                parent_worker_id: None,
                name: Some(format!("Researcher-{idx}")),
                avatar: None,
                title: format!("Council seat {idx}"),
                role: Some(WorkerRole::Researcher),
                prompt: "Investigate".to_string(),
                provider: None,
                model: None,
                reasoning_effort: None,
                account_id: None,
                sandbox_profile_id: None,
            })
            .send()
            .await
            .expect("spawn council researcher");
        assert_eq!(resp.status(), 200);
        let w: Worker = resp.json().await.expect("council worker");
        council_providers.push(w.provider);
    }
    assert_eq!(
        council_providers,
        vec![
            ProviderPlan::Claude,
            ProviderPlan::Codex,
            ProviderPlan::Gemini
        ],
        "Council strategy must fill each empty seat with a distinct provider"
    );

    // Spawning a Scout with `max_cost: free` and empty allowlist MUST fail closed (400), never silently upgrade to Opus!
    let scout_fail_closed = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("FreeScout".to_string()),
            avatar: None,
            title: "Scan papers".to_string(),
            role: Some(WorkerRole::Scout),
            prompt: "Find papers".to_string(),
            provider: None,
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("scout fail closed");
    assert_eq!(
        scout_fail_closed.status(),
        400,
        "any free without approved_free_models must fail closed"
    );

    // Once operator approves a free model (or enables allow_any_free_models), Scout succeeds
    let rr_approve_free = client
        .put(format!("{url}/v1/missions/{mid}/role-routing"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "roles": [
                {
                    "role": "scout",
                    "strategy": "cheapest",
                    "entries": [
                        { "id": "s-free", "selector": { "kind": "match", "providers": [], "max_cost": "free" }, "effort": "low" }
                    ]
                }
            ],
            "allow_any_free_models": true,
            "approved_free_models": ["gemini-4-hydrogen"]
        }))
        .send()
        .await
        .expect("approve free model");
    assert_eq!(rr_approve_free.status(), 200);
    let saved_rr: Value = rr_approve_free.json().await.expect("saved rr json");
    assert_eq!(saved_rr["config"]["allow_any_free_models"], json!(true));
    let scout_ok = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("ApprovedFreeScout".to_string()),
            avatar: None,
            title: "Scan papers".to_string(),
            role: Some(WorkerRole::Scout),
            prompt: "Find papers".to_string(),
            provider: None,
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn approved free scout");
    assert_eq!(scout_ok.status(), 200);
    let scout_w: Worker = scout_ok.json().await.expect("scout worker");
    assert_eq!(scout_w.model, "gemini-4-hydrogen");
    assert_eq!(scout_w.provider, ProviderPlan::Gemini);

    // 3. Sealed holdout vault enforcement at the store/HTTP layer
    for (rel, body) in [
        ("study/discovery.jsonl", "{\"id\":1}\n"),
        (
            "study/holdout_vault/labels.jsonl",
            "{\"secret_label\":\"A\"}\n",
        ),
        (
            "study/holdout_vault_public/readme.md",
            "Public sibling note",
        ),
    ] {
        let wr = client
            .put(format!("{url}/v1/missions/{mid}/workspace/file"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&WriteWorkspaceFileRequest {
                path: rel.to_string(),
                content: body.to_string(),
            })
            .send()
            .await
            .expect("write workspace file");
        assert_eq!(wr.status(), 200, "operator should write {rel}");
    }

    // Worker CANNOT read, raw-fetch, write, or list inside sealed vault
    let worker_read_vault = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/file?path=study/holdout_vault/labels.jsonl"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker read vault");
    assert_eq!(worker_read_vault.status(), 403);

    let worker_raw_vault = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=study/holdout_vault/labels.jsonl"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker raw vault");
    assert_eq!(worker_raw_vault.status(), 403);

    let worker_write_vault = client
        .put(format!("{url}/v1/missions/{mid}/workspace/file"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .json(&WriteWorkspaceFileRequest {
            path: "study/holdout_vault/tamper.txt".to_string(),
            content: "nope".to_string(),
        })
        .send()
        .await
        .expect("worker write vault");
    assert_eq!(worker_write_vault.status(), 403);

    let worker_dir_vault = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace?dir=study/holdout_vault"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker dir vault");
    assert_eq!(worker_dir_vault.status(), 403);

    // Worker search MUST also hide sealed vault files
    let worker_search: Value = client
        .get(format!("{url}/v1/missions/{mid}/workspace?q=labels"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker search")
        .json()
        .await
        .expect("search json");
    assert!(
        worker_search["files"]
            .as_array()
            .expect("search files")
            .is_empty(),
        "sealed vault leaked into worker search: {worker_search}"
    );

    // Worker listing & searching MUST filter out sealed vault entries
    let worker_list: Value = client
        .get(format!("{url}/v1/missions/{mid}/workspace"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker list")
        .json()
        .await
        .expect("list json");
    let listed_paths: Vec<&str> = worker_list["files"]
        .as_array()
        .expect("files array")
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(listed_paths.contains(&"study/discovery.jsonl"));
    assert!(listed_paths.contains(&"study/holdout_vault_public/readme.md"));
    assert!(
        !listed_paths.iter().any(|p| p.contains("holdout_vault/")),
        "sealed vault paths leaked into worker listing: {listed_paths:?}"
    );

    // Worker CAN still read sibling prefix (`holdout_vault_public`) and open discovery file
    let worker_read_sibling = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/file?path=study/holdout_vault_public/readme.md"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .send()
        .await
        .expect("worker read sibling");
    assert_eq!(worker_read_sibling.status(), 200);

    // Captain retains access to sealed vault for final evaluation
    let cap_read_vault = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/file?path=study/holdout_vault/labels.jsonl"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .send()
        .await
        .expect("captain read vault");
    assert_eq!(cap_read_vault.status(), 200);

    // 4. Real fleet pause enforcement
    let pause_resp = client
        .post(format!("{url}/v1/missions/{mid}/progress/pause"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "paused": true }))
        .send()
        .await
        .expect("pause fleet");
    assert_eq!(pause_resp.status(), 200);
    let paused_prog: MissionProgress = pause_resp.json().await.expect("paused json");
    assert!(paused_prog.paused);

    // Captain spawn MUST fail closed with 409 Conflict while paused
    let blocked_spawn = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("BlockedScout".to_string()),
            avatar: None,
            title: "Should fail while paused".to_string(),
            role: None,
            prompt: "Do not start".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-opus-4-6".to_string()),
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("blocked spawn");
    assert_eq!(blocked_spawn.status(), 409);

    // Captain CANNOT unpause once paused by operator
    let cap_resume = client
        .post(format!("{url}/v1/missions/{mid}/progress/pause"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&json!({ "paused": false }))
        .send()
        .await
        .expect("captain resume");
    assert_eq!(cap_resume.status(), 403);

    // Operator resumes fleet, and Captain can spawn again
    let op_resume = client
        .post(format!("{url}/v1/missions/{mid}/progress/pause"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "paused": false }))
        .send()
        .await
        .expect("operator resume");
    assert_eq!(op_resume.status(), 200);

    let resumed_spawn = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("ResumedScout".to_string()),
            avatar: None,
            title: "Runs after resume".to_string(),
            role: None,
            prompt: "Continue hillclimbing".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-opus-4-6".to_string()),
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("resumed spawn");
    assert_eq!(resumed_spawn.status(), 200);

    // 5. Interactive chat cards lifecycle + inline hydration in GET /v1/chat
    let post_decision = client
        .post(format!("{url}/v1/missions/{mid}/cards"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&json!({
            "kind": "decision",
            "tone": "ok",
            "title": "Promote multi-hop memory as our new best?",
            "summary": "Connects facts across separate conversations with zero regressions.",
            "badge_label": "Passed blind review",
            "comparison": {
                "items": [
                    { "label": "Current best", "value_label": "82 / 300", "pct": 27, "tone": "neutral" },
                    { "label": "With multi-hop memory", "value_label": "106 / 300", "pct": 35, "tone": "ok" }
                ],
                "highlight_value": "+29%",
                "highlight_caption": "24 more hard questions solved · 0 safety regressions"
            },
            "technical_details": "Commit c85286b · MuSiQue 82->106/300 (p=0.00018)",
            "actions": [
                { "id": "defer", "label": "Not yet", "style": "subtle", "dismiss": true },
                { "id": "promote", "label": "Make new best", "style": "primary", "reply_text": "Promote multi-hop memory as our new best build." }
            ]
        }))
        .send()
        .await
        .expect("post decision card");
    assert_eq!(post_decision.status(), 200);
    let decision_card: ChatCard = post_decision.json().await.expect("decision card json");

    // Verify GET /v1/chat hydrates the card directly on its message
    let chat_list: Value = client
        .get(format!("{url}/v1/chat?mission_id={mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list chat")
        .json()
        .await
        .expect("chat json");
    let hydrated = chat_list["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .find(|m| m["id"].as_str() == Some(decision_card.message_id.as_str()))
        .expect("card message present in chat stream");
    assert_eq!(
        hydrated["card"]["id"].as_str(),
        Some(decision_card.id.as_str())
    );
    assert_eq!(hydrated["card"]["status"].as_str(), Some("open"));

    // Worker CANNOT respond to a human decision card
    let worker_resp_card = client
        .post(format!(
            "{url}/v1/missions/{mid}/cards/{}/respond",
            decision_card.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&worker_tok)
        .json(&json!({ "action_id": "promote" }))
        .send()
        .await
        .expect("worker respond card");
    assert_eq!(worker_resp_card.status(), 403);

    // Operator responds -> resolves card & records human reply
    let op_resp_card = client
        .post(format!(
            "{url}/v1/missions/{mid}/cards/{}/respond",
            decision_card.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "action_id": "promote" }))
        .send()
        .await
        .expect("operator respond card");
    assert_eq!(op_resp_card.status(), 200);
    let resolved: RespondChatCardResponse = op_resp_card.json().await.expect("respond json");
    assert_eq!(resolved.card.status.as_str(), "resolved");
    assert_eq!(
        resolved.card.response.as_ref().map(|r| r.label.as_str()),
        Some("Make new best")
    );
    assert!(resolved.reply_message.is_some());

    // 6. MCP parity: tools/list includes all 8 new tools, and MCP can post & respond to ab_pick card
    let mcp_list: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("mcp tools/list")
        .json()
        .await
        .expect("mcp list json");
    let tool_names: Vec<&str> = mcp_list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "progress_get",
        "progress_set",
        "progress_clear",
        "progress_pause",
        "card_post",
        "card_list",
        "card_update",
        "card_respond",
    ] {
        assert!(
            tool_names.contains(&expected),
            "MCP tools/list missing {expected}"
        );
    }

    let mcp_ab: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "card_post",
                "arguments": {
                    "mission_id": mid,
                    "kind": "ab_pick",
                    "title": "Which launch opening would you click?",
                    "badge_label": "Blind pick · 1 of 20",
                    "options": [
                        { "id": "a", "label": "Option A", "meta": "20s clip", "body": "Draft A copy", "flag_label": "Feels like AI" },
                        { "id": "b", "label": "Option B", "meta": "Terminal", "body": "Draft B copy", "flag_label": "Feels like AI" }
                    ]
                }
            }
        }))
        .send()
        .await
        .expect("mcp card_post")
        .json()
        .await
        .expect("mcp card_post json");
    assert_eq!(mcp_ab["result"]["isError"], json!(false));
    let ab_card_id = mcp_ab["result"]["structuredContent"]["id"]
        .as_str()
        .expect("ab card id")
        .to_string();

    let mcp_pick: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "card_respond",
                "arguments": {
                    "mission_id": mid,
                    "card_id": ab_card_id,
                    "option_id": "b",
                    "silent": true
                }
            }
        }))
        .send()
        .await
        .expect("mcp card_respond")
        .json()
        .await
        .expect("mcp card_respond json");
    assert_eq!(mcp_pick["result"]["isError"], json!(false));
    assert_eq!(
        mcp_pick["result"]["structuredContent"]["card"]["response"]["option_id"].as_str(),
        Some("b")
    );

    // Clear progress returns mission to zero-tax state
    let clear_resp = client
        .delete(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_tok)
        .send()
        .await
        .expect("clear progress");
    assert_eq!(clear_resp.status(), 200);

    let after_clear: Value = client
        .get(format!("{url}/v1/missions/{mid}/progress"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get cleared progress")
        .json()
        .await
        .expect("cleared json");
    assert!(after_clear["progress"].is_null());

    let _ = tx.send(true);
}
