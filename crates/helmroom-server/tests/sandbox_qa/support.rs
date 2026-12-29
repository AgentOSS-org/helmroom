//! Helpers shared by the sandbox tests: a profile builder, a recording mock HTTP server and an exec collector.
#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind, SandboxProfile};
use helmroom_server::sandbox::{
    CancelToken, CollectedExec, DriverContext, ExecSpec, SandboxDriver, exec_collect,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// A sandbox profile as the store would return it. `extra` becomes `extra_config_json`.
pub fn profile(kind: SandboxKind, endpoint: &str, extra: &Value) -> SandboxProfile {
    let extra_config_json = if extra.is_null() {
        String::new()
    } else {
        extra.to_string()
    };
    serde_json::from_value(json!({
        "id": "sbx-0123456789abcdef0123456789abcdef",
        "workspace_id": "default",
        "name": format!("{} test", kind.display_name()),
        "kind": kind,
        "has_secret": true,
        "endpoint_url": endpoint,
        "auth_env_var": "",
        "cli_command": "",
        "default_image": "",
        "default_vcpu": null,
        "default_memory_mib": null,
        "default_disk_gib": null,
        "idle_pause_secs": null,
        "ttl_secs": null,
        "topology": "shared_captain",
        "network_isolated": false,
        "callback_url": "",
        "extra_config_json": extra_config_json,
        "enabled": true,
        "is_default": false,
        "capabilities": SandboxCapabilities::for_kind(kind),
        "last_probe_ok": null,
        "last_probe_detail": "",
        "last_probed_at": null,
        "created_at": 1,
        "updated_at": 1
    }))
    .expect("profile fixture")
}

/// What a driver is handed: the profile and its credential.
pub fn ctx(kind: SandboxKind, endpoint: &str, secret: &str, extra: &Value) -> DriverContext {
    DriverContext::new(profile(kind, endpoint, extra), Some(secret.to_string()))
}

/// One request a mock provider received.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The body as JSON; `null` when it is empty or not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path == path
    }
}

/// What a mock provider answers.
#[derive(Debug, Clone)]
pub struct MockReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Pieces of the body, each sent after waiting that many milliseconds.
    pub chunks: Vec<(u64, Vec<u8>)>,
}

impl MockReply {
    pub fn json(status: u16, value: &Value) -> Self {
        Self::bytes(status, "application/json", value.to_string().into_bytes())
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            chunks: Vec::new(),
        }
    }

    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self::chunks(status, content_type, vec![(0, body)])
    }

    /// A streamed body: every piece is flushed on its own after its delay in milliseconds.
    pub fn chunks(status: u16, content_type: &str, chunks: Vec<(u64, Vec<u8>)>) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_string(), content_type.to_string())],
            chunks,
        }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

impl IntoResponse for MockReply {
    fn into_response(self) -> Response {
        let stream = futures_util::stream::unfold(self.chunks.into_iter(), |mut rest| async move {
            let (delay_ms, bytes) = rest.next()?;
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            Some((Ok::<_, Infallible>(Bytes::from(bytes)), rest))
        });
        let mut response = Response::new(Body::from_stream(stream));
        *response.status_mut() = StatusCode::from_u16(self.status).expect("status");
        for (name, value) in self.headers {
            response.headers_mut().insert(
                HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(&value).expect("header value"),
            );
        }
        response
    }
}

/// A provider API on a loopback port that records every request it gets.
#[derive(Debug)]
pub struct MockServer {
    pub url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockServer {
    pub fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().clone()
    }

    /// Every recorded request with this method and exact path, oldest first.
    pub fn calls(&self, method: &str, path: &str) -> Vec<Recorded> {
        self.requests
            .lock()
            .iter()
            .filter(|r| r.is(method, path))
            .cloned()
            .collect()
    }

    /// The only recorded request with this method and path.
    pub fn only(&self, method: &str, path: &str) -> Recorded {
        let mut found = self.calls(method, path);
        assert_eq!(
            found.len(),
            1,
            "expected exactly one {method} {path}, saw: {:?}",
            self.requests
                .lock()
                .iter()
                .map(|r| format!("{} {}", r.method, r.path))
                .collect::<Vec<_>>()
        );
        found.remove(0)
    }

    pub fn clear(&self) {
        self.requests.lock().clear();
    }
}

/// Starts a mock provider whose answers come from an async function.
pub async fn mock_server_async<F, Fut>(handler: F) -> MockServer
where
    F: Fn(Recorded) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = MockReply> + Send + 'static,
{
    let requests: Arc<Mutex<Vec<Recorded>>> = Arc::default();
    let handler = Arc::new(handler);
    let seen = Arc::clone(&requests);
    let app = Router::new()
        .fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let handler = Arc::clone(&handler);
                let seen = Arc::clone(&seen);
                async move {
                    let recorded = Recorded {
                        method: method.to_string(),
                        path: uri.path().to_string(),
                        query: uri.query().unwrap_or("").to_string(),
                        headers,
                        body: body.to_vec(),
                    };
                    seen.lock().push(recorded.clone());
                    handler(recorded).await
                }
            },
        )
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockServer {
        url: format!("http://{addr}"),
        requests,
        task,
    }
}

/// Starts a mock provider whose answers come from a plain function.
pub async fn mock_server<F>(handler: F) -> MockServer
where
    F: Fn(&Recorded) -> MockReply + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    mock_server_async(move |recorded| {
        let handler = Arc::clone(&handler);
        async move { handler(&recorded) }
    })
    .await
}

/// Runs a command through a driver and returns everything it printed.
pub async fn run(
    driver: &dyn SandboxDriver,
    ctx: &DriverContext,
    vm_id: &str,
    spec: &ExecSpec,
) -> CollectedExec {
    exec_collect(
        driver,
        ctx,
        vm_id,
        spec,
        &CancelToken::new(),
        8 * 1024 * 1024,
    )
    .await
    .expect("exec")
}

/// Writes an executable script and returns its path.
#[cfg(unix)]
pub fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
}
