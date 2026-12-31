use std::collections::HashMap;
use std::convert::Infallible;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use helmroom_core::auth::Principal;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::types::{Event, MissionId};
use helmroom_store::hash_token;
use parking_lot::Mutex;
use serde::Deserialize;
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at};
use uuid::Uuid;

use super::{
    AppState, RequestPermit, SSE_SESSION_CHECK_INTERVAL, blocking_read, check_proto, err_response,
    extract_session_cookie, is_stream_session_alive, resolve_request_principal,
};
use crate::events::{FocusSnapshot, Frame, RESYNC, encode};

const PAGE: usize = 128;
const PING: Duration = Duration::from_secs(15);

#[derive(Default, Deserialize)]
pub(super) struct StreamQuery {
    focus_mission: Option<String>,
    #[serde(default)]
    batch_ms: i64,
}

#[derive(Deserialize)]
pub(super) struct StreamFocusRequest {
    stream_id: String,
    mission_id: Option<String>,
}

#[derive(PartialEq, Eq)]
struct Owner {
    principal: Principal,
    cookie_digest: Option<String>,
}

impl Owner {
    fn new(principal: Principal, cookie: Option<&str>) -> Self {
        let cookie_digest = if principal.token_id.is_none() {
            cookie.map(hash_token)
        } else {
            None
        };
        Self {
            principal,
            cookie_digest,
        }
    }
}

struct Registration {
    owner: Arc<Owner>,
    focus: watch::Sender<Option<MissionId>>,
}

#[derive(Default)]
pub(super) struct Streams(Mutex<HashMap<String, Registration>>);

pub(super) async fn set_focus(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StreamFocusRequest>,
) -> Response {
    permit
        .run(async move {
            let update = || -> Result<(), CaptainError> {
                check_proto(&headers)?;
                let principal = resolve_request_principal(&state, &headers, true)?;
                let owner = Owner::new(principal, extract_session_cookie(&headers).as_deref());
                let focus = req
                    .mission_id
                    .as_deref()
                    .map(MissionId::parse)
                    .transpose()?;
                let streams = state.streams.0.lock();
                let registration = streams
                    .get(&req.stream_id)
                    .filter(|entry| *entry.owner == owner)
                    .ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::NotFound,
                            "Event stream not found.",
                            "Use the stream ID from the current ready event.",
                        )
                    })?;
                registration.focus.send_if_modified(|previous| {
                    if *previous == focus {
                        return false;
                    }
                    *previous = focus;
                    true
                });
                Ok(())
            };
            match update() {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(err) => err_response(err),
            }
        })
        .await
}

#[derive(Default)]
struct Batch {
    deadline: Option<Instant>,
    events: Vec<u8>,
    sequence: Option<i64>,
    count: usize,
}

impl Batch {
    fn push(&mut self, bytes: Bytes, seq: Option<i64>, window: Duration) -> Option<Bytes> {
        if window.is_zero() {
            return Some(bytes);
        }
        if bytes == RESYNC {
            *self = Self::default();
            return Some(RESYNC);
        }
        // Each encoded frame has one JSON data line. Copy it directly, so
        // batching never parses or re-serializes a row for each subscriber.
        let Some(json) = bytes
            .split(|b| *b == b'\n')
            .find_map(|line| line.strip_prefix(b"data: "))
        else {
            *self = Self::default();
            return Some(RESYNC);
        };
        self.deadline.get_or_insert_with(|| Instant::now() + window);
        self.sequence = self.sequence.max(seq);
        if self.count > 0 {
            self.events.push(b',');
        }
        self.events.extend_from_slice(json);
        self.count += 1;
        // Bound buffering even on a hot stream or a large replay.
        (self.count >= PAGE || self.events.len() >= 256 * 1024).then(|| self.flush())
    }

    fn flush(&mut self) -> Bytes {
        let mut bytes = Vec::with_capacity(self.events.len() + 96);
        if let Some(seq) = self.sequence {
            let _ = writeln!(bytes, "id: {seq}");
        }
        let _ = write!(
            bytes,
            "event: batch\ndata: {{\"seq\":{},\"events\":[",
            self.sequence.unwrap_or(0)
        );
        bytes.extend_from_slice(&self.events);
        bytes.extend_from_slice(b"]}\n\n");
        *self = Self::default();
        bytes.into()
    }
}

struct Feed {
    state: Arc<AppState>,
    id: String,
    owner: Arc<Owner>,
    focus: watch::Receiver<Option<MissionId>>,
    snapshot: FocusSnapshot,
    ready: bool,
    window: Duration,
    batch: Batch,
    frames: broadcast::Receiver<Arc<Frame>>,
    shutdown: watch::Receiver<bool>,
    check: Interval,
    ping: Interval,
    replay: Option<i64>,
    pending: std::vec::IntoIter<Event>,
    delivered: i64,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.state.streams.0.lock().remove(&self.id);
    }
}

impl Feed {
    async fn next(&mut self) -> Option<Bytes> {
        loop {
            if *self.shutdown.borrow() {
                return None;
            }
            if self.ready {
                self.ready = false;
                return Some(Bytes::from(format!(
                    "event: ready\ndata: {{\"stream_id\":\"{}\"}}\n\n",
                    self.id
                )));
            }
            let deadline = self.batch.deadline;
            tokio::select! {
                biased;
                changed = self.shutdown.changed() => {
                    changed.ok()?;
                }
                _ = self.check.tick(), if self.owner.principal.token_id.is_some() || self.owner.cookie_digest.is_some() => {
                    let store = Arc::clone(&self.state.store);
                    let owner = Arc::clone(&self.owner);
                    let slot = Arc::clone(&self.state.inflight).acquire_owned().await.ok()?;
                    if !tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        is_stream_session_alive(&store, owner.principal.token_id.as_deref(), owner.cookie_digest.as_deref())
                    }).await.ok()? {
                        return None;
                    }
                }
                changed = self.focus.changed() => {
                    changed.ok()?;
                    let mission = self.focus.borrow_and_update().clone();
                    self.snapshot = mission.as_ref().map(|mid| {
                        self.state.supervisor.focus_snapshot(&self.owner.principal, mid)
                    }).unwrap_or_default();
                }
                _ = std::future::ready(()), if !self.snapshot.pending.as_slice().is_empty() => {
                    let event = self.snapshot.pending.next()?;
                    if let Some(bytes) = self.batch.push(encode(&event, false), None, self.window) {
                        return Some(bytes);
                    }
                    // A focus change is interactive. Keep the batch wire format
                    // and flush its last page without waiting for the timer.
                    if self.snapshot.pending.as_slice().is_empty() {
                        return Some(self.batch.flush());
                    }
                }
                _ = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => return Some(self.batch.flush()),
                _ = self.ping.tick() => return Some(Bytes::from_static(b": ping\n\n")),
                _ = std::future::ready(()), if !self.pending.as_slice().is_empty() || self.replay.is_some() => {
                    if let Some(event) = self.pending.next() {
                        self.delivered = event.seq;
                        if let Some(bytes) = self.batch.push(encode(&event,true),Some(event.seq),self.window) {
                            return Some(bytes);
                        }
                        continue;
                    }
                    let cursor = self.replay.take()?;
                    let store = Arc::clone(&self.state.store);
                    let ws = self.owner.principal.workspace_id.clone();
                    let slot = Arc::clone(&self.state.inflight).acquire_owned().await.ok()?;
                    let page = tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        store.replay_events(&ws, cursor, PAGE)
                    }).await;
                    let Ok(Ok(Some(events))) = page else { self.batch = Batch::default(); return Some(RESYNC); };
                    self.delivered = cursor;
                    if events.len() == PAGE {
                        self.replay = events.last().map(|e| e.seq);
                    }
                    self.pending = events.into_iter();
                }
                incoming = self.frames.recv() => {
                    match incoming {
                        Ok(frame) => {
                            let focus = self.focus.borrow();
                            if self.snapshot.covers(&frame, focus.as_ref()) {continue;}
                            let Some(bytes) = frame.for_stream(&self.owner.principal, focus.as_ref()) else {continue;};
                            // The subscription predates the snapshot. Its first frames
                            // may have already been delivered from a replay page.
                            if let Some(seq) = frame.sequence {
                                if seq <= self.delivered {continue;}
                                self.delivered = seq;
                            }
                            if let Some(output) = self.batch.push(bytes,frame.sequence,self.window) {return Some(output);}
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            self.frames = self.frames.resubscribe();
                            self.batch = Batch::default();
                            return Some(RESYNC);
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        }
    }
}

pub(super) async fn events_stream(
    State(state): State<Arc<AppState>>,
    Query(q): Query<StreamQuery>,
    headers: HeaderMap,
) -> Response {
    let replay = headers.get("last-event-id").map(|value| {
        value
            .to_str()
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(-1)
    });
    let cookie = extract_session_cookie(&headers);
    blocking_read(state, headers, move |state, principal| {
        let timer = |period| {
            let mut timer = interval_at(Instant::now() + period, period);
            timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
            timer
        };
        let initial = q
            .focus_mission
            .as_deref()
            .map(MissionId::parse)
            .transpose()?;
        let (focus_tx, focus) = watch::channel(initial);
        let id = Uuid::new_v4().to_string();
        let owner = Arc::new(Owner::new(principal.clone(), cookie.as_deref()));
        state.streams.0.lock().insert(
            id.clone(),
            Registration {
                owner: Arc::clone(&owner),
                focus: focus_tx,
            },
        );
        let feed = Feed {
            state: Arc::clone(state),
            id,
            owner,
            focus,
            snapshot: FocusSnapshot::default(),
            ready: true,
            window: Duration::from_millis(q.batch_ms.clamp(0, 200).unsigned_abs()),
            batch: Batch::default(),
            frames: state.supervisor.subscribe_frames(),
            shutdown: state.shutdown_rx.clone(),
            check: timer(SSE_SESSION_CHECK_INTERVAL),
            ping: timer(PING),
            replay,
            pending: Vec::new().into_iter(),
            delivered: 0,
        };
        let stream = futures_util::stream::unfold(feed, |mut feed| async move {
            let frame = feed.next().await?;
            Some((Ok::<Bytes, Infallible>(frame), feed))
        });
        Ok((
            [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            Body::from_stream(stream),
        )
            .into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppConfig, RuntimeMode, Supervisor};
    use futures_util::StreamExt;
    use helmroom_core::Principal;
    use helmroom_core::auth::ActorType;
    use helmroom_core::types::WorkspaceId;
    use helmroom_store::CaptainStore;

    #[tokio::test]
    async fn replay_overlaps_live_delivery_and_lag_requests_a_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let store = Arc::new(CaptainStore::open(root.path().join("test.db"))?);
        let sup = Arc::new(Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::SimulatedDemo,
            String::new(),
        ));
        let (_tx, rx) = watch::channel(false);
        let state = Arc::new(AppState::new(
            Arc::clone(&store),
            Arc::clone(&sup),
            AppConfig {
                data_dir: root.path().into(),
                listen: "127.0.0.1:0".parse()?,
                assets_dir: None,
                no_terminal: true,
                secure_cookies: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )?);
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "op");
        let append = |summary: &str| {
            store.append_event(
                &ws,
                None,
                None,
                ActorType::System,
                "test",
                "chat.message",
                summary,
            )
        };
        append("anchor")?;
        let cursor = store.max_event_seq(&ws)?;
        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", cursor.into());
        let response = events_stream(
            State(Arc::clone(&state)),
            Query(StreamQuery::default()),
            headers,
        )
        .await;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut body = response.into_body().into_data_stream();
        assert!(
            body.next()
                .await
                .ok_or("early EOF")??
                .starts_with(b"event: ready\n")
        );
        for _ in 0..=PAGE {
            append("missed")?;
        }
        sup.publish_latest_events(&op, 0);
        for i in 1..=PAGE + 1 {
            let bytes = body.next().await.ok_or("early EOF")??;
            let text = std::str::from_utf8(&bytes)?;
            assert!(text.starts_with(&format!(
                "id: {}\nevent: chat.message\ndata: ",
                cursor + i64::try_from(i)?
            )));
            assert!(text.contains("missed"));
        }
        append("live")?;
        sup.publish_latest_events(&op, 0);
        let bytes = body.next().await.ok_or("early EOF")??;
        assert!(std::str::from_utf8(&bytes)?.contains("live"));
        for _ in 0..513 {
            append("burst")?;
        }
        sup.publish_latest_events(&op, 0);
        assert_eq!(body.next().await.ok_or("early EOF")??, RESYNC);
        assert_eq!(state.streams.0.lock().len(), 1);
        drop(body);
        assert!(state.streams.0.lock().is_empty());

        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", i64::MAX.into());
        let mut gap = events_stream(State(state), Query(StreamQuery::default()), headers)
            .await
            .into_body()
            .into_data_stream();
        assert!(
            gap.next()
                .await
                .ok_or("early EOF")??
                .starts_with(b"event: ready\n")
        );
        assert_eq!(gap.next().await.ok_or("early EOF")??, RESYNC);
        Ok(())
    }
}
