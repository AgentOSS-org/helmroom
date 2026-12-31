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
