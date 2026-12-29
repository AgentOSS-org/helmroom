//! Driver for Rackbay, our own MicroVM host, over its `/v1` HTTP API.
// why: the request and reply shapes below repeat `rackbay-proto` field for field, so a Rackbay daemon reads them without a translation layer

use std::time::Duration;

use base64::Engine as _;
use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use serde::{Deserialize, Serialize};

use super::http_util::{self, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT};
use super::polled::{PolledOptions, ShortExec, ShortOutput, run_polled};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecOutcome, ExecSink, ExecSpec,
    ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, sh_quote,
};

/// Header every Rackbay request carries; a daemon that speaks another version answers 400.
pub const RACKBAY_PROTOCOL_HEADER: &str = "x-rackbay-protocol";
pub const RACKBAY_PROTOCOL_VERSION: &str = "1";

/// Rackbay moves at most 4 MiB per file call; larger files go in parts of this size.
const PART_BYTES: usize = 3 * 1024 * 1024;
/// The most output Rackbay returns from one command.
const EXEC_MAX_OUTPUT_BYTES: usize = 65_536;
/// Two streams of this size, base64 encoded, fit in one command's output.
const POLL_CHUNK_BYTES: usize = 20_000;
const DEFAULT_VCPU: u32 = 2;
const DEFAULT_RAM_MIB: u64 = 2_048;
const DEFAULT_DISK_GIB: u64 = 10;

#[derive(Debug, Serialize)]
struct CreateVmRequest<'a> {
    name: Option<&'a str>,
    image: Option<&'a str>,
    snapshot_id: Option<&'a str>,
    cpu: String,
    ram_mib: u64,
    disk_mib: u64,
    egress: Option<&'a str>,
    ttl_secs: Option<u64>,
    idle_pause_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct PauseVmRequest {
    memory: bool,
}

#[derive(Debug, Serialize)]
struct ResumeVmRequest {
    cpu: Option<String>,
    ram_mib: Option<u64>,
    ttl_secs: Option<u64>,
    idle_pause_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct ForkVmRequest<'a> {
    name: Option<&'a str>,
    memory: bool,
    cpu: Option<String>,
    ram_mib: Option<u64>,
    disk_mib: Option<u64>,
    egress: Option<&'a str>,
    ttl_secs: Option<u64>,
    idle_pause_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct RestoreVmRequest<'a> {
    snapshot_id: &'a str,
    memory: Option<bool>,
}

#[derive(Debug, Serialize)]
struct CreateSnapshotRequest<'a> {
    name: Option<&'a str>,
    include_memory: bool,
}

#[derive(Debug, Serialize)]
struct ExposePortRequest {
    guest_port: u16,
    public: bool,
}

#[derive(Debug, Serialize)]
struct ExecRequest<'a> {
    cmd: Vec<&'a str>,
    cwd: Option<&'a str>,
    env: &'a [(String, String)],
    timeout_secs: Option<u64>,
    max_output_bytes: Option<usize>,
}

#[derive(Debug, Serialize)]
struct FileOpRequest<'a> {
    op: &'a str,
    path: &'a str,
    content_b64: Option<String>,
    max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct VmRecord {
    id: String,
    name: String,
    state: String,
    #[serde(default)]
    vcpu_millis: u32,
    #[serde(default)]
    ram_mib: u64,
    #[serde(default)]
    disk_mib: u64,
}

#[derive(Debug, Deserialize)]
struct ExecResponse {
    exit_code: i32,
    #[serde(default)]
    timed_out: bool,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
}

#[derive(Debug, Deserialize)]
struct FileOpResponse {
    #[serde(default)]
    content_b64: Option<String>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Debug, Deserialize)]
struct SnapshotRecord {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct ExposedPortCreatedResponse {
    #[serde(default)]
    preview_token: Option<String>,
    preview_url_path: String,
}

#[derive(Debug, Deserialize)]
struct HealthResponse {
    #[serde(default)]
    version: String,
    #[serde(default)]
    protocol_version: u32,
}

fn map_state(raw: &str) -> SandboxState {
    match raw {
        "reserving" | "booting" | "reseeding" | "resuming" => SandboxState::Starting,
        "running" | "snapshotting" => SandboxState::Running,
        "pausing" | "paused" => SandboxState::Paused,
        "stopping" | "stopped" => SandboxState::Stopped,
        "destroying" => SandboxState::Destroying,
        "destroyed" => SandboxState::Destroyed,
        _ => SandboxState::Failed,
    }
}

fn vm_info(record: VmRecord) -> VmInfo {
    VmInfo {
        state: map_state(&record.state),
        vcpu: (record.vcpu_millis > 0).then(|| record.vcpu_millis.div_ceil(1_000)),
        memory_mib: (record.ram_mib > 0).then_some(record.ram_mib),
        disk_gib: (record.disk_mib > 0).then(|| record.disk_mib.div_ceil(1_024)),
        vm_id: record.id,
        name: record.name,
        preview_url: None,
    }
}

fn cpu_spec(ctx: &DriverContext, vcpu: Option<u32>) -> String {
    // why: `cpu` in the profile's extra settings picks a dedicated-core class, which the plain vCPU count cannot say
    ctx.profile
        .extra_config_str("cpu")
        .filter(|raw| !raw.trim().is_empty())
        .unwrap_or_else(|| format!("shared:{}", vcpu.unwrap_or(DEFAULT_VCPU).clamp(1, 64)))
}

fn egress(isolated: bool) -> &'static str {
    if isolated { "none" } else { "internet" }
}

fn part_dir(prefix: &str) -> Result<String, CaptainError> {
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(format!("/tmp/.helmroom-{prefix}-{}", hex::encode(nonce)))
}

/// Talks to one Rackbay daemon per profile, with the profile's bearer token.
#[derive(Debug, Clone)]
pub struct RackbayDriver {
    http: reqwest::Client,
}

impl Default for RackbayDriver {
    fn default() -> Self {
        Self::new()
    }
}

struct RackbayShell<'a> {
    driver: &'a RackbayDriver,
    ctx: &'a DriverContext,
    vm_id: &'a str,
}

impl ShortExec for RackbayShell<'_> {
    fn run<'a>(
        &'a self,
        script: &'a str,
        env: &'a [(String, String)],
        timeout_secs: u64,
    ) -> DriverFuture<'a, ShortOutput> {
        Box::pin(async move {
            let reply = self
                .driver
                .exec_once(
                    self.ctx,
                    self.vm_id,
                    &["sh", "-c", script],
                    env,
                    timeout_secs,
                )
                .await?;
            Ok(ShortOutput {
                exit_code: if reply.timed_out {
                    124
                } else {
                    reply.exit_code
                },
                stdout: reply.stdout.into_bytes(),
                stderr: reply.stderr.into_bytes(),
            })
        })
    }
}

impl RackbayDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: http_util::build_client(),
        }
    }

    fn request(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        segments: &[&str],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let url = http_util::join(&http_util::endpoint(ctx)?, segments)?;
        Ok(self
            .http
            .request(method, url)
            .header(RACKBAY_PROTOCOL_HEADER, RACKBAY_PROTOCOL_VERSION)
            .bearer_auth(ctx.require_secret()?))
    }

    async fn exec_once(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        cmd: &[&str],
        env: &[(String, String)],
        timeout_secs: u64,
    ) -> Result<ExecResponse, CaptainError> {
        let body = ExecRequest {
            cmd: cmd.to_vec(),
            cwd: None,
            env,
            timeout_secs: Some(timeout_secs.clamp(1, 600)),
            max_output_bytes: Some(EXEC_MAX_OUTPUT_BYTES),
        };
        let request = self
            .request(ctx, reqwest::Method::POST, &["v1", "vms", vm_id, "exec"])?
            .json(&body);
        http_util::json(
            ctx,
            "Running a command in the Rackbay VM",
            request,
            Duration::from_secs(timeout_secs.saturating_add(20)),
        )
        .await
    }

    async fn shell_ok(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        script: &str,
        what: &str,
    ) -> Result<String, CaptainError> {
        let reply = self
            .exec_once(ctx, vm_id, &["sh", "-c", script], &[], 120)
            .await?;
        if reply.exit_code != 0 || reply.timed_out {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                ctx.redact(&format!(
                    "{what} failed inside the Rackbay VM (exit code {}): {}",
                    reply.exit_code,
                    reply.stderr.chars().take(200).collect::<String>()
                )),
                "Check that the VM has free disk space and a POSIX shell.",
            ));
        }
        Ok(reply.stdout)
    }

    async fn file_op(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        what: &str,
        body: &FileOpRequest<'_>,
    ) -> Result<FileOpResponse, CaptainError> {
        let request = self
            .request(ctx, reqwest::Method::POST, &["v1", "vms", vm_id, "files"])?
            .json(body);
        http_util::json(ctx, what, request, SLOW_REQUEST_TIMEOUT).await
    }

    async fn write_file(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        path: &str,
        content: &[u8],
    ) -> Result<(), CaptainError> {
        let body = FileOpRequest {
            op: "write",
            path,
            content_b64: Some(base64::engine::general_purpose::STANDARD.encode(content)),
            max_bytes: None,
        };
        self.file_op(ctx, vm_id, "Writing a file in the Rackbay VM", &body)
            .await
            .map(|_| ())
    }

    async fn read_file(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        path: &str,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, bool), CaptainError> {
        let body = FileOpRequest {
            op: "read",
            path,
            content_b64: None,
            max_bytes: Some(max_bytes),
        };
        let reply = self
            .file_op(ctx, vm_id, "Reading a file from the Rackbay VM", &body)
            .await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(reply.content_b64.unwrap_or_default())
            .map_err(|_| {
                CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    "Rackbay sent file content that is not valid base64.",
                    "Update Helmroom or Rackbay so both speak the same protocol.",
                )
            })?;
        Ok((bytes, reply.truncated))
    }

    async fn post_vm(
        &self,
        ctx: &DriverContext,
        what: &str,
        segments: &[&str],
        body: &(impl Serialize + Sync),
    ) -> Result<VmInfo, CaptainError> {
        let request = self
            .request(ctx, reqwest::Method::POST, segments)?
            .json(body);
        let record: VmRecord = http_util::json(ctx, what, request, SLOW_REQUEST_TIMEOUT).await?;
        Ok(vm_info(record))
    }
}

fn too_large(max_bytes: u64) -> CaptainError {
    CaptainError::new(
        ErrorCode::InvalidInput,
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

impl SandboxDriver for RackbayDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::Rackbay
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let health = match http_util::endpoint(ctx)
                .and_then(|base| http_util::join(&base, &["healthz"]))
            {
                Ok(url) => {
                    http_util::json::<HealthResponse>(
                        ctx,
                        "Checking the Rackbay daemon",
                        self.http
                            .get(url)
                            .header(RACKBAY_PROTOCOL_HEADER, RACKBAY_PROTOCOL_VERSION),
                        Duration::from_secs(15),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            let health = match health {
                Ok(health) => health,
                Err(err) => return Ok(ProbeReport::failed(err.message)),
            };
            if health.protocol_version != 0
                && health.protocol_version.to_string() != RACKBAY_PROTOCOL_VERSION
            {
                return Ok(ProbeReport {
                    version: Some(health.version),
                    ..ProbeReport::failed(format!(
                        "Rackbay speaks protocol {} but Helmroom speaks {RACKBAY_PROTOCOL_VERSION}.",
                        health.protocol_version
                    ))
                });
            }
            let authorized = match self.request(ctx, reqwest::Method::GET, &["v1", "capacity"]) {
                Ok(request) => {
                    http_util::ok(
                        ctx,
                        "Checking the Rackbay credential",
                        request,
                        Duration::from_secs(15),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            let version = (!health.version.is_empty()).then_some(health.version);
            Ok(match authorized {
                Ok(()) => ProbeReport {
                    version,
                    ..ProbeReport::ok("Rackbay is reachable and accepted the credential.")
                },
                Err(err) => ProbeReport {
                    version,
                    ..ProbeReport::failed(err.message)
                },
            })
        })
    }

    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let body = CreateVmRequest {
                name: Some(spec.name.as_str()),
                image: spec.image.as_deref().filter(|image| !image.is_empty()),
                snapshot_id: None,
                cpu: cpu_spec(ctx, spec.vcpu),
                ram_mib: spec.memory_mib.unwrap_or(DEFAULT_RAM_MIB),
                disk_mib: spec
                    .disk_gib
                    .unwrap_or(DEFAULT_DISK_GIB)
                    .saturating_mul(1_024),
                egress: Some(egress(spec.network_isolated)),
                ttl_secs: spec.ttl_secs,
                idle_pause_secs: spec.idle_pause_secs,
            };
            self.post_vm(ctx, "Creating a Rackbay VM", &["v1", "vms"], &body)
                .await
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let request = self.request(ctx, reqwest::Method::GET, &["v1", "vms", vm_id])?;
            let record: VmRecord =
                http_util::json(ctx, "Reading the Rackbay VM", request, REQUEST_TIMEOUT).await?;
            Ok(vm_info(record))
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
            let shell = RackbayShell {
                driver: self,
                ctx,
                vm_id,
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
            if content.len() <= PART_BYTES {
                return self.write_file(ctx, vm_id, guest_path, content).await;
            }
            let dir = part_dir("up")?;
            let mut parts = Vec::new();
            for (index, part) in content.chunks(PART_BYTES).enumerate() {
                let path = format!("{dir}/{index:06}");
                self.write_file(ctx, vm_id, &path, part).await?;
                parts.push(path);
            }
            let script = format!(
                "set -e; mkdir -p \"$(dirname {target})\"; cat {parts} > {target}.helmroom-tmp; mv {target}.helmroom-tmp {target}; rm -rf {dir}",
                target = sh_quote(guest_path),
                parts = parts.join(" "),
            );
            self.shell_ok(ctx, vm_id, &script, "Joining an uploaded file")
                .await
                .map(|_| ())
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
            let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
            let (bytes, truncated) = self
                .read_file(ctx, vm_id, guest_path, limit.min(PART_BYTES))
                .await?;
            if !truncated {
                return Ok(bytes);
            }
            if limit <= PART_BYTES {
                return Err(too_large(max_bytes));
            }
            let size: u64 = self
                .shell_ok(
                    ctx,
                    vm_id,
                    &format!("wc -c < {}", sh_quote(guest_path)),
                    "Measuring a file",
                )
                .await?
                .trim()
                .parse()
                .unwrap_or(u64::MAX);
            if size > max_bytes {
                return Err(too_large(max_bytes));
            }
            let dir = part_dir("dl")?;
            let listing = self
                .shell_ok(
                    ctx,
                    vm_id,
                    &format!(
                        "set -e; mkdir -p {dir}; split -b {PART_BYTES} -a 6 {} {dir}/p; ls {dir}",
                        sh_quote(guest_path)
                    ),
                    "Splitting a file for download",
                )
                .await?;
            let mut content = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
            let mut result = Ok(());
            for name in listing.lines().map(str::trim).filter(|n| !n.is_empty()) {
                // why: the names come from the guest, so only the ones `split` writes are read
                if !name.starts_with('p') || !name.bytes().all(|b| b.is_ascii_lowercase()) {
                    continue;
                }
                match self
                    .read_file(ctx, vm_id, &format!("{dir}/{name}"), PART_BYTES)
                    .await
                {
                    Ok((part, _)) => content.extend_from_slice(&part),
                    Err(err) => {
                        result = Err(err);
                        break;
                    }
                }
                if content.len() as u64 > max_bytes {
                    result = Err(too_large(max_bytes));
                    break;
                }
            }
            let _ = self
                .shell_ok(ctx, vm_id, &format!("rm -rf {dir}"), "Cleaning up")
                .await;
            result.map(|()| content)
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let request = self.request(ctx, reqwest::Method::DELETE, &["v1", "vms", vm_id])?;
            let what = "Destroying the Rackbay VM";
            let reply = http_util::send(
                ctx,
                what,
                request,
                SLOW_REQUEST_TIMEOUT,
                http_util::MAX_REPLY_BYTES,
            )
            .await?;
            // why: a VM that is already gone is what destroy was asked to achieve
            if reply.status == reqwest::StatusCode::NOT_FOUND {
                return Ok(());
            }
            http_util::expect_success(ctx, what, reply).map(|_| ())
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.post_vm(
                ctx,
                "Pausing the Rackbay VM",
                &["v1", "vms", vm_id, "pause"],
                &PauseVmRequest { memory: true },
            )
            .await
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let body = ResumeVmRequest {
                cpu: None,
                ram_mib: None,
                ttl_secs: None,
                idle_pause_secs: None,
            };
            self.post_vm(
                ctx,
                "Resuming the Rackbay VM",
                &["v1", "vms", vm_id, "resume"],
                &body,
            )
            .await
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
            let body = ForkVmRequest {
                name: Some(spec.name.as_str()),
                memory: true,
                cpu: None,
                ram_mib: None,
                disk_mib: None,
                egress: Some(egress(spec.network_isolated)),
                ttl_secs: spec.ttl_secs,
                idle_pause_secs: spec.idle_pause_secs,
            };
            self.post_vm(
                ctx,
                "Forking the Rackbay VM",
                &["v1", "vms", vm_id, "fork"],
                &body,
            )
            .await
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
            let body = CreateSnapshotRequest {
                name: Some(validate_sandbox_vm_ref(name)?),
                include_memory: false,
            };
            let request = self
                .request(
                    ctx,
                    reqwest::Method::POST,
                    &["v1", "vms", vm_id, "snapshots"],
                )?
                .json(&body);
            let record: SnapshotRecord = http_util::json(
                ctx,
                "Snapshotting the Rackbay VM",
                request,
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
            Ok(SnapshotInfo {
                name: if record.name.is_empty() {
                    name.to_string()
                } else {
                    record.name
                },
                snapshot_id: record.id,
            })
        })
    }

    fn restore<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        snapshot_id: &'a str,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let body = RestoreVmRequest {
                snapshot_id: validate_sandbox_vm_ref(snapshot_id)?,
                memory: None,
            };
            self.post_vm(
                ctx,
                "Restoring the Rackbay VM",
                &["v1", "vms", vm_id, "restore"],
                &body,
            )
            .await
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
            let body = ExposePortRequest {
                guest_port: port,
                public,
            };
            let request = self
                .request(ctx, reqwest::Method::POST, &["v1", "vms", vm_id, "ports"])?
                .json(&body);
            let created: ExposedPortCreatedResponse = http_util::json(
                ctx,
                "Exposing a port of the Rackbay VM",
                request,
                REQUEST_TIMEOUT,
            )
            .await?;
            let base = http_util::endpoint(ctx)?;
            let url = base
                .join(&created.preview_url_path)
                .ok()
                // why: the preview address is shown to people, so a daemon cannot make it point at another host
                .filter(|url| url.origin() == base.origin())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        "Rackbay answered with a preview address on another host.",
                        "Check the Rackbay daemon's configuration.",
                    )
                })?;
            let _ = created.preview_token;
            Ok(ExposedPort {
                port,
                url: url.to_string(),
                public,
            })
        })
    }
}
