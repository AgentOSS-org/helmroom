//! Encode each live SSE representation once. Typed subscribers retain every status.
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use helmroom_core::auth::{Principal, Scope};
use helmroom_core::types::{
    ChatMessage, ChatRelation, Event, Mission, MissionId, Worker, WorkerId, WorkspaceId,
};
use helmroom_store::CaptainStore;
use parking_lot::Mutex;
use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::broadcast;

pub(crate) const RESYNC: Bytes = Bytes::from_static(b"id:\nevent: resync\ndata: {}\n\n");
const PREVIEW_PERIOD: Duration = Duration::from_millis(250);
const INLINE_BODY_BYTES: usize = 8192;

#[derive(Debug)]
enum RowAccess {
    Mission,
    Worker,
    Chat,
}

impl RowAccess {
    fn allowed(&self, principal: &Principal) -> bool {
        let has = |scope| principal.scopes.contains(&scope);
        match self {
            Self::Mission => has(Scope::MissionRead),
            Self::Worker => has(Scope::WorkerRead),
            Self::Chat => has(Scope::MissionRead) || has(Scope::WorkerRead),
        }
    }
}

#[derive(Debug)]
enum Delivery {
    All,
    Inline {
        scope: RowAccess,
        fallback: Bytes,
    },
    Status {
        mission: MissionId,
        worker: Option<WorkerId>,
        revision: u64,
        background: Option<Bytes>,
    },
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub workspace: WorkspaceId,
    pub sequence: Option<i64>,
    bytes: Bytes,
    delivery: Delivery,
}

impl Frame {
    pub(crate) fn for_stream(
        &self,
        principal: &Principal,
        focus: Option<&MissionId>,
    ) -> Option<Bytes> {
        if self.workspace != principal.workspace_id {
            return None;
        }
        match &self.delivery {
            Delivery::Status {
                mission, worker, ..
            } if !can_read_status(principal, mission, worker.as_ref()) => None,
            Delivery::Status {
                mission,
                background,
                ..
            } if focus.is_some_and(|mid| mid != mission) => background.clone(),
            Delivery::Inline { scope, fallback } if !scope.allowed(principal) => {
                Some(fallback.clone())
            }
            _ => Some(self.bytes.clone()),
        }
    }
}

fn can_read_status(principal: &Principal, mission: &MissionId, worker: Option<&WorkerId>) -> bool {
    let scope = if worker.is_some() {
        Scope::WorkerRead
    } else {
        Scope::MissionRead
    };
    principal.scopes.contains(&scope)
        && principal
            .mission_scope
            .as_ref()
            .is_none_or(|id| id == mission)
        && principal
            .worker_scope
            .as_ref()
            .is_none_or(|id| Some(id) == worker)
}

/// A private, transient replay for one subscriber. A queued broadcast or a
/// delayed preview from before the snapshot must not overwrite a newer status.
#[derive(Default)]
pub(crate) struct FocusSnapshot {
    pub pending: std::vec::IntoIter<Arc<Event>>,
    revisions: HashMap<Option<WorkerId>, u64>,
}

impl FocusSnapshot {
    pub fn covers(&self, frame: &Frame, focus: Option<&MissionId>) -> bool {
        matches!(&frame.delivery,
            Delivery::Status { mission, worker, revision, .. }
                if Some(mission) == focus && self.revisions.get(worker).is_some_and(|seen| revision <= seen))
    }
}

#[derive(Default, Serialize)]
struct Rows {
    #[serde(skip_serializing_if = "Option::is_none")]
    rooms: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mirror_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_len: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    worker: Option<Worker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mission: Option<Mission>,
}

impl Rows {
    fn for_event(store: &CaptainStore, event: &Event) -> Option<(RowAccess, Self)> {
        let mid = event.mission_id.as_ref()?;
        let reader = Principal::operator(event.workspace_id.clone(), "feed");
        let mut rows = Self::default();
        let scope = match event.kind.as_str() {
            "chat.message" | "chat.reply" | "card.posted" | "card.updated" => {
                let (message, mirror) = store.live_chat_message(&reader, event.seq).ok()??;
                let room = |mid: &MissionId, wid: Option<&WorkerId>| {
                    format!(
                        "{}:{}",
                        mid.as_str(),
                        wid.map_or("captain", WorkerId::as_str)
                    )
                };
                let mut rooms = vec![room(&message.mission_id, message.room_worker_id.as_ref())];
                if mirror.is_some() {
                    // Interjections store the sender's copy first. Routed messages
                    // store the recipient's copy first.
                    let (other, worker) = if message.relation == ChatRelation::AdminInterject {
                        (
                            message.to_mission_id.as_ref()?,
                            message.to_worker_id.as_ref(),
                        )
                    } else {
                        (
                            message.from_mission_id.as_ref().unwrap_or(mid),
                            message.from_worker_id.as_ref(),
                        )
                    };
                    rooms.push(room(other, worker));
                }
                rows.rooms = Some(rooms);
                if message.body.len() <= INLINE_BODY_BYTES {
                    rows.message = Some(message);
                    rows.mirror_id = mirror;
                } else {
                    rows.body_len = Some(message.body.len());
                }
                RowAccess::Chat
            }
            kind if kind.starts_with("worker.") => {
                rows.worker = Some(
                    store
                        .get_worker_lite(&reader, event.worker_id.as_ref()?)
                        .ok()?,
                );
                RowAccess::Worker
            }
            kind if kind.starts_with("mission.") => {
                rows.mission = Some(store.get_mission(&reader, mid).ok()?);
                RowAccess::Mission
            }
            _ => return None,
        };
        Some((scope, rows))
    }
}

#[derive(Serialize)]
struct LiveEvent<'a> {
    #[serde(flatten)]
    event: &'a Event,
    #[serde(flatten)]
    rows: Rows,
}

pub(crate) fn encode(event: &Event, persisted: bool) -> Bytes {
    encode_payload(event, persisted, event)
}

fn encode_payload(event: &Event, persisted: bool, payload: &impl Serialize) -> Bytes {
    // No field supplied by a provider can inject another SSE record.
    if event.kind.contains(['\r', '\n', '\0']) {
        return RESYNC;
    }
    let mut bytes = Vec::with_capacity(384);
    if persisted {
        let _ = writeln!(bytes, "id: {}", event.seq);
    }
    let _ = write!(bytes, "event: {}\ndata: ", event.kind);
    if serde_json::to_writer(&mut bytes, payload).is_err() {
        return RESYNC;
    }
    bytes.extend_from_slice(b"\n\n");
    Bytes::from(bytes)
}

#[derive(Debug, Default)]
struct Previews {
    revision: u64,
    latest: HashMap<String, (u64, Arc<Event>)>,
    pending: HashMap<String, (u64, Arc<Event>)>,
    flushing: bool,
    runtime: Option<Handle>,
}

#[derive(Debug, Clone)]
pub(crate) struct EventBus {
    typed: broadcast::Sender<Event>,
    frames: broadcast::Sender<Arc<Frame>>,
    previews: Arc<Mutex<Previews>>,
}

impl EventBus {
    pub(crate) fn new(typed: broadcast::Sender<Event>) -> Self {
        Self {
            typed,
            frames: broadcast::channel(512).0,
            previews: Arc::default(),
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.typed.subscribe()
    }

    pub(crate) fn frames(&self) -> broadcast::Receiver<Arc<Frame>> {
        // Provider callbacks can run outside Tokio. Schedule on the stream runtime.
        if let Ok(runtime) = Handle::try_current() {
            self.previews.lock().runtime = Some(runtime);
        }
        self.frames.subscribe()
    }

    pub(crate) fn send(&self, event: Event, store: Option<&CaptainStore>) {
        if self.frames.receiver_count() > 0 {
            let base = encode(&event, store.is_some());
            let (bytes, delivery) = match store.and_then(|store| Rows::for_event(store, &event)) {
                Some((scope, rows)) => (
                    encode_payload(
                        &event,
                        true,
                        &LiveEvent {
                            event: &event,
                            rows,
                        },
                    ),
                    Delivery::Inline {
                        scope,
                        fallback: base,
                    },
                ),
                None => (base, Delivery::All),
            };
            let _ = self.frames.send(Arc::new(Frame {
                workspace: event.workspace_id.clone(),
                sequence: store.map(|_| event.seq),
                bytes,
                delivery,
            }));
        }
        let _ = self.typed.send(event);
    }

    pub(crate) fn clear_status(&self, key: &str) {
        let mut slots = self.previews.lock();
        slots.pending.remove(key);
        slots.latest.remove(key);
    }

    pub(crate) fn focus_snapshot(
        &self,
        principal: &Principal,
        mission: &MissionId,
    ) -> FocusSnapshot {
        let slots = self.previews.lock();
        let mut events = Vec::new();
        let mut revisions = HashMap::new();
        for (revision, event) in slots.latest.values() {
            if event.workspace_id == principal.workspace_id
                && event.mission_id.as_ref() == Some(mission)
                && can_read_status(principal, mission, event.worker_id.as_ref())
            {
                events.push(Arc::clone(event));
                revisions.insert(event.worker_id.clone(), *revision);
            }
        }
        drop(slots);
        events.sort_unstable_by(|a, b| a.worker_id.cmp(&b.worker_id));
        FocusSnapshot {
            pending: events.into_iter(),
            revisions,
        }
    }

    pub(crate) fn status(&self, key: &str, event: Event, transition: bool) {
        if self.typed.receiver_count() > 0 {
            let _ = self.typed.send(event.clone());
        }
        let mut slots = self.previews.lock();
        slots.revision += 1;
        let revision = slots.revision;
        let event = Arc::new(event);
        if event
            .run_status
            .as_ref()
            .is_some_and(|st| st.phase != "idle" || st.queued_turns > 0)
        {
            slots
                .latest
                .insert(key.to_owned(), (revision, Arc::clone(&event)));
        } else {
            slots.latest.remove(key);
        }
        if transition || self.frames.receiver_count() == 0 {
            slots.pending.remove(key);
            if self.frames.receiver_count() > 0 {
                self.publish_status(&event, revision, transition);
            }
            return;
        }
        let Some(runtime) = slots.runtime.clone() else {
            self.publish_status(&event, revision, false);
            return;
        };
        slots.pending.insert(key.to_string(), (revision, event));
        if !slots.flushing {
            slots.flushing = true;
            let bus = self.clone();
            runtime.spawn(async move {
                let mut timer = tokio::time::interval(PREVIEW_PERIOD);
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                timer.tick().await;
                loop {
                    timer.tick().await;
                    // Keep sends ordered with phase changes. A drained preview must
                    // never arrive after the idle event that superseded it.
                    let mut slots = bus.previews.lock();
                    if slots.pending.is_empty() || bus.frames.receiver_count() == 0 {
                        slots.pending.clear();
                        slots.flushing = false;
                        break;
                    }
                    for (_, (revision, event)) in slots.pending.drain() {
                        bus.publish_status(&event, revision, false);
                    }
                }
            });
        }
    }

    fn publish_status(&self, event: &Event, revision: u64, transition: bool) {
        let Some(mission) = event.mission_id.clone() else {
            return;
        };
        let bytes = encode(event, false);
        let background = transition.then(|| {
            let mut event = event.clone();
            // Preserve the status shape for existing consumers. The summary and
            // queued items also contain text from the active turn.
            if let Some(status) = event.run_status.as_mut() {
                event.summary.clone_from(&status.phase);
                status.detail.clear();
                status.last_output_preview = None;
                status.queued_items.clear();
            }
            encode(&event, false)
        });
        let _ = self.frames.send(Arc::new(Frame {
            workspace: event.workspace_id.clone(),
            sequence: None,
            bytes,
            delivery: Delivery::Status {
                mission,
                worker: event.worker_id.clone(),
                revision,
                background,
            },
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RuntimeMode, Supervisor};
    use helmroom_core::Principal;
    use helmroom_core::auth::ActorType;
    use helmroom_store::CaptainStore;
    use std::sync::Barrier;

    use helmroom_core::clock::Timestamp;
    use helmroom_core::provider::ProviderPlan;
    use helmroom_core::types::AgentRunStatus;
    use serde_json::{Value, json};

    type Error = Box<dyn std::error::Error>;

    fn data(bytes: &[u8]) -> Result<Value, Error> {
        let raw = std::str::from_utf8(bytes)?
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .ok_or("missing data")?;
        Ok(serde_json::from_str(raw)?)
    }

    #[test]
    fn live_rows_link_the_exact_message_and_both_room_cursors() -> Result<(), Error> {
        let root = tempfile::tempdir()?;
        let store = Arc::new(CaptainStore::open(root.path().join("test.db"))?);
        let sup = Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::SimulatedDemo,
            String::new(),
        );
        let mut rx = sup.subscribe_frames();
        let mut second = sup.subscribe_frames();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "local");
        let mut restricted = op.clone();
        restricted.scopes.clear();
        let mission =
            store.create_mission(&op, "Alpha", "Review", "", "main", ProviderPlan::Claude)?;
        let mid = &mission.id;
        let worker = store.spawn_worker(
            &op,
            mid,
            "Worker",
            &"private".repeat(1024),
            ProviderPlan::Claude,
        )?;
        let wid = &worker.id;
        let cap = format!("{}:captain", mid.as_str());
        let room = format!("{}:{}", mid.as_str(), wid.as_str());
        let short = store.send_chat_message(&op, mid, None, None, None, &"é".repeat(4096))?;
        let large = store.send_chat_message(&op, mid, None, None, None, &"é".repeat(4097))?;
        let reply =
            store.append_chat_reply(&ws, mid, Some(wid), "Worker", "worker", "line\nline")?;
        store.append_chat_reply(&ws, mid, Some(wid), "Worker", "worker", &"x".repeat(8193))?;
        let routed = store.send_chat_message(&op, mid, Some(wid), None, Some(mid), "check")?;
        let mirror = store
            .list_chat_messages(&op, mid, None)?
            .pop()
            .ok_or("missing sender copy")?;
        let (admin, _, _) =
            store.send_admin_pair_interject(&op, mid, None, mid, Some(wid), "Please wait")?;
        // Publish the entire backlog at once to catch accidental latest-row joins.
        sup.publish_latest_events(&op, 0);
        let mut next = |kind: &str| -> Result<Value, Error> {
            let frame = rx.try_recv()?;
            assert!(Arc::ptr_eq(&frame, &second.try_recv()?));
            let event = data(&frame.bytes)?;
            assert_eq!(event["kind"], kind);
            let base = data(
                &frame
                    .for_stream(&restricted, None)
                    .ok_or("missing fallback")?,
            )?;
            assert_eq!(base["seq"], event["seq"]);
            assert!(
                ["mission", "worker", "rooms", "message"]
                    .iter()
                    .all(|key| base.get(*key).is_none())
            );
            Ok(event)
        };
        assert_eq!(
            next("mission.created")?["mission"],
            json!(store.get_mission(&op, mid)?)
        );
        let spawned = next("worker.spawned")?;
        assert_eq!(
            spawned["worker"],
            json!(store.list_workers_lite(&op, Some(mid))?[0])
        );
        assert_eq!(spawned["worker"]["prompt"], "");
        let msg = next("chat.message")?;
        assert_eq!(msg["message"], json!(short));
        assert_eq!(msg["rooms"], json!([cap]));
        assert!(msg.get("body_len").is_none());
        let omitted = next("chat.message")?;
        assert!(omitted.get("message").is_none());
        assert_eq!(omitted["body_len"], large.body.len());
        assert_eq!(omitted["rooms"], json!([cap]));
        let msg = next("chat.reply")?;
        assert_eq!(msg["message"], json!(reply));
        assert_eq!(msg["rooms"], json!([room]));
        let omitted = next("chat.reply")?;
        assert!(omitted.get("message").is_none());
        assert_eq!(omitted["body_len"], 8193);
        let msg = next("chat.message")?;
        assert_eq!(msg["message"], json!(routed));
        assert_eq!(msg["rooms"], json!([room, cap]));
        assert_eq!(msg["mirror_id"], mirror.id);
        let msg = next("chat.message")?;
        assert_eq!(msg["message"], json!(admin));
        assert_eq!(msg["rooms"], json!([cap, room]));
        Ok(())
    }

    #[tokio::test]
    async fn previews_keep_the_latest_per_agent_and_never_follow_idle() -> Result<(), Error> {
        let root = tempfile::tempdir()?;
        let store = Arc::new(CaptainStore::open(root.path().join("test.db"))?);
        let sup = Supervisor::new(store, RuntimeMode::SimulatedDemo, String::new());
        let mut rx = sup.subscribe_frames();
        let ws = WorkspaceId::default_workspace();
        let mid = MissionId::parse("one")?;
        let wid = WorkerId::parse("worker")?;
        let tick = |worker, phase: &str, text: &str| {
            let mut status = AgentRunStatus::idle(
                ProviderPlan::Claude,
                "model",
                false,
                Timestamp::from_unix_secs(1),
            );
            status.phase = phase.into();
            status.detail = text.into();
            status.last_output_preview = Some(text.into());
            sup.set_run_state(&ws, &mid, worker, status);
        };
        for worker in [None, Some(&wid)] {
            tick(worker, "thinking", "start");
            assert_eq!(
                data(&rx.try_recv()?.bytes)?["run_status"]["phase"],
                "thinking"
            );
        }
        let started = tokio::time::Instant::now();
        for worker in [None, Some(&wid)] {
            tick(worker, "thinking", "old");
            tick(worker, "thinking", "latest");
        }
        assert!(rx.try_recv().is_err());
        let reader = Principal::operator(ws.clone(), "op");
        let snapshot = sup.focus_snapshot(&reader, &mid);
        assert_eq!(snapshot.pending.len(), 2);
        for event in snapshot.pending.as_slice() {
            assert_eq!(
                event.run_status.as_ref().ok_or("missing status")?.detail,
                "latest"
            );
        }
        for _ in 0..2 {
            let frame = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await??;
            assert!(snapshot.covers(&frame, Some(&mid)));
            assert!(started.elapsed() >= Duration::from_millis(240));
            assert_eq!(
                data(&frame.bytes)?["run_status"]["last_output_preview"],
                "latest"
            );
        }
        tick(None, "thinking", "obsolete");
        tick(None, "idle", "done");
        let idle = rx.try_recv()?;
        assert!(!snapshot.covers(&idle, Some(&mid)));
        assert_eq!(data(&idle.bytes)?["run_status"]["phase"], "idle");
        tick(Some(&wid), "thinking", "cleared");
        sup.clear_run_state(&mid, Some(&wid));
        assert_eq!(sup.focus_snapshot(&reader, &mid).pending.len(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), rx.recv())
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn concurrent_publishers_send_one_shared_frame_per_persisted_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let store = Arc::new(CaptainStore::open(root.path().join("test.db"))?);
        let sup = Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::SimulatedDemo,
            String::new(),
        );
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mut a = sup.subscribe_frames();
        let mut b = sup.subscribe_frames();
        let barrier = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let result = (0..20).try_for_each(|_| {
                        store.append_event(
                            &ws,
                            None,
                            None,
                            ActorType::System,
                            "test",
                            "chat.message",
                            "line\nline",
                        )
                    });
                    barrier.wait();
                    assert!(result.is_ok());
                    sup.publish_latest_events(&op, 0);
                });
            }
        });
        let events = store.list_events_since(&op, 0, 500)?;
        assert_eq!(events.len(), 160);
        for event in events {
            let frame = a.try_recv()?;
            assert_eq!(frame.sequence, Some(event.seq));
            assert!(Arc::ptr_eq(&frame, &b.try_recv()?));
            assert!(std::str::from_utf8(&frame.bytes)?.ends_with("\n\n"));
            assert!(std::str::from_utf8(&encode(&event, false))?.starts_with("event: "));
        }
        assert!(matches!(
            a.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        Ok(())
    }
}
