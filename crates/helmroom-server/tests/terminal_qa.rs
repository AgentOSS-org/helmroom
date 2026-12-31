#![forbid(unsafe_code)]

use futures_util::{SinkExt, StreamExt};
use helmroom_core::{
    auth::Principal,
    clock::FixedClock,
    provider::ProviderPlan,
    types::{MissionId, WorkspaceId},
};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use reqwest::{Client, Method, RequestBuilder, Response};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{Error as WsError, Message, client::IntoClientRequest},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Ws = WebSocketStream<TcpStream>;
const PROTOCOL: &str = "helmroom.pty.v1";

struct Fixture {
    state: Arc<AppState>,
    addr: SocketAddr,
    url: String,
    mission: MissionId,
    passphrase: String,
    clock: Arc<FixedClock>,
    client: Client,
    task: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

fn principal() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "local")
}
fn key(n: u64) -> String {
    format!("abcdef12-1234-4567-89ab-{n:012x}")
}
fn payload(id: &MissionId) -> Value {
    json!({"mission_id":id,"target":{"kind":"host","root":"shared"},"cols":108,"rows":24})
}

impl Fixture {
    async fn new() -> Result<Self> {
        Self::configured(RuntimeMode::Live, false, false, true).await
    }
    async fn configured(
        mode: RuntimeMode,
        no_terminal: bool,
        wildcard: bool,
        peer: bool,
    ) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let clock = Arc::new(FixedClock::new(1_800_000_000));
        let store = Arc::new(CaptainStore::open_with_clock(
            dir.path().join("fixture.db"),
            Arc::<FixedClock>::clone(&clock),
        )?);
        let mission = store
            .create_mission(
                &principal(),
                "Terminal",
                "",
                dir.path().to_str().ok_or("bad fixture path")?,
                "main",
                ProviderPlan::Codex,
            )?
            .id;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let url = format!("http://{addr}");
        let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
        let (_, rx) = watch::channel(false);
        let state = Arc::new(AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: if wildcard {
                    SocketAddr::from(([0, 0, 0, 0], addr.port()))
                } else {
                    addr
                },
                data_dir: dir.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                allow_unbootstrapped_loopback: true,
                no_terminal,
            },
            rx,
        )?);
        #[cfg(windows)]
        let _ = state
            .terminals
            .helper
            .set(env!("CARGO_BIN_EXE_helmroomd").into());
        let router = build_router(Arc::clone(&state));
        let task = tokio::spawn(async move {
            if peer {
                let _ = axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await;
            } else {
                let _ = axum::serve(listener, router).await;
            }
        });
        Ok(Self {
            state,
            addr,
            url,
            mission,
            passphrase: format!("pw-{}", uuid::Uuid::new_v4()),
            clock,
            task,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()?,
            _dir: dir,
        })
    }
    fn path(&self, suffix: &str) -> String {
        format!("{}/v1/terminals{suffix}", self.url)
    }
    fn rest(&self, method: Method, suffix: &str) -> RequestBuilder {
        self.client
            .request(method, self.path(suffix))
            .header("X-Helmroom-Protocol", "1")
            .header("X-Helmroom-Terminal", "1")
    }
    fn list(&self) -> RequestBuilder {
        self.rest(
            Method::GET,
            &format!("?mission_id={}", self.mission.as_str()),
        )
    }
    fn post(&self, path: &str, body: &Value) -> RequestBuilder {
        self.rest(Method::POST, path)
            .header("origin", &self.url)
            .json(body)
    }
    fn create(&self, n: u64) -> RequestBuilder {
        self.post("", &payload(&self.mission))
            .header("idempotency-key", key(n))
    }
    async fn start(&self) -> Result<Value> {
        let res = check(self.create(1), 201).await?;
        assert_eq!(res["terminal"]["state"], "running");
        Ok(res["terminal"].clone())
    }
    fn issue(&self, t: &Value, resume: Option<u64>) -> Result<RequestBuilder> {
        Ok(self.post(
            &format!("/{}/ticket", id(t)?),
            &json!({"generation":t["generation"],"resume":resume.map(|n|n.to_string())}),
        ))
    }
    async fn ticket(&self, t: &Value, resume: Option<u64>) -> Result<String> {
        let v = check(self.issue(t, resume)?, 200).await?;
        assert_eq!(v["protocol"], PROTOCOL);
        assert_eq!(v["expires_in_ms"], 10000);
        Ok(v["ticket"].as_str().ok_or("ticket")?.into())
    }
    async fn connect(
        &self,
        t: &Value,
        ticket: &str,
        cookie: Option<&str>,
        origin: &str,
    ) -> Result<std::result::Result<Ws, u16>> {
        let mut request =
            format!("ws://{}/v1/terminals/{}/ws", self.addr, id(t)?).into_client_request()?;
        request.headers_mut().insert("origin", origin.parse()?);
        request.headers_mut().insert(
            "sec-websocket-protocol",
            format!("{PROTOCOL}, ticket.{ticket}").parse()?,
        );
        if let Some(cookie) = cookie {
            request.headers_mut().insert("cookie", cookie.parse()?);
        }
        let socket = TcpStream::connect(self.addr).await?;
        match client_async(request, socket).await {
            Ok((ws, response)) => {
                assert_eq!(response.headers()["sec-websocket-protocol"], PROTOCOL);
                Ok(Ok(ws))
            }
            Err(WsError::Http(response)) => Ok(Err(response.status().as_u16())),
            Err(e) => Err(e.into()),
        }
    }
    async fn attach(&self, t: &Value, resume: Option<u64>) -> Result<(Ws, Value)> {
        let ticket = self.ticket(t, resume).await?;
        let mut ws = self
            .connect(t, &ticket, None, &self.url)
            .await?
            .map_err(|_| "upgrade")?;
        let meta = control(&mut ws, "meta").await?;
        assert_eq!(meta["generation"], t["generation"]);
        Ok((ws, meta))
    }
    fn delete(&self, t: &Value) -> Result<RequestBuilder> {
        Ok(self
            .rest(Method::DELETE, &format!("/{}", id(t)?))
            .header("origin", &self.url))
    }
    async fn wait(&self, field: &str, value: Value) -> Result<Value> {
        timeout(Duration::from_secs(6), async {
            loop {
                let v = check(self.list(), 200).await?;
                if v["terminals"][0][field] == value {
                    return Ok(v["terminals"][0].clone());
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await?
    }
    fn login(&self, name: &str) -> Result<String> {
        let ws = WorkspaceId::default_workspace();
        let raw = self
            .state
            .store
            .verify_login_sync(&ws, "fixture", name, &self.passphrase)?;
        Ok(format!("helmroom_session={raw}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.terminals.begin_shutdown();
        self.task.abort();
    }
}

fn id(t: &Value) -> Result<&str> {
    t["id"].as_str().ok_or_else(|| "missing terminal id".into())
}
async fn check(req: RequestBuilder, status: u16) -> Result<Value> {
    let res = req.send().await?;
    check_response(res, status).await
}
async fn check_response(res: Response, status: u16) -> Result<Value> {
    assert_eq!(res.headers()["cache-control"], "no-store");
    assert_eq!(res.headers()["x-helmroom-protocol"], "1");
    let actual = res.status();
    let bytes = res.bytes().await?;
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
    if status == 204 {
        return Ok(Value::Null);
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    if status == 403 {
        assert_eq!(value["error"]["code"], "E_FORBIDDEN");
    }
    Ok(value)
}
async fn receive(ws: &mut Ws) -> Result<Message> {
    Ok(timeout(Duration::from_secs(8), ws.next())
        .await?
        .ok_or("socket closed")??)
}
async fn control(ws: &mut Ws, kind: &str) -> Result<Value> {
    timeout(Duration::from_secs(10), async {
        loop {
            match receive(ws).await? {
                Message::Text(raw) => {
                    let value: Value = serde_json::from_str(&raw)?;
                    assert_eq!(value["type"], kind);
                    return Ok(value);
                }
                Message::Binary(_) => {}
                _ => return Err("unexpected WS frame".into()),
            }
        }
    })
    .await?
}
async fn send(ws: &mut Ws, value: Value) -> Result {
    ws.send(Message::text(value.to_string())).await?;
    Ok(())
}

#[tokio::test]
async fn strict_guard_precedes_extractors_and_cors() -> Result {
    let f = Fixture::new().await?;
    let v = check(f.list(), 200).await?;
    assert_eq!(v["limits"], json!({"mission":4,"daemon":12}));
    assert_eq!(v["roots"]["shared"]["available"], true);
    assert_eq!(v["roots"]["repo"]["available"], true);
    for (key, value) in [
        ("authorization", "Bearer operator"),
        ("authorization", "Bearer captain"),
        ("authorization", "Bearer worker"),
        ("authorization", "Bearer external"),
        ("authorization", ""),
        ("authorization", "malformed"),
        ("forwarded", "for=127.0.0.1"),
        ("x-forwarded-for", "localhost"),
        ("x-forwarded-proto", "http"),
        ("x-forwarded-host", "localhost"),
        ("via", "test"),
        ("sec-fetch-site", "same-site"),
        ("sec-fetch-site", "cross-site"),
        ("origin", "null"),
        ("origin", "https://localhost"),
        ("host", "127.0.0.1:1"),
        ("host", "foreign.example"),
        ("x-helmroom-protocol", "2"),
        ("x-helmroom-terminal", "0"),
    ] {
        check(f.list().header(key, value), 403).await?;
    }
    check(
        f.client.get(f.path("")).header("X-Helmroom-Protocol", "1"),
        403,
    )
    .await?;
    check(
        f.client.get(f.path("")).header("X-Helmroom-Terminal", "1"),
        403,
    )
    .await?;
    check(f.rest(Method::POST, "").body("{"), 403).await?;
    check(f.rest(Method::DELETE, "/unknown"), 403).await?;
    check(
        f.rest(Method::POST, "/unknown/ticket")
            .header("origin", "http://other")
            .body("{"),
        403,
    )
    .await?;
    check(f.client.get(f.path("/unknown/ws")), 403).await?;
    for suffix in [
        "",
        "/id/ws",
        "/id/ticket",
        "/id/restart",
        "/id",
        "/other/fake",
    ] {
        let res = f
            .rest(Method::OPTIONS, suffix)
            .header("origin", "tauri://localhost")
            .send()
            .await?;
        assert!(!res.headers().contains_key("access-control-allow-origin"));
        check_response(res, 403).await?;
    }
    check(
        f.rest(Method::POST, "")
            .header("origin", &f.url)
            .body(vec![0; 4097]),
        413,
    )
    .await?;
    check(
        f.create(1)
            .header("authorization", "bad")
            .body(vec![0; 4097]),
        403,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn listener_modes_peer_and_console_csp() -> Result {
    for (mode, disabled, wildcard, peer, enabled) in [
        (RuntimeMode::Live, false, false, true, true),
        (RuntimeMode::Live, true, false, true, false),
        (RuntimeMode::SimulatedDemo, false, false, true, false),
        (RuntimeMode::Live, false, true, true, false),
        (RuntimeMode::Live, false, false, false, true),
    ] {
        let f = Fixture::configured(mode, disabled, wildcard, peer).await?;
        let status: Value = f
            .client
            .get(format!("{}/v1/auth/status", f.url))
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(status["terminal_enabled"], enabled);
        check(f.list(), if enabled && peer { 200 } else { 403 }).await?;
        let page = f.client.get(&f.url).send().await?;
        let csp = page.headers()["content-security-policy"].to_str()?;
        assert_eq!(
            csp.contains(&format!("connect-src 'self' ws://{};", f.addr)),
            enabled
        );
        assert_eq!(csp.contains("ws:"), enabled);
        if enabled && peer {
            for name in ["preview.html", "inert.svg"] {
                std::fs::write(
                    f.state.store.shared_workspace_dir(&f.mission).join(name),
                    b"<div/>",
                )?;
                let res = f
                    .client
                    .get(format!(
                        "{}/v1/missions/{}/workspace/raw?path={name}",
                        f.url,
                        f.mission.as_str()
                    ))
                    .send()
                    .await?;
                let csp = res.headers()["content-security-policy"].to_str()?;
                assert!(csp.starts_with("sandbox") && !csp.contains("ws:"));
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn cookie_ownership_logout_and_expiration() -> Result {
    let f = Fixture::new().await?;
    let ws = WorkspaceId::default_workspace();
    for user in ["local", "other"] {
        f.state.store.create_operator(&ws, user, &f.passphrase)?;
    }
    check(f.list(), 401).await?;
    check(f.create(1), 401).await?;
    let a = f.login("local")?;
    let b = f.login("other")?;
    check(
        f.list()
            .header("Cookie", a.replace("helmroom_session", "captain_session")),
        200,
    )
    .await?;
    check(f.list().header("Cookie", &a).bearer_auth("operator"), 403).await?;
    let created = check(f.create(1).header("Cookie", &a), 201).await?;
    let t = &created["terminal"];
    let foreign = check(f.list().header("Cookie", &b), 200).await?;
    assert_eq!(foreign["terminals"], json!([]));
    check(f.issue(t, None)?.header("Cookie", &b), 404).await?;
    check(f.delete(t)?.header("Cookie", &b), 404).await?;
    let issued = check(f.issue(t, None)?.header("Cookie", &a), 200).await?;
    let token = issued["ticket"].as_str().ok_or("ticket")?;
    let second = f.login("local")?;
    assert!(matches!(f.connect(t, token, None, &f.url).await?, Err(401)));
    assert!(matches!(
        f.connect(t, token, Some(&second), &f.url).await?,
        Err(403)
    ));
    let mut socket = f
        .connect(t, token, Some(&a), &f.url)
        .await?
        .map_err(|_| "ws")?;
    control(&mut socket, "meta").await?;
    f.client
        .post(format!("{}/v1/auth/logout", f.url))
        .header("cookie", &a)
        .send()
        .await?
        .error_for_status()?;
    check(f.list().header("Cookie", &a), 401).await?;
    loop {
        if let Message::Close(close) = receive(&mut socket).await? {
            assert!(close.is_some_and(|c| u16::from(c.code) == 1008));
            break;
        }
    }
    f.clock.advance(helmroom_store::SESSION_TTL_SECS + 1);
    check(f.list().header("Cookie", &b), 401).await?;
    f.state.terminals.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn validate_targets_dimensions_and_idempotency() -> Result {
    let f = Fixture::new().await?;
    let mut body = payload(&f.mission);
    check(f.post("", &body), 400).await?;
    check(f.post("", &body).header("idempotency-key", "invalid"), 400).await?;
    for (name, value, code) in [
        ("cols", json!(19), 400),
        ("rows", json!(161), 400),
        ("cwd", json!("/"), 400),
        ("target", json!({"kind":"sandbox"}), 422),
        (
            "target",
            json!({"kind":"host","root":"shared","path":"/"}),
            400,
        ),
        ("target", json!({"kind":"host","root":"elsewhere"}), 400),
        ("mission_id", json!("m-deadbeef"), 404),
    ] {
        let mut bad = body.clone();
        bad[name] = value;
        check(f.post("", &bad).header("idempotency-key", key(1)), code).await?;
    }
    let (a, b) = tokio::try_join!(check(f.create(1), 201), check(f.create(1), 201))?;
    assert_eq!(a, b);
    body["cols"] = json!(25);
    check(f.post("", &body).header("idempotency-key", key(1)), 409).await?;
    let t = &a["terminal"];
    check(
        f.post(
            &format!("/{}/restart", id(t)?),
            &json!({"cols":24,"rows":5}),
        )
        .header("idempotency-key", key(2)),
        409,
    )
    .await?;
    check(
        f.post(
            &format!("/{}/ticket", id(t)?),
            &json!({"generation":"stale","resume":null}),
        ),
        409,
    )
    .await?;
    assert_eq!(
        check(f.list(), 200).await?["terminals"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    f.state.terminals.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn ticket_single_use_race_and_busy() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let raw = f.ticket(&t, None).await?;
    assert!(matches!(
        f.connect(&t, &raw, None, "http://another").await?,
        Err(403)
    ));
    let (a, b) = tokio::try_join!(
        f.connect(&t, &raw, None, &f.url),
        f.connect(&t, &raw, None, &f.url)
    )?;
    let mut ws = match (a, b) {
        (Ok(ws), Err(403 | 409)) | (Err(403 | 409), Ok(ws)) => ws,
        _ => return Err("ticket double spend".into()),
    };
    control(&mut ws, "meta").await?;
    check(f.issue(&t, None)?, 409).await?;
    ws.close(None).await?;
    f.wait("attached", json!(false)).await?;
    assert!(matches!(f.connect(&t, &raw, None, &f.url).await?, Err(403)));
    f.state.terminals.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn tickets_have_monotonic_deadlines() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let raw = f.ticket(&t, None).await?;
    f.clock.advance(-3600);
    sleep(Duration::from_millis(10_020)).await;
    assert!(matches!(f.connect(&t, &raw, None, &f.url).await?, Err(403)));
    f.state.terminals.shutdown().await;
    Ok(())
}

async fn input(ws: &mut Ws, data: &[u8]) -> Result {
    ws.send(Message::binary(data.to_vec())).await?;
    Ok(())
}

#[cfg(unix)]
async fn until(ws: &mut Ws, offset: &mut u64, marker: &str) -> Result<String> {
    timeout(Duration::from_secs(10), async {
        let mut output = Vec::new();
        loop {
            let Message::Binary(frame) = receive(ws).await? else {
                return Err("expected terminal bytes".into());
            };
            assert!((9..=16392).contains(&frame.len()));
            assert_eq!(u64::from_be_bytes(frame[..8].try_into()?), *offset);
            *offset += (frame.len() - 8) as u64;
            output.extend_from_slice(&frame[8..]);
            send(ws, json!({"type":"ack","next":offset.to_string()})).await?;
            let data = String::from_utf8_lossy(&output);
            if data.contains(marker) {
                return Ok(data.into_owned());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn resize_ping_exit_restart_kill_discard() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let (mut ws, meta) = f.attach(&t, None).await?;
    assert_eq!(meta["start"], "0");
    assert_eq!(meta["reset"], true);
    send(&mut ws, json!({"type":"resize","cols":93,"rows":28})).await?;
    let size = control(&mut ws, "resized").await?;
    assert_eq!(size["cols"], 93);
    send(&mut ws, json!({"type":"ping","id":17})).await?;
    assert_eq!(control(&mut ws, "pong").await?["id"], 17);
    input(&mut ws, b"exit 7\r").await?;
    let exit = control(&mut ws, "exit").await?;
    assert_eq!(exit["reason"], "process");
    assert_eq!(exit["code"], 7);
    let exited = f.wait("state", json!("exited")).await?;
    assert_eq!(exited["next"], exit["next"]);
    let path = format!("/{}/restart", id(&t)?);
    let restart = || {
        f.post(&path, &json!({"cols":80,"rows":25}))
            .header("idempotency-key", key(3))
    };
    let v = check(restart(), 201).await?;
    assert_eq!(v, check(restart(), 201).await?);
    assert_eq!(v["terminal"]["id"], t["id"]);
    assert_ne!(v["terminal"]["generation"], t["generation"]);
    assert_eq!(v["terminal"]["initial_cwd"], t["initial_cwd"]);
    check(f.issue(&t, None)?, 409).await?;
    check(f.delete(&t)?, 202).await?;
    let killed = f.wait("state", json!("exited")).await?;
    assert_eq!(killed["exit"]["reason"], "killed");
    check(f.delete(&t)?, 204).await?;
    check(f.delete(&t)?, 404).await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn real_tty_ctrl_c_reconnect_and_utf8() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let (mut ws, _) = f.attach(&t, None).await?;
    let mut offset = 0;
    input(
        &mut ws,
        "test -t 0 && test -t 1 && pwd && printf 'live-%s\\n' '🌐'\r".as_bytes(),
    )
    .await?;
    let out = until(&mut ws, &mut offset, "live-🌐").await?;
    assert!(out.contains(t["initial_cwd"].as_str().ok_or("cwd")?));
    input(&mut ws, b"printf 'job-%s\\n' start; sleep 60\r").await?;
    until(&mut ws, &mut offset, "job-start").await?;
    sleep(Duration::from_millis(100)).await;
    input(&mut ws, b"\x03").await?;
    input(&mut ws, b"printf 'job-%s\\n' interrupted\r").await?;
    until(&mut ws, &mut offset, "job-interrupted").await?;
    ws.close(None).await?;
    f.wait("attached", json!(false)).await?;
    let (mut ws, meta) = f.attach(&t, Some(offset)).await?;
    assert_eq!(meta["start"], offset.to_string());
    assert_eq!(meta["reset"], false);
    input(&mut ws, b"printf 're-%s\\n' connected\r").await?;
    until(&mut ws, &mut offset, "re-connected").await?;
    ws.close(None).await?;
    f.wait("attached", json!(false)).await?;
    let (mut ws, meta) = f.attach(&t, None).await?;
    assert_eq!(meta["reset"], true);
    let mut zero = 0;
    let replay = until(&mut ws, &mut zero, "re-connected").await?;
    assert!(replay.contains("live-🌐"));
    f.state.terminals.shutdown().await;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn stalled_credit_gets_a_gap_then_reset() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let (mut ws, _) = f.attach(&t, None).await?;
    input(&mut ws, b"head -c 1400000 /dev/zero\r").await?;
    let mut sent = 0;
    loop {
        match receive(&mut ws).await? {
            Message::Binary(data) => {
                sent += data.len() - 8;
                assert!(sent <= 128 * 1024);
            }
            Message::Text(msg) => {
                let v: Value = serde_json::from_str(&msg)?;
                assert_eq!(v["type"], "gap");
                break;
            }
            _ => return Err("expected gap".into()),
        }
    }
    let reset = control(&mut ws, "meta").await?;
    assert_eq!(reset["reset"], true);
    assert_eq!(reset["truncated"], true);
    assert_eq!(reset["first"], reset["start"]);
    f.state.terminals.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn concurrent_caps_and_parallel_shutdown() -> Result {
    let f = Fixture::new().await?;
    let mut tasks = tokio::task::JoinSet::new();
    for n in 0..7 {
        let request = f.create(n);
        tasks.spawn(async move { request.send().await.map(|res| res.status().as_u16()) });
    }
    let mut count = 0;
    while let Some(res) = tasks.join_next().await {
        match res?? {
            201 => count += 1,
            429 => {}
            s => panic!("unexpected {s}"),
        }
    }
    assert_eq!(count, 4);
    for n in 0..3 {
        let other = f.state.store.create_mission(
            &principal(),
            &format!("Other {n}"),
            "",
            "",
            "main",
            ProviderPlan::Codex,
        )?;
        let empty = check(
            f.rest(Method::GET, &format!("?mission_id={}", other.id.as_str())),
            200,
        )
        .await?;
        assert_eq!(empty["terminals"], json!([]));
        assert_eq!(
            empty["roots"]["repo"],
            json!({"available":false,"path":null})
        );
        for j in 0..4 {
            check(
                f.post("", &payload(&other.id))
                    .header("idempotency-key", key(20 + 4 * n + j)),
                if n == 2 { 429 } else { 201 },
            )
            .await?;
        }
    }
    timeout(Duration::from_secs(3), f.state.terminals.shutdown()).await?;
    check(f.create(99), 503).await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn mission_cleanup_reaps_the_shell_and_its_jobs() -> Result {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    for archive in [true, false] {
        let f = Fixture::new().await?;
        let t = f.start().await?;
        let (mut ws, _) = f.attach(&t, None).await?;
        input(
            &mut ws,
            b"sleep 60 & echo $$ $! > child_ids; printf 'ready-%s\\n' now\r",
        )
        .await?;
        let mut offset = 0;
        until(&mut ws, &mut offset, "ready-now").await?;
        let ids = std::fs::read_to_string(
            f.state
                .store
                .shared_workspace_dir(&f.mission)
                .join("child_ids"),
        )?;
        if archive {
            f.state
                .supervisor
                .archive_mission_execution(&principal(), &f.mission)
                .await?;
        } else {
            let mission = f.state.store.get_mission(&principal(), &f.mission)?;
            f.state
                .supervisor
                .delete_mission_execution(&principal(), &mission)
                .await?;
        }
        check(f.delete(&t)?, 404).await?;
        for id in ids.split_whitespace() {
            let pid = Pid::from_raw(id.parse()?);
            timeout(Duration::from_secs(3), async {
                while kill(pid, None) != Err(Errno::ESRCH) {
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn invalid_controls_detach_and_ticket_issuance_is_bounded() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    for msg in [
        json!({"type":"resize","cols":15,"rows":24}),
        json!({"type":"ack","next":"18446744073709551615"}),
        json!({"type":"ping","id":3,"extra":true}),
    ] {
        let (mut ws, _) = f.attach(&t, None).await?;
        send(&mut ws, msg).await?;
        loop {
            if let Message::Close(close) = receive(&mut ws).await? {
                assert!(close.is_some_and(|c| u16::from(c.code) == 1008));
                break;
            }
        }
        f.wait("attached", json!(false)).await?;
    }
    for _ in 3..12 {
        f.ticket(&t, None).await?;
    }
    check(f.issue(&t, None)?, 429).await?;
    f.state.terminals.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn repo_root_is_canonical_and_restart_revalidates_it() -> Result {
    let f = Fixture::new().await?;
    let repo = f._dir.path().join("project path β");
    std::fs::create_dir(&repo)?;
    let other = f.state.store.create_mission(
        &principal(),
        "Repo",
        "",
        repo.to_str().ok_or("repo")?,
        "main",
        ProviderPlan::Codex,
    )?;
    let mut body = payload(&other.id);
    body["target"]["root"] = json!("repo");
    let created = check(f.post("", &body).header("idempotency-key", key(7)), 201).await?;
    let t = &created["terminal"];
    assert_eq!(t["initial_cwd"], json!(repo.canonicalize()?));
    let (mut ws, _) = f.attach(t, None).await?;
    check(f.delete(t)?, 202).await?;
    let exit = control(&mut ws, "exit").await?;
    assert_eq!(exit["reason"], "killed");
    std::fs::remove_dir(&repo)?;
    check(
        f.post(
            &format!("/{}/restart", id(t)?),
            &json!({"cols":80,"rows":25}),
        )
        .header("idempotency-key", key(8)),
        422,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn initial_bootstrap_revokes_anonymous_attachments() -> Result {
    let f = Fixture::new().await?;
    let t = f.start().await?;
    let (mut ws, _) = f.attach(&t, None).await?;
    f.client
        .post(format!("{}/v1/auth/bootstrap", f.url))
        .header("x-helmroom-protocol", "1")
        .json(&json!({"handle":"local","password": f.passphrase}))
        .send()
        .await?
        .error_for_status()?;
    check(f.list(), 401).await?;
    loop {
        if let Message::Close(close) = receive(&mut ws).await? {
            assert!(close.is_some_and(|c| u16::from(c.code) == 1008));
            break;
        }
    }
    let op = f.login("local")?;
    check(f.delete(&t)?.header("cookie", op), 404).await?;
    f.state.terminals.shutdown().await;
    Ok(())
}
