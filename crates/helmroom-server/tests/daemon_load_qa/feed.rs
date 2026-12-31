use std::collections::BTreeSet;
use std::time::Duration;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::Timestamp;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{AgentRunStatus, MissionId, WorkerId, WorkspaceId};
use helmroom_server::progress_api::{post_chat_card_with_audit, update_chat_card_with_audit};
use helmroom_store::CaptainStore;
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};

use super::{TestResult, add_mission, add_worker, operator, spawn_test_server};

type Error = Box<dyn std::error::Error>;

fn token(store: &CaptainStore, op: &Principal, scopes: BTreeSet<Scope>) -> Result<String, Error> {
    let (_, token) = store.mint_token(
        op,
        "read",
        ActorType::ExternalAgent,
        "agent",
        None,
        None,
        scopes,
        Some(3600),
    )?;
    Ok(token)
}

fn status(phase: &str, preview: &str) -> AgentRunStatus {
    let mut status = AgentRunStatus::idle(
        ProviderPlan::Claude,
        "model",
        true,
        Timestamp::from_unix_secs(1),
    );
    status.phase = phase.into();
    status.detail = preview.into();
    status.last_output_preview = Some(preview.into());
    status
}

#[tokio::test]
async fn full_worker_read_and_conditional_gets_are_scoped_and_never_reuse_a_stale_tag() -> TestResult
{
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let store = &state.store;
    let mission = add_mission(store, "Alpha")?;
    let worker = add_worker(store, &mission, "Crew")?;
    let one = format!("{url}/v1/workers/{}", worker.id.as_str());
    let other = Principal::operator(WorkspaceId::parse("other")?, "operator");
    let other_token = token(store, &other, Scope::external_agent_scopes())?;
    let reader = token(store, &operator(), Scope::external_agent_scopes())?;
    let denied = token(store, &operator(), BTreeSet::new())?;
    let client = Client::new();
    for (key, code) in [
        ("invalid", StatusCode::UNAUTHORIZED),
        (&denied, StatusCode::FORBIDDEN),
        (&other_token, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            client.get(&one).bearer_auth(key).send().await?.status(),
            code
        );
    }
    let row: Value = client
        .get(&one)
        .bearer_auth(&reader)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(row["worker"]["prompt"], worker.prompt);
    assert_eq!(row["worker"]["id"], worker.id.as_str());
    let mid = mission.id.as_str();
    for path in [
        "missions".to_owned(),
        "workers".to_owned(),
        format!("missions/{mid}?lite=true"),
    ] {
        let endpoint = format!("{url}/v1/{path}");
        let get = || client.get(&endpoint);
        let first = get().send().await?.error_for_status()?;
        let tag = first.headers()["etag"].to_str()?.to_string();
        assert!(tag.starts_with("W/\""));
        let repeat = get()
            .header("if-none-match", format!("\"other\", {tag}"))
            .send()
            .await?;
        assert_eq!(repeat.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(repeat.headers()["etag"], tag);
        assert!(repeat.bytes().await?.is_empty());
        let scoped = get()
            .bearer_auth(&reader)
            .header("if-none-match", &tag)
            .send()
            .await?;
        assert_eq!(scoped.status(), StatusCode::OK);
        assert_ne!(scoped.headers()["etag"], tag);
        assert_eq!(
            get()
                .bearer_auth(&denied)
                .header("if-none-match", "*")
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        if path == "workers" {
            let lite = client
                .get(format!("{endpoint}?lite=1"))
                .header("if-none-match", &tag)
                .send()
                .await?;
            assert_eq!(lite.status(), StatusCode::OK);
            assert_ne!(lite.headers()["etag"], tag);
        }
        // No event or publication accompanies this write.
        store.record_audit(
            &mission.workspace_id,
            ActorType::System,
            "test",
            "write",
            mid,
            "changed",
        )?;
        let changed = get().header("if-none-match", &tag).send().await?;
        assert_eq!(changed.status(), StatusCode::OK);
        let written = changed.headers()["etag"].to_str()?.to_string();
        assert_ne!(written, tag);
        state.supervisor.set_run_state(
            &mission.workspace_id,
            &mission.id,
            None,
            status("thinking", "busy"),
        );
        let running = get().header("if-none-match", &written).send().await?;
        assert_eq!(running.status(), StatusCode::OK);
        assert_ne!(running.headers()["etag"], written);
        state.supervisor.clear_run_state(&mission.id, None);
        let cleared = get()
            .header("if-none-match", &running.headers()["etag"])
            .send()
            .await?;
        assert_eq!(cleared.status(), StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn browse_tags_track_disk_and_database_changes_and_respect_access() -> TestResult {
    let (url, state, _tx, tmp) = spawn_test_server().await?;
    let store = &state.store;
    let mission = add_mission(store, "Alpha")?;
    let mid = &mission.id;
    let root = store.shared_workspace_dir(mid);
    std::fs::create_dir_all(root.join("one/two"))?;
    std::fs::write(root.join("one/two/start"), "test")?;
    std::fs::write(root.join("file"), "test")?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path(), root.join("outside"))?;
        std::os::unix::fs::symlink(tmp.path().join("captain.db"), root.join("link"))?;
    }
    let client = Client::new();
    let endpoint = format!("{url}/v1/missions/{}/workspace?mode=browse", mid.as_str());
    let get = || client.get(&endpoint);
    let denied = token(store, &operator(), BTreeSet::new())?;
    let other = Principal::operator(WorkspaceId::parse("other")?, "operator");
    let foreign = token(store, &other, Scope::external_agent_scopes())?;
    for (key, expected) in [
        (&denied, StatusCode::FORBIDDEN),
        (&foreign, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            get()
                .bearer_auth(key)
                .header("if-none-match", "*")
                .send()
                .await?
                .status(),
            expected
        );
    }
    assert_eq!(
        client
            .get(format!("{endpoint}&dir=../"))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let mut tag = String::new();
    for step in 0..9 {
        match step {
            0 => {}
            1 => std::fs::write(root.join("one/two/extra"), "new")?,
            2 => std::fs::rename(root.join("one/two/extra"), root.join("one/two/renamed"))?,
            3 => std::fs::remove_file(root.join("one/two/renamed"))?,
            4 => store.record_shared_file_read(&mission.workspace_id, mid, "file", "Scout")?,
            5 => {
                for n in 0..601 {
                    std::fs::write(root.join(format!("one/{n}")), "")?;
                }
            }
            6 => std::fs::create_dir(root.join("added"))?,
            7 => std::fs::rename(root.join("added"), root.join("renamed"))?,
            _ => std::fs::remove_dir(root.join("renamed"))?,
        }
        let response = get().header("if-none-match", &tag).send().await?;
        assert_eq!(response.status(), StatusCode::OK, "step {step}");
        let next = response.headers()["etag"].to_str()?.to_string();
        assert!(next.starts_with("W/"), "{next}");
        assert_ne!(tag, next);
        tag = next;
        let body: Value = response.json().await?;
        assert_eq!(body["lazy"], step >= 5);
        assert!(!body.to_string().contains("outside"));
        assert!(!body.to_string().contains("link"));
        if step == 4 {
            assert_eq!(body["files"][0]["read_by"], json!(["Scout"]));
        }
        if step >= 5 {
            assert_eq!(body["files"].as_array().ok_or("files")?.len(), 1);
        }
        state.supervisor.set_run_state(
            &mission.workspace_id,
            mid,
            None,
            status("thinking", "working"),
        );
        let repeat = get().header("if-none-match", &tag).send().await?;
        assert_eq!(repeat.status(), StatusCode::NOT_MODIFIED, "step {step}");
        assert_eq!(repeat.headers()["etag"], tag);
        assert!(repeat.bytes().await?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn lite_omits_idle_defaults_and_messages_and_limits_only_finished_workers() -> TestResult {
    use helmroom_core::contract::MissionDetailResponse;
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let mission = add_mission(&state.store, "Alpha")?;
    let mid = &mission.id;
    let mut workers = Vec::new();
    for i in 0..14 {
        let w = add_worker(&state.store, &mission, &format!("Worker {i}"))?;
        if i >= 5 {
            state
                .store
                .abort_worker_subtree(&operator(), &w.id, "finished")?;
        }
        workers.push(w);
    }
    for (w, (phase, detail)) in workers.iter().zip([
        ("thinking", "running"),
        ("error", "failed"),
        ("idle", "handoff"),
        ("idle", ""),
    ]) {
        let mut st = status(phase, detail);
        st.model.clone_from(&w.model);
        if detail.is_empty() {
            st.queued_turns = 1;
        }
        state
            .supervisor
            .set_run_state(&mission.workspace_id, mid, Some(&w.id), st);
    }
    state
        .store
        .send_mission_message(&operator(), mid, None, None, 0, &"m".repeat(8192))?;
    let client = Client::new();
    let path = format!("{url}/v1/missions/{}", mid.as_str());
    let full = client
        .get(format!("{path}?finished_limit=0"))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    let response = client
        .get(format!("{path}?lite=true"))
        .send()
        .await?
        .error_for_status()?;
    let tag = response.headers()["etag"].clone();
    let lite = response.bytes().await?;
    assert!(lite.len() * 2 < full.len());
    let full: MissionDetailResponse = serde_json::from_slice(&full)?;
    let lite: MissionDetailResponse = serde_json::from_slice(&lite)?;
    assert_eq!(full.workers.len(), 14);
    assert_eq!(full.worker_run_states.len(), 14);
    assert_eq!(full.messages.len(), 1);
    assert_eq!(lite.workers.len(), 14);
    assert!(lite.messages.is_empty());
    assert_eq!(lite.worker_run_states.len(), 4);
    assert_eq!(
        lite.worker_run_states[workers[2].id.as_str()].detail,
        "handoff"
    );
    assert_eq!(
        lite.worker_run_states[workers[3].id.as_str()].queued_turns,
        1
    );
    for limit in [0, 2] {
        let bounded = client
            .get(format!("{path}?lite=1&finished_limit={limit}"))
            .header("if-none-match", &tag)
            .send()
            .await?;
        assert_eq!(bounded.status(), StatusCode::OK);
        let detail: MissionDetailResponse = bounded.json().await?;
        assert_eq!(detail.workers.len(), 5 + limit);
        assert_eq!(detail.worker_run_states, lite.worker_run_states);
        assert!(detail.workers.iter().all(|w| w.prompt.is_empty()));
        assert_eq!(
            detail.workers,
            state
                .store
                .list_workers_lite_limited(&operator(), mid, limit)?
        );
    }
    Ok(())
}

struct Wire {
    response: Response,
    received: Vec<u8>,
}

impl Wire {
    async fn open(response: Response) -> Result<(Self, String), Error> {
        let mut wire = Self {
            response: response.error_for_status()?,
            received: Vec::new(),
        };
        let (prefix, data) = wire.next().await?;
        assert_eq!(prefix, "event: ready");
        let id = data["stream_id"].as_str().ok_or("missing stream ID")?;
        assert_eq!(uuid::Uuid::parse_str(id)?.get_version_num(), 4);
        Ok((wire, id.to_string()))
    }

    async fn next(&mut self) -> Result<(String, Value), Error> {
        loop {
            if let Some(end) = self.received.windows(2).position(|w| w == b"\n\n") {
                let frame: Vec<_> = self.received.drain(..end + 2).collect();
                let (prefix, raw) = std::str::from_utf8(&frame)?
                    .split_once("\ndata: ")
                    .ok_or("missing SSE data")?;
                return Ok((prefix.to_string(), serde_json::from_str(raw)?));
            }
            let bytes = tokio::time::timeout(Duration::from_secs(5), self.response.chunk())
                .await??
                .ok_or("early EOF")?;
            self.received.extend_from_slice(&bytes);
        }
    }
}

#[tokio::test]
async fn focus_changes_in_place_for_only_the_opening_session() -> TestResult {
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let ws = WorkspaceId::default_workspace();
    let client = Client::new();
    let other = Principal::operator(WorkspaceId::parse("other")?, "operator");
    let owner = token(&state.store, &operator(), Scope::external_agent_scopes())?;
    let token2 = token(&state.store, &operator(), Scope::external_agent_scopes())?;
    let foreign = token(&state.store, &other, Scope::external_agent_scopes())?;
    let (mut wire, id) = Wire::open(
        client
            .get(format!("{url}/v1/events?focus_mission=alpha"))
            .bearer_auth(&owner)
            .send()
            .await?,
    )
    .await?;
    let post = |key: &str, stream: &str, focus: Option<&str>| {
        client
            .post(format!("{url}/v1/events/focus"))
            .bearer_auth(key)
            .json(&json!({"stream_id":stream,"mission_id":focus}))
            .send()
    };
    for (key, stream) in [
        (&token2, id.as_str()),
        (&foreign, id.as_str()),
        (&owner, "missing"),
    ] {
        assert_eq!(
            post(key, stream, Some("beta")).await?.status(),
            StatusCode::NOT_FOUND
        );
    }
    let alpha = MissionId::parse("alpha")?;
    let beta = MissionId::parse("beta")?;
    let wid = WorkerId::parse("w-1")?;
    let tick = |mid: &MissionId, worker, phase, preview| {
        state
            .supervisor
            .set_run_state(&ws, mid, worker, status(phase, preview))
    };
    tick(&alpha, None, "thinking", "foreground");
    assert_eq!(wire.next().await?.1["run_status"]["detail"], "foreground");
    for worker in [None, Some(&wid)] {
        tick(&beta, worker, "thinking", "hidden-preview");
        let (_, event) = wire.next().await?;
        assert_eq!(event["run_status"]["phase"], "thinking");
        assert_eq!(event["run_status"]["detail"], "");
        assert!(!event.to_string().contains("hidden-preview"));
        tick(&beta, worker, "thinking", "suppressed");
    }
    tick(&alpha, None, "thinking", "latest");
    assert_eq!(
        wire.next().await?.1["run_status"]["last_output_preview"],
        "latest"
    );
    assert_eq!(
        post(&owner, &id, Some("beta")).await?.status(),
        StatusCode::NO_CONTENT
    );
    // Neither a new tick nor a detail GET is needed to restore full previews.
    for worker in [None, Some(&wid)] {
        let (kind, event) = wire.next().await?;
        assert_eq!(kind, "event: agent.state");
        assert_eq!(event["seq"], 0);
        assert_eq!(event["mission_id"], "beta");
        assert_eq!(event["worker_id"], json!(worker));
        assert_eq!(event["run_status"]["detail"], "suppressed");
        assert_eq!(event["run_status"]["last_output_preview"], "suppressed");
    }
    assert_eq!(
        post(&owner, &id, Some("beta")).await?.status(),
        StatusCode::NO_CONTENT
    );
    tick(&beta, Some(&wid), "tool", "focused");
    assert_eq!(wire.next().await?.1["run_status"]["detail"], "focused");
    tick(&alpha, None, "idle", "hidden");
    let (_, background) = wire.next().await?;
    assert_eq!(background["run_status"]["phase"], "idle");
    assert!(background["run_status"]["last_output_preview"].is_null());
    assert_eq!(
        post(&owner, &id, None).await?.status(),
        StatusCode::NO_CONTENT
    );
    tick(&alpha, None, "starting", "back");
    assert_eq!(wire.next().await?.1["run_status"]["detail"], "back");
    Ok(())
}

#[tokio::test]
async fn focus_snapshot_is_private_batched_and_scoped() -> TestResult {
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let client = Client::new();
    let ws = WorkspaceId::default_workspace();
    let mid = MissionId::parse("alpha")?;
    let busy = WorkerId::parse("busy")?;
    let sup = &state.supervisor;
    sup.set_run_state(&ws, &mid, None, status("thinking", "captain"));
    sup.set_run_state(&ws, &mid, Some(&busy), status("tool", "worker"));
    sup.set_run_state(
        &ws,
        &mid,
        Some(&WorkerId::parse("idle")?),
        status("idle", "done"),
    );
    sup.set_run_state(
        &WorkspaceId::parse("other")?,
        &mid,
        Some(&WorkerId::parse("foreign")?),
        status("thinking", "secret"),
    );
    let limited = token(
        &state.store,
        &operator(),
        BTreeSet::from([Scope::MissionRead]),
    )?;
    let events = format!("{url}/v1/events?batch_ms=30&focus_mission=other");
    let (mut first, id) = Wire::open(client.get(&events).send().await?).await?;
    let (mut second, restricted_id) =
        Wire::open(client.get(&events).bearer_auth(&limited).send().await?).await?;
    let post = |stream: &str| {
        client
            .post(format!("{url}/v1/events/focus"))
            .json(&json!({"stream_id":stream, "mission_id":"alpha"}))
    };
    assert_eq!(post(&id).send().await?.status(), StatusCode::NO_CONTENT);
    let (kind, batch) = first.next().await?;
    assert_eq!(kind, "event: batch");
    assert_eq!(batch["seq"], 0);
    assert_eq!(batch["events"].as_array().ok_or("events")?.len(), 2);
    assert_eq!(batch["events"][0]["run_status"]["detail"], "captain");
    assert_eq!(batch["events"][1]["run_status"]["detail"], "worker");
    assert_eq!(
        post(&restricted_id)
            .bearer_auth(&limited)
            .send()
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    let (_, batch) = second.next().await?;
    assert_eq!(batch["events"].as_array().ok_or("events")?.len(), 1);
    assert_eq!(batch["events"][0]["run_status"]["detail"], "captain");
    sup.clear_run_state(&mid, Some(&busy));
    sup.set_run_state(&ws, &mid, None, status("idle", "done"));
    assert_eq!(
        first.next().await?.1["events"][0]["run_status"]["phase"],
        "idle"
    );
    Ok(())
}

#[tokio::test]
async fn batch_reuses_inline_rows_has_a_durable_cursor_and_keeps_control_frames_separate()
-> TestResult {
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let client = Client::new();
    let events = format!("{url}/v1/events?batch_ms=30");
    let (mut wire, _) = Wire::open(client.get(&events).send().await?).await?;
    let op = operator();
    let mission = add_mission(&state.store, "Alpha")?;
    let mid = &mission.id;
    let msg = state
        .store
        .send_chat_message(&op, mid, None, None, None, "hello")?;
    state.supervisor.publish_latest_events(&op, 0);
    state.supervisor.set_run_state(
        &mission.workspace_id,
        mid,
        None,
        status("thinking", "preview"),
    );
    let seq = state.store.max_event_seq(&mission.workspace_id)?;
    let (prefix, batch) = wire.next().await?;
    assert_eq!(prefix, format!("id: {seq}\nevent: batch"));
    assert_eq!(batch["seq"], seq);
    assert_eq!(batch["events"][0]["mission"]["id"], mid.as_str());
    assert_eq!(batch["events"][1]["message"]["id"], msg.id);
    assert_eq!(batch["events"][2]["kind"], "agent.state");
    state
        .supervisor
        .set_run_state(&mission.workspace_id, mid, None, status("idle", "done"));
    let (prefix, transient) = wire.next().await?;
    assert_eq!(prefix, "event: batch");
    assert_eq!(transient["seq"], 0);
    let (mut gap, _) = Wire::open(
        client
            .get(&events)
            .header("last-event-id", "999999")
            .send()
            .await?,
    )
    .await?;
    assert_eq!(gap.next().await?, ("id:\nevent: resync".into(), json!({})));

    let (card, _) = post_chat_card_with_audit(
        &state,
        &op,
        mid,
        &serde_json::from_value(json!({"kind":"notice","title":"Review","summary":"Ready"}))?,
    )?;
    let (_, posted) = wire.next().await?;
    for index in 0..2 {
        assert_eq!(
            posted["events"][index]["message"]["card"]["id"],
            card.id.as_str()
        );
    }
    update_chat_card_with_audit(
        &state,
        &op,
        mid,
        &card.id,
        &serde_json::from_value(json!({"status":"dismissed"}))?,
    )?;
    let (_, changed) = wire.next().await?;
    assert_eq!(changed["events"][0]["kind"], "card.updated");
    assert_eq!(
        changed["events"][0]["message"]["card"]["status"],
        "dismissed"
    );
    Ok(())
}

/// Run this fixture unchanged against the base and the new daemon. Time through
/// the last body byte, including the detail GET needed by a pre-snapshot server.
#[tokio::test]
#[ignore = "switch latency and payload measurement"]
async fn switch_wire_sizes() -> TestResult {
    use std::time::Instant;
    let (url, state, _tx, _root) = spawn_test_server().await?;
    let mission = add_mission(&state.store, "Alpha")?;
    let mid = mission.id.as_str();
    let root = state.store.shared_workspace_dir(&mission.id);
    for i in 0..50 {
        let dir = root.join(format!("folder-{i:02}"));
        std::fs::create_dir_all(&dir)?;
        for j in 0..100 {
            std::fs::write(dir.join(format!("{j:03}.txt")), "example")?;
        }
    }
    for _ in 0..40 {
        state.store.send_mission_message(
            &operator(),
            &mission.id,
            None,
            None,
            0,
            &"m".repeat(512),
        )?;
    }
    for i in 0..400 {
        let w = add_worker(&state.store, &mission, &format!("Crew {i}"))?;
        if i > 2 {
            state
                .store
                .abort_worker_subtree(&operator(), &w.id, "finished")?;
        } else {
            let mut st = status("thinking", "checking results");
            st.model.clone_from(&w.model);
            state
                .supervisor
                .set_run_state(&mission.workspace_id, &mission.id, Some(&w.id), st);
        }
    }

    let client = Client::new();
    let detail = format!("{url}/v1/missions/{mid}?lite=true");
    let browse = format!("{url}/v1/missions/{mid}/workspace?mode=browse");
    let initial = client.get(&browse).send().await?.error_for_status()?;
    let tag = initial.headers().get("etag").cloned();
    assert_eq!(initial.json::<Value>().await?["lazy"], true);
    let report = |label: &str, mut times: Vec<Duration>, len: usize| {
        times.sort();
        eprintln!(
            "{label}: median {:?}, p95 {:?}, {len} B",
            times[15], times[29]
        );
    };
    for (label, endpoint) in [
        ("browse", &browse),
        ("browse repeat", &browse),
        ("lite", &detail),
        (
            "lite finished_limit=20",
            &format!("{detail}&finished_limit=20"),
        ),
    ] {
        let mut times = Vec::new();
        let mut len = 0;
        for i in 0..34 {
            let mut get = client.get(endpoint);
            if label == "browse repeat"
                && let Some(tag) = &tag
            {
                get = get.header("if-none-match", tag);
            }
            let start = Instant::now();
            len = get.send().await?.error_for_status()?.bytes().await?.len();
            if i >= 3 {
                times.push(start.elapsed());
            }
        }
        report(label, times, len);
    }
    let (mut wire, id) = Wire::open(
        client
            .get(format!("{url}/v1/events?focus_mission=other"))
            .send()
            .await?,
    )
    .await?;
    let focus = |to: &str| {
        client
            .post(format!("{url}/v1/events/focus"))
            .json(&json!({"stream_id":id,"mission_id":to}))
            .send()
    };
    assert_eq!(focus(mid).await?.status(), StatusCode::NO_CONTENT);
    let pushed = tokio::time::timeout(Duration::from_millis(100), wire.next())
        .await
        .ok()
        .transpose()?
        .is_some();
    if pushed {
        wire.next().await?;
        wire.next().await?;
    }
    let mut times = Vec::new();
    let mut len = 0;
    for i in 0..34 {
        assert_eq!(focus("other").await?.status(), StatusCode::NO_CONTENT);
        let start = Instant::now();
        assert_eq!(focus(mid).await?.status(), StatusCode::NO_CONTENT);
        if pushed {
            while wire.received.windows(2).filter(|w| *w == b"\n\n").count() < 3 {
                let bytes = tokio::time::timeout(Duration::from_secs(2), wire.response.chunk())
                    .await??
                    .ok_or("early EOF")?;
                wire.received.extend_from_slice(&bytes);
            }
            len = wire.received.len();
            wire.received.clear();
        } else {
            len = client
                .get(&detail)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?
                .len();
        }
        if i >= 3 {
            times.push(start.elapsed());
        }
    }
    report(
        if pushed {
            "focus + SSE"
        } else {
            "focus + lite GET"
        },
        times,
        len,
    );
    Ok(())
}
