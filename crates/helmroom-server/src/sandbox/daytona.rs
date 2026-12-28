//! Driver for Daytona sandboxes: the control API for the life of a sandbox, and each sandbox's toolbox API for commands and files.
// why: the toolbox answers a command only when it ends and merges both output streams into one string, so turns run through the polling exec, whose progress replies are base64 lines that survive the merge

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_endpoint_url,
    validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::{Host, Url};

use super::http_util::{self, MAX_REPLY_BYTES, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT};
use super::polled::{PolledOptions, ShortExec, ShortOutput, run_polled};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecOutcome, ExecSink, ExecSpec,
    ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, is_env_name,
};

/// Two streams of this size, base64 encoded inside a JSON string, stay well under a megabyte per progress check.
const POLL_CHUNK_BYTES: usize = 96 * 1024;
/// How long `snapshot` waits for Daytona to finish capturing the disk.
const SNAPSHOT_WAIT: Duration = Duration::from_secs(180);
/// How many toolbox addresses are remembered before the memory is cleared.
const CACHE_LIMIT: usize = 2_048;
/// The slowest transfer a file call is given time for.
const SLOWEST_BYTES_PER_SEC: u64 = 256 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateSandboxRequest<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<u32>,
    /// GiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<u64>,
    /// GiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<u64>,
    /// Minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_stop_interval: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl_minutes: Option<u64>,
    network_block_all: bool,
    labels: BTreeMap<&'a str, &'a str>,
    public: bool,
}

#[derive(Debug, Serialize)]
struct ForkSandboxRequest<'a> {
    name: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateSnapshotRequest<'a> {
    name: &'a str,
    include_memory: bool,
}

#[derive(Debug, Serialize)]
struct ExecuteRequest<'a> {
    command: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    envs: BTreeMap<&'a str, &'a str>,
    /// Seconds. Daytona stops the command after ten seconds when this is left out.
    timeout: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SandboxRecord {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    cpu: Value,
    /// GiB.
    #[serde(default)]
    memory: Value,
    /// GiB.
    #[serde(default)]
    disk: Value,
    #[serde(default)]
    public: bool,
    #[serde(default)]
    toolbox_proxy_url: Option<String>,
    #[serde(default)]
    error_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ToolboxProxyUrl {
    url: String,
}

#[derive(Debug, Deserialize)]
struct PortPreviewUrl {
    url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecuteResponse {
    #[serde(default)]
    exit_code: i32,
    #[serde(default)]
    result: String,
}

/// What Daytona's sandbox states mean for Helmroom.
fn map_state(raw: &str) -> SandboxState {
    match raw {
        "started" => SandboxState::Running,
        "pausing" | "paused" => SandboxState::Paused,
        "stopping" | "stopped" | "archiving" | "archived" => SandboxState::Stopped,
        "destroying" => SandboxState::Destroying,
        "destroyed" => SandboxState::Destroyed,
        "error" | "build_failed" => SandboxState::Failed,
        // why: creating, starting, resuming, restoring, the snapshot and build states, resizing, forking, snapshotting and `unknown` all end in another state on their own, and so would a state added later; waiting is right for each
        _ => SandboxState::Starting,
    }
}

fn whole(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n > 0)
}

fn unusable(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "The Daytona API may have changed. Update Helmroom, or report this.",
    )
}

fn vm_info(record: &SandboxRecord) -> Result<VmInfo, CaptainError> {
    // why: the id is stored and later put into request paths, so one Helmroom would refuse there is refused here, where the cause is still visible
    let id = validate_sandbox_vm_ref(&record.id)
        .map_err(|_| unusable("Daytona answered with a sandbox id Helmroom cannot use."))?;
    Ok(VmInfo {
        vm_id: id.to_string(),
        name: if record.name.is_empty() {
            id.to_string()
        } else {
            record.name.clone()
        },
        state: map_state(&record.state),
        preview_url: None,
        vcpu: whole(&record.cpu).and_then(|n| u32::try_from(n).ok()),
        memory_mib: whole(&record.memory).map(|gib| gib.saturating_mul(1_024)),
        disk_gib: whole(&record.disk),
    })
}

fn too_large(max_bytes: u64) -> CaptainError {
    CaptainError::new(
        ErrorCode::InvalidInput,
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

fn transfer_timeout(bytes: u64) -> Duration {
    SLOW_REQUEST_TIMEOUT + Duration::from_secs(bytes / SLOWEST_BYTES_PER_SEC)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Checks a toolbox address that Daytona, not the profile, supplied. The error says why it is refused.
fn checked_toolbox_base(endpoint: &Url, raw: &str) -> Result<Url, String> {
    let url = validate_sandbox_endpoint_url(raw).map_err(|err| err.message)?;
    // why: the credential and the agent's files go to this address; only a Daytona that itself runs on this machine may name a loopback one, or a reply could aim Helmroom at local services
    if is_loopback(&url) && !is_loopback(endpoint) {
        return Err("it points at this machine.".to_string());
    }
    Ok(url)
}

fn provider_toolbox_base(ctx: &DriverContext, raw: &str) -> Result<Url, CaptainError> {
    checked_toolbox_base(&http_util::endpoint(ctx)?, raw).map_err(|why| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            ctx.redact(&format!(
                "Daytona answered with a toolbox address Helmroom will not call: {why}"
            )),
            "Check the Daytona endpoint on the sandbox profile, or set toolbox_url in the profile's extra settings.",
        )
    })
}

fn cache_key(ctx: &DriverContext, vm_id: &str) -> String {
    format!(
        "{}\n{vm_id}",
        ctx.profile.effective_endpoint_url().unwrap_or_default()
    )
}

#[derive(Debug, Default)]
struct Remembered {
    /// The toolbox address of each sandbox, by endpoint and sandbox id.
    toolbox: HashMap<String, Url>,
    /// Sandboxes whose toolbox predates the upload call that creates folders.
    legacy_upload: HashSet<String>,
}

/// Talks to the Daytona API and to each sandbox's toolbox with the profile's API key.
#[derive(Debug, Clone)]
pub struct DaytonaDriver {
    http: reqwest::Client,
    remembered: Arc<Mutex<Remembered>>,
}

impl Default for DaytonaDriver {
    fn default() -> Self {
        Self::new()
    }
}

struct DaytonaShell<'a> {
    driver: &'a DaytonaDriver,
    ctx: &'a DriverContext,
    toolbox: Url,
}

impl ShortExec for DaytonaShell<'_> {
    fn run<'a>(
        &'a self,
        script: &'a str,
        env: &'a [(String, String)],
        timeout_secs: u64,
    ) -> DriverFuture<'a, ShortOutput> {
        Box::pin(async move {
            self.driver
                .execute(self.ctx, &self.toolbox, script, env, timeout_secs)
                .await
        })
    }
}

impl DaytonaDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: http_util::build_client(),
            remembered: Arc::default(),
        }
    }

    fn api(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        segments: &[&str],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let url = http_util::join(&http_util::endpoint(ctx)?, segments)?;
        Ok(self
            .http
            .request(method, url)
            .bearer_auth(ctx.require_secret()?))
    }

    fn toolbox_call(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        toolbox: &Url,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let mut url = http_util::join(toolbox, segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(self
            .http
            .request(method, url)
            .bearer_auth(ctx.require_secret()?))
    }

    async fn read(&self, ctx: &DriverContext, vm_id: &str) -> Result<SandboxRecord, CaptainError> {
        let request = self.api(ctx, reqwest::Method::GET, &["sandbox", vm_id])?;
        http_util::json(ctx, "Reading the Daytona sandbox", request, REQUEST_TIMEOUT).await
    }

    /// Sends a call that answers with the sandbox it acted on.
    async fn sandbox_reply(
        &self,
        ctx: &DriverContext,
        what: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<SandboxRecord, CaptainError> {
        http_util::json(ctx, what, request, SLOW_REQUEST_TIMEOUT).await
    }

    fn post(
        &self,
        ctx: &DriverContext,
        segments: &[&str],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        self.api(ctx, reqwest::Method::POST, segments)
    }

    /// Where the sandbox's toolbox listens: the profile's override, else what Daytona reports.
    async fn toolbox(&self, ctx: &DriverContext, vm_id: &str) -> Result<Url, CaptainError> {
        if let Some(base) = http_util::config_url(ctx, "toolbox_url")? {
            return http_util::join(&base, &[vm_id]);
        }
        let key = cache_key(ctx, vm_id);
        let known = self.remembered.lock().toolbox.get(&key).cloned();
        if let Some(url) = known {
            return Ok(url);
        }
        let record = self.read(ctx, vm_id).await?;
        let id = validate_sandbox_vm_ref(&record.id)
            .map_err(|_| unusable("Daytona answered with a sandbox id Helmroom cannot use."))?;
        let raw = match record
            .toolbox_proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            Some(raw) => raw.to_string(),
            None => {
                let request = self.api(
                    ctx,
                    reqwest::Method::GET,
                    &["sandbox", id, "toolbox-proxy-url"],
                )?;
                let reply: ToolboxProxyUrl = http_util::json(
                    ctx,
                    "Finding the Daytona sandbox's toolbox",
                    request,
                    REQUEST_TIMEOUT,
                )
                .await?;
                reply.url
            }
        };
        let url = http_util::join(&provider_toolbox_base(ctx, &raw)?, &[id])?;
        let mut remembered = self.remembered.lock();
        if remembered.toolbox.len() >= CACHE_LIMIT {
            remembered.toolbox.clear();
        }
        remembered.toolbox.insert(key, url.clone());
        Ok(url)
    }

    fn forget(&self, ctx: &DriverContext, vm_id: &str) {
        let key = cache_key(ctx, vm_id);
        let mut remembered = self.remembered.lock();
        remembered.toolbox.remove(&key);
        remembered.legacy_upload.remove(&key);
    }

    async fn execute(
        &self,
        ctx: &DriverContext,
        toolbox: &Url,
        script: &str,
        env: &[(String, String)],
        timeout_secs: u64,
    ) -> Result<ShortOutput, CaptainError> {
        let timeout_secs = timeout_secs.clamp(1, 600);
        let body = ExecuteRequest {
            // why: Daytona hands the command to a shell on its standard input, so a long script fits, and returns both streams as one string, so the script's own error stream is silenced to keep its replies readable
            command: format!("exec 2>/dev/null\n{script}"),
            envs: env
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect(),
            timeout: timeout_secs,
        };
        let what = "Running a command in the Daytona sandbox";
        let request = self
            .toolbox_call(
                ctx,
                reqwest::Method::POST,
                toolbox,
                &["process", "execute"],
                &[],
            )?
            .json(&body);
        let reply = http_util::send(
            ctx,
            what,
            request,
            Duration::from_secs(timeout_secs.saturating_add(20)),
            MAX_REPLY_BYTES,
        )
        .await?;
        // why: Daytona answers 408 when it stopped the command at its time limit
        if reply.status == reqwest::StatusCode::REQUEST_TIMEOUT {
            return Ok(ShortOutput {
                exit_code: 124,
                ..ShortOutput::default()
            });
        }
        let reply = http_util::expect_success(ctx, what, reply)?;
        let done: ExecuteResponse = http_util::parse_json(ctx, what, &reply.body)?;
        Ok(ShortOutput {
            exit_code: done.exit_code,
            stdout: done.result.into_bytes(),
            stderr: Vec::new(),
        })
    }

    async fn upload_legacy(
        &self,
        ctx: &DriverContext,
        toolbox: &Url,
        guest_path: &str,
        file_name: &str,
        content: &[u8],
    ) -> Result<(), CaptainError> {
        let parent = guest_path.rsplit_once('/').map_or("", |(parent, _)| parent);
        if !parent.is_empty() {
            let request = self.toolbox_call(
                ctx,
                reqwest::Method::POST,
                toolbox,
                &["files", "folder"],
                &[("path", parent), ("mode", "755")],
            )?;
            http_util::ok(
                ctx,
                "Creating a folder in the Daytona sandbox",
                request,
                REQUEST_TIMEOUT,
            )
            .await?;
        }
        let (content_type, body) = http_util::multipart_file("file", file_name, content)?;
        let request = self
            .toolbox_call(
                ctx,
                reqwest::Method::POST,
                toolbox,
                &["files", "upload"],
                &[("path", guest_path)],
            )?
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        http_util::ok(
            ctx,
            "Writing a file in the Daytona sandbox",
            request,
            transfer_timeout(content.len() as u64),
        )
        .await
    }
}

impl SandboxDriver for DaytonaDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::Daytona
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let checked = match self.api(ctx, reqwest::Method::GET, &["api-keys", "current"]) {
                Ok(request) => {
                    http_util::ok(
                        ctx,
                        "Checking the Daytona credential",
                        request,
                        Duration::from_secs(15),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            Ok(match checked {
                Ok(()) => ProbeReport::ok("Daytona is reachable and accepted the API key."),
                Err(err) => ProbeReport::failed(err.message),
            })
        })
    }

    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let body = CreateSandboxRequest {
                name: validate_sandbox_vm_ref(&spec.name)?,
                snapshot: spec
                    .image
                    .as_deref()
                    .map(str::trim)
                    .filter(|image| !image.is_empty()),
                cpu: spec.vcpu,
                memory: spec.memory_mib.map(|mib| mib.div_ceil(1_024).max(1)),
                disk: spec.disk_gib,
                auto_stop_interval: spec.idle_pause_secs.map(|secs| secs.div_ceil(60)),
                ttl_minutes: spec
                    .ttl_secs
                    .filter(|secs| *secs > 0)
                    .map(|secs| secs.div_ceil(60)),
                network_block_all: spec.network_isolated,
                labels: spec
                    .labels
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str()))
                    .collect(),
                public: false,
            };
            let request = self.post(ctx, &["sandbox"])?.json(&body);
            let record = self
                .sandbox_reply(ctx, "Creating a Daytona sandbox", request)
                .await?;
            vm_info(&record)
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            vm_info(&self.read(ctx, vm_id).await?)
        })
    }

    fn exec_stream<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a ExecSpec,
        sink: &'a ExecSink,
        cancel: &'a CancelToken,
    ) -> DriverFuture<'a, ExecOutcome> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            if let Some(cwd) = spec.cwd.as_deref() {
                validate_guest_path(cwd)?;
            }
            if spec.env.iter().any(|(key, _)| !is_env_name(key)) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "A sandbox environment variable has a name a shell would not accept.",
                    "Use letters, digits and underscores, not starting with a digit.",
                ));
            }
            let shell = DaytonaShell {
                driver: self,
                ctx,
                toolbox: self.toolbox(ctx, vm_id).await?,
            };
            let options = PolledOptions {
                chunk_bytes: POLL_CHUNK_BYTES,
                ..PolledOptions::default()
            };
            run_polled(&shell, spec, sink, cancel, options).await
        })
    }

    fn upload<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        content: &'a [u8],
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let toolbox = self.toolbox(ctx, vm_id).await?;
            let file_name = guest_path
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or("file");
            let key = cache_key(ctx, vm_id);
            let legacy = self.remembered.lock().legacy_upload.contains(&key);
            if !legacy {
                let what = "Writing a file in the Daytona sandbox";
                let (content_type, body) = http_util::multipart_file("file", file_name, content)?;
                let request = self
                    .toolbox_call(
                        ctx,
                        reqwest::Method::POST,
                        &toolbox,
                        &["files", "upload-v2"],
                        &[("path", guest_path)],
                    )?
                    .header(reqwest::header::CONTENT_TYPE, content_type)
                    .body(body);
                let reply = http_util::send(
                    ctx,
                    what,
                    request,
                    transfer_timeout(content.len() as u64),
                    MAX_REPLY_BYTES,
                )
                .await?;
                if !matches!(reply.status.as_u16(), 404 | 405) {
                    return http_util::expect_success(ctx, what, reply).map(|_| ());
                }
                // why: older toolboxes have only the first upload call, which does not create the folders above the file
                let mut remembered = self.remembered.lock();
                if remembered.legacy_upload.len() >= CACHE_LIMIT {
                    remembered.legacy_upload.clear();
                }
                remembered.legacy_upload.insert(key);
            }
            self.upload_legacy(ctx, &toolbox, guest_path, file_name, content)
                .await
        })
    }

    fn download<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        max_bytes: u64,
    ) -> DriverFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let toolbox = self.toolbox(ctx, vm_id).await?;
            let what = "Reading a file from the Daytona sandbox";
            let request = self.toolbox_call(
                ctx,
                reqwest::Method::GET,
                &toolbox,
                &["files", "download"],
                &[("path", guest_path)],
            )?;
            let work = async {
                let mut response = http_util::open_stream(ctx, what, request).await?;
                if response.content_length().is_some_and(|len| len > max_bytes) {
                    return Err(too_large(max_bytes));
                }
                let mut content = Vec::new();
                while let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? {
                    if (content.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
                        return Err(too_large(max_bytes));
                    }
                    content.extend_from_slice(&chunk);
                }
                Ok(content)
            };
            let limit = transfer_timeout(max_bytes.min(1 << 32));
            match tokio::time::timeout(limit, work).await {
                Ok(result) => result,
                Err(_) => Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    format!(
                        "{what} failed: it took longer than {} seconds.",
                        limit.as_secs()
                    ),
                    "Try again; if it keeps failing, check the provider's status.",
                )),
            }
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let request = self.api(ctx, reqwest::Method::DELETE, &["sandbox", vm_id])?;
            let what = "Destroying the Daytona sandbox";
            let reply =
                http_util::send(ctx, what, request, SLOW_REQUEST_TIMEOUT, MAX_REPLY_BYTES).await?;
            self.forget(ctx, vm_id);
            // why: a sandbox that is already gone is what destroy was asked to achieve
            if reply.status == reqwest::StatusCode::NOT_FOUND {
                return Ok(());
            }
            http_util::expect_success(ctx, what, reply).map(|_| ())
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let what = "Pausing the Daytona sandbox";
            let request = self.api(ctx, reqwest::Method::POST, &["sandbox", vm_id, "pause"])?;
            let reply =
                http_util::send(ctx, what, request, SLOW_REQUEST_TIMEOUT, MAX_REPLY_BYTES).await?;
            if matches!(reply.status.as_u16(), 400 | 404 | 405 | 501) {
                // why: only some Daytona sandbox classes can be paused with their memory; the others are stopped, which keeps the disk and is undone by the same start call
                let request = self.post(ctx, &["sandbox", vm_id, "stop"])?;
                let record = self
                    .sandbox_reply(ctx, "Stopping the Daytona sandbox", request)
                    .await?;
                return vm_info(&record);
            }
            let reply = http_util::expect_success(ctx, what, reply)?;
            vm_info(&http_util::parse_json(ctx, what, &reply.body)?)
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let now = vm_info(&self.read(ctx, vm_id).await?)?;
            // why: Daytona refuses to start a sandbox that already runs or is on its way up
            if matches!(now.state, SandboxState::Running | SandboxState::Starting) {
                return Ok(now);
            }
            let request = self.post(ctx, &["sandbox", vm_id, "start"])?;
            let record = self
                .sandbox_reply(ctx, "Starting the Daytona sandbox", request)
                .await?;
            vm_info(&record)
        })
    }

    fn fork<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let body = ForkSandboxRequest {
                name: validate_sandbox_vm_ref(&spec.name)?,
            };
            let request = self.post(ctx, &["sandbox", vm_id, "fork"])?.json(&body);
            let record = self
                .sandbox_reply(ctx, "Forking the Daytona sandbox", request)
                .await?;
            vm_info(&record)
        })
    }

    fn snapshot<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        name: &'a str,
    ) -> DriverFuture<'a, SnapshotInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let name = validate_sandbox_vm_ref(name)?;
            let body = CreateSnapshotRequest {
                name,
                include_memory: false,
            };
            let request = self.post(ctx, &["sandbox", vm_id, "snapshot"])?.json(&body);
            let mut record = self
                .sandbox_reply(ctx, "Snapshotting the Daytona sandbox", request)
                .await?;
            // why: Daytona answers at once and captures the disk afterwards; the snapshot can be used once the sandbox has left `snapshotting`. A very large disk may take longer than this wait, and the capture then finishes on its own.
            let started = Instant::now();
            let mut pause = Duration::from_millis(300);
            while record.state == "snapshotting" && started.elapsed() < SNAPSHOT_WAIT {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(3));
                record = self.read(ctx, vm_id).await?;
            }
            if map_state(&record.state) == SandboxState::Failed {
                return Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    ctx.redact(&format!(
                        "Snapshotting the Daytona sandbox failed: {}",
                        record
                            .error_reason
                            .as_deref()
                            .filter(|reason| !reason.trim().is_empty())
                            .unwrap_or("the sandbox ended in an error state.")
                            .chars()
                            .take(300)
                            .collect::<String>()
                    )),
                    "Check the sandbox in the Daytona dashboard.",
                ));
            }
            // why: Daytona names a sandbox snapshot by the name it was given, and a new sandbox is created from it by that name
            Ok(SnapshotInfo {
                snapshot_id: name.to_string(),
                name: name.to_string(),
            })
        })
    }

    fn expose_port<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        port: u16,
        public: bool,
    ) -> DriverFuture<'a, ExposedPort> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            if port == 0 {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Port 0 cannot be exposed.",
                    "Pass the port the program in the sandbox listens on.",
                ));
            }
            // why: Daytona opens previews per sandbox, not per port, so a public port makes every preview of this sandbox public; a private request never closes what was opened before, and the reply says what is true
            let record = if public {
                let request = self.post(ctx, &["sandbox", vm_id, "public", "true"])?;
                self.sandbox_reply(ctx, "Making the Daytona sandbox's previews public", request)
                    .await?
            } else {
                self.read(ctx, vm_id).await?
            };
            let what = "Exposing a port of the Daytona sandbox";
            let request = self.api(
                ctx,
                reqwest::Method::GET,
                &["sandbox", vm_id, "ports", &port.to_string(), "preview-url"],
            )?;
            // why: the reply also carries a preview token; it is a credential and is dropped here
            let preview: PortPreviewUrl =
                http_util::json(ctx, what, request, REQUEST_TIMEOUT).await?;
            let url = Url::parse(preview.url.trim())
                .ok()
                .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
                .ok_or_else(|| {
                    unusable("Daytona answered with a preview address that is not a web address.")
                })?;
            Ok(ExposedPort {
                port,
                url: url.to_string(),
                public: record.public,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toolbox_address_from_the_provider_is_held_to_the_endpoint_rules() {
        let cloud = Url::parse("https://app.daytona.io/api").expect("endpoint");
        let local = Url::parse("http://127.0.0.1:3000/api").expect("endpoint");
        assert_eq!(
            checked_toolbox_base(&cloud, "https://proxy.app.daytona.io/toolbox")
                .expect("allowed")
                .as_str(),
            "https://proxy.app.daytona.io/toolbox"
        );
        for refused in [
            "http://127.0.0.1:9/toolbox",
            "https://127.0.0.1/toolbox",
            "https://localhost:8443/toolbox",
            "https://[::1]/toolbox",
            "http://169.254.169.254/",
            "https://169.254.169.254/",
            "http://proxy.app.daytona.io/toolbox",
            "https://user:pw@proxy.app.daytona.io/toolbox",
            "https://proxy.app.daytona.io/toolbox?x=1",
            "file:///etc/passwd",
            "",
        ] {
            assert!(
                checked_toolbox_base(&cloud, refused).is_err(),
                "{refused} must not be called on a remote Daytona's word"
            );
        }
        // why: a Daytona on this machine has its toolbox proxy on this machine too
        assert!(checked_toolbox_base(&local, "http://127.0.0.1:4000/toolbox").is_ok());
        assert!(checked_toolbox_base(&local, "http://169.254.169.254/").is_err());
    }

    #[test]
    fn states_daytona_may_add_later_are_waited_on_not_failed() {
        assert_eq!(map_state("started"), SandboxState::Running);
        assert_eq!(map_state("some_new_state"), SandboxState::Starting);
        assert_eq!(map_state(""), SandboxState::Starting);
        assert_eq!(map_state("build_failed"), SandboxState::Failed);
    }
}
