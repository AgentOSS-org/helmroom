use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use helmroom_core::types::{Event, WorkspaceId};
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at};

use super::{
    AppState, SSE_SESSION_CHECK_INTERVAL, blocking_read, extract_session_cookie,
    is_stream_session_alive,
};
use crate::events::{Frame, RESYNC, encode};

const PAGE: usize = 128;
const PING: Duration = Duration::from_secs(15);

struct Feed {
    state: Arc<AppState>,
    workspace: WorkspaceId,
    token: Option<String>,
    cookie: Option<String>,
    frames: broadcast::Receiver<Arc<Frame>>,
    shutdown: watch::Receiver<bool>,
    check: Interval,
    ping: Interval,
    replay: Option<i64>,
    pending: std::vec::IntoIter<Event>,
    delivered: i64,
}

impl Feed {
    async fn next(&mut self) -> Option<Bytes> {
        loop {
            if *self.shutdown.borrow() {
                return None;
            }
            tokio::select! {
                biased;
                changed = self.shutdown.changed() => {
                    changed.ok()?;
                }
                _ = self.check.tick(), if self.token.is_some() || self.cookie.is_some() => {
                    let store = Arc::clone(&self.state.store);
                    let token = self.token.clone();
                    let cookie = self.cookie.clone();
                    let slot = Arc::clone(&self.state.inflight).acquire_owned().await.ok()?;
                    if !tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        is_stream_session_alive(&store, token.as_deref(), cookie.as_deref())
                    }).await.ok()? {
                        return None;
                    }
                }
                _ = self.ping.tick() => return Some(Bytes::from_static(b": ping\n\n")),
                _ = std::future::ready(()), if !self.pending.as_slice().is_empty() || self.replay.is_some() => {
                    if let Some(event) = self.pending.next() {
                        self.delivered = event.seq;
                        return Some(encode(&event, true));
                    }
                    let cursor = self.replay.take()?;
                    let store = Arc::clone(&self.state.store);
                    let ws = self.workspace.clone();
                    let slot = Arc::clone(&self.state.inflight).acquire_owned().await.ok()?;
                    let page = tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        store.replay_events(&ws, cursor, PAGE)
                    }).await;
                    let Ok(Ok(Some(events))) = page else { return Some(RESYNC); };
                    self.delivered = cursor;
                    if events.len() == PAGE {
                        self.replay = events.last().map(|e| e.seq);
                    }
                    self.pending = events.into_iter();
                }
                incoming = self.frames.recv() => {
                    match incoming {
                        Ok(frame) => {
                            if frame.workspace != self.workspace {continue;}
                            // The subscription predates the snapshot. Its first frames
                            // may have already been delivered from a replay page.
                            if let Some(seq) = frame.sequence {
                                if seq <= self.delivered {continue;}
                                self.delivered = seq;
                            }
                            return Some(frame.bytes.clone());
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            self.frames = self.frames.resubscribe();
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
        let feed = Feed {
            state: Arc::clone(state),
            workspace: principal.workspace_id.clone(),
            token: principal.token_id.clone(),
            cookie: if principal.token_id.is_none() {
                cookie
            } else {
                None
            },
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
        let response = events_stream(State(Arc::clone(&state)), headers).await;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut body = response.into_body().into_data_stream();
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

        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", i64::MAX.into());
        let mut gap = events_stream(State(state), headers)
            .await
            .into_body()
            .into_data_stream();
        assert_eq!(gap.next().await.ok_or("early EOF")??, RESYNC);
        Ok(())
    }
}
