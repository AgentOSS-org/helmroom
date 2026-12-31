//! Encode each live SSE event once. Local typed subscribers keep their existing API.
use std::io::Write;
use std::sync::Arc;

use axum::body::Bytes;
use helmroom_core::types::{Event, WorkspaceId};
use tokio::sync::broadcast;

pub(crate) const RESYNC: Bytes = Bytes::from_static(b"id:\nevent: resync\ndata: {}\n\n");

#[derive(Debug)]
pub(crate) struct Frame {
    pub workspace: WorkspaceId,
    pub sequence: Option<i64>,
    pub bytes: Bytes,
}

pub(crate) fn encode(event: &Event, persisted: bool) -> Bytes {
    // No field supplied by a provider can inject another SSE record.
    if event.kind.contains(['\r', '\n', '\0']) {
        return RESYNC;
    }
    let mut bytes = Vec::with_capacity(384);
    if persisted {
        let _ = writeln!(bytes, "id: {}", event.seq);
    }
    let _ = write!(bytes, "event: {}\ndata: ", event.kind);
    if serde_json::to_writer(&mut bytes, event).is_err() {
        return RESYNC;
    }
    bytes.extend_from_slice(b"\n\n");
    Bytes::from(bytes)
}

#[derive(Debug, Clone)]
pub(crate) struct EventBus {
    typed: broadcast::Sender<Event>,
    frames: broadcast::Sender<Arc<Frame>>,
}

impl EventBus {
    pub(crate) fn new(typed: broadcast::Sender<Event>) -> Self {
        Self {
            typed,
            frames: broadcast::channel(512).0,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.typed.subscribe()
    }

    pub(crate) fn frames(&self) -> broadcast::Receiver<Arc<Frame>> {
        self.frames.subscribe()
    }

    pub(crate) fn send(&self, event: Event, persisted: bool) {
        if self.frames.receiver_count() > 0 {
            let _ = self.frames.send(Arc::new(Frame {
                workspace: event.workspace_id.clone(),
                sequence: persisted.then_some(event.seq),
                bytes: encode(&event, persisted),
            }));
        }
        let _ = self.typed.send(event);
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
