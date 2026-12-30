//! One socket, one offset cursor for both replay and live data. No queue of
//! output chunks. Watch notifications coalesce while the viewer has no credit.
use super::{Access, Arc, CaptainStore, Duration, Instant, Lease, Size};
use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code::*};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{interval, timeout};

const WINDOW: u64 = 128 * 1024;
const FRAME: usize = 16 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
type Outcome<T> = std::result::Result<T, u16>;

pub(crate) fn decimal(v: &str) -> Result<u64, ()> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    v.parse().map_err(|_| ())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Control {
    Ack { next: String },
    Resize { cols: u16, rows: u16 },
    Ping { id: u64 },
    Pong { id: u64 },
}

struct Cursor {
    sent: u64,
    ack: u64,
    resized: u64,
    initialized: bool,
    finished: bool,
    last_credit: Instant,
    last_input: Instant,
    ping: Option<u64>,
    nonce: u64,
    controls: u32,
    input_budget: f64,
    refill: Instant,
}

impl Cursor {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            sent: 0,
            ack: 0,
            resized: 0,
            initialized: false,
            finished: false,
            last_credit: now,
            last_input: now,
            ping: None,
            nonce: 0,
            controls: 0,
            input_budget: 65536.0,
            refill: now,
        }
    }

    fn next(&mut self, lease: &Lease) -> Outcome<Option<Message>> {
        let s = &lease.session;
        let d = s.data.lock();
        if !d.attached(lease.serial) {
            return Err(POLICY);
        }
        let ring = &d.ring;
        if !self.initialized {
            let resume = lease
                .resume
                .filter(|&n| n >= ring.retained() && n <= ring.next);
            if resume.is_none() && !ring.reset_ready() && d.exited.is_none() {
                return Ok(None);
            }
            let start = resume.unwrap_or(ring.first);
            self.sent = start;
            self.ack = start;
            self.resized = d.resized;
            self.initialized = true;
            return Ok(Some(text(&json!({"type":"meta","generation":s.generation,
                "first":ring.first.to_string(),"next":ring.next.to_string(),"start":start.to_string(),
                "reset":resume.is_none(),"truncated":resume.is_none()&&start>0,
                "cols":d.size.cols,"rows":d.size.rows}))));
        }
        if self.sent < ring.retained() {
            if !ring.reset_ready() && d.exited.is_none() {
                return Ok(None);
            }
            self.initialized = false;
            return Ok(Some(text(
                &json!({"type":"gap","first":ring.first.to_string(),"next":ring.next.to_string()}),
            )));
        }
        if self.resized != d.resized {
            self.resized = d.resized;
            return Ok(Some(text(
                &json!({"type":"resized","cols":d.size.cols,"rows":d.size.rows}),
            )));
        }
        let credit = WINDOW.saturating_sub(self.sent - self.ack);
        if let Some(frame) = ring.frame(
            self.sent,
            FRAME.min(usize::try_from(credit).unwrap_or_default()),
        ) {
            if self.sent == self.ack {
                self.last_credit = Instant::now();
            }
            self.sent += (frame.len() - 8) as u64;
            return Ok(Some(Message::binary(frame)));
        }
        if self.sent == ring.next
            && let Some((_, exit)) = &d.exited
        {
            self.finished = true;
            let mut exit = exit.clone();
            exit["type"] = json!("exit");
            exit["next"] = json!(ring.next.to_string());
            return Ok(Some(text(&exit)));
        }
        Ok(None)
    }

    fn input(&mut self, msg: Message, lease: &Lease) -> Outcome<Option<Message>> {
        let now = Instant::now();
        if self.ping.is_none() {
            self.last_input = now;
        }
        if !self.initialized {
            return Err(POLICY);
        }
        let mut d = lease.session.data.lock();
        if !d.attached(lease.serial) {
            return Err(POLICY);
        }
        match msg {
            Message::Close(_) => return Err(NORMAL),
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Binary(bytes) => {
                self.input_budget = (self.input_budget
                    + self.refill.elapsed().as_secs_f64() * 131_072.0)
                    .min(65_536.0);
                self.refill = now;
                self.input_budget -= bytes.len() as f64;
                if self.input_budget < 0.0 {
                    return Err(AGAIN);
                }
                d.input
                    .as_ref()
                    .ok_or(POLICY)?
                    .try_send((lease.serial, bytes.to_vec()))
                    .map_err(|_| AGAIN)?;
                d.activity = now;
            }
            Message::Text(raw) => {
                if raw.len() > 2048 {
                    return Err(SIZE);
                }
                let control: Control = serde_json::from_str(&raw).map_err(|_| POLICY)?;
                if !matches!(control, Control::Ack { .. }) {
                    self.controls += 1;
                    if self.controls > 30 {
                        return Err(AGAIN);
                    }
                }
                match control {
                    Control::Ack { next } => {
                        let next = decimal(&next).map_err(|_| POLICY)?;
                        if next > self.sent {
                            return Err(POLICY);
                        }
                        // Acknowledgements already on the wire at a gap may
                        // refer to evicted data. They never restore credit.
                        if next > self.ack {
                            self.ack = next;
                            self.last_credit = now;
                        }
                    }
                    Control::Resize { cols, rows } => {
                        let size = Size { cols, rows }.check().map_err(|_| POLICY)?;
                        if d.input.is_some() {
                            d.resize = Some((lease.serial, size));
                        }
                    }
                    Control::Ping { id } => return Ok(Some(text(&json!({"type":"pong","id":id})))),
                    Control::Pong { id } => {
                        if self.ping == Some(id) {
                            self.ping = None;
                            self.last_input = now;
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    fn heartbeat(&mut self) -> Outcome<Option<Message>> {
        self.controls = 0;
        if (self.sent > self.ack && self.last_credit.elapsed() >= Duration::from_secs(15))
            || self.last_input.elapsed() >= Duration::from_secs(45)
        {
            return Err(AWAY);
        }
        if self.ping.is_none() && self.last_input.elapsed() >= Duration::from_secs(20) {
            self.nonce += 1;
            self.ping = Some(self.nonce);
            return Ok(Some(text(&json!({"type":"ping","id":self.nonce}))));
        }
        Ok(None)
    }
}

fn text(value: &Value) -> Message {
    Message::text(value.to_string())
}

async fn send(ws: &mut WebSocket, msg: Message) -> Outcome<()> {
    timeout(WRITE_TIMEOUT, ws.send(msg))
        .await
        .map_err(|_| AGAIN)?
        .map_err(|_| AWAY)
}

async fn stream(
    ws: &mut WebSocket,
    lease: &Lease,
    access: &Access,
    store: &Arc<CaptainStore>,
) -> Outcome<()> {
    let mut changed = lease.session.changed.subscribe();
    let mut cursor = Cursor::new();
    let mut timer = interval(Duration::from_secs(1));
    let mut auth = interval(Duration::from_secs(5));
    let mut ready = true;
    let expiry = async {
        if let Some(at) = access.expires {
            tokio::time::sleep_until(at.into()).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(expiry);
    loop {
        // Meta always comes first, and no control can interleave a gap
        // and its reset. Keep waiting if the entire ring is inside an OSC.
        if !cursor.initialized && ready {
            if let Some(meta) = cursor.next(lease)? {
                send(ws, meta).await?;
            } else {
                ready = false;
            }
        }
        let msg = tokio::select! {
            _ = &mut expiry => return Err(POLICY),
            _ = auth.tick() => {
                let store = Arc::clone(store);
                let session = access.session.clone();
                let owner = access.owner.clone();
                let mission = lease.session.mission.clone();
                let valid = tokio::task::spawn_blocking(move || {
                    crate::terminal_api::authenticate(&store, session, String::new()).is_ok_and(|a|
                        a.owner == owner && store.get_mission(&a.principal, &mission)
                            .is_ok_and(|m| m.status != super::MissionStatus::Archived))
                }).await.unwrap_or(false);
                if !valid { return Err(POLICY); }
                None
            },
            _ = timer.tick() => {
                let heartbeat = cursor.heartbeat()?;
                heartbeat.filter(|_| cursor.initialized)
            },
            msg = ws.recv() => {
                let msg = msg.ok_or(AWAY)?.map_err(|_| SIZE)?;
                let response = cursor.input(msg, lease)?;
                ready = true;
                response
            },
            _ = changed.changed() => {
                ready = true;
                None
            },
            () = std::future::ready(()), if ready => {
                let msg = cursor.next(lease)?;
                ready = msg.is_some();
                msg
            }
        };
        if let Some(msg) = msg {
            send(ws, msg).await?;
            if cursor.finished {
                return Ok(());
            }
        }
    }
}

pub(crate) async fn run(mut ws: WebSocket, lease: Lease, access: Access, store: Arc<CaptainStore>) {
    let code = stream(&mut ws, &lease, &access, &store)
        .await
        .err()
        .unwrap_or(NORMAL);
    drop(lease);
    let _ = send(
        &mut ws,
        Message::Close(Some(CloseFrame {
            code,
            reason: "".into(),
        })),
    )
    .await;
}
