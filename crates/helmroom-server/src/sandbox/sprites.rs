//! Driver for Fly Sprites over the `/v1` HTTP API, for both generations of sprite.
// why: Sprites 1 and Sprites 2 sprites sit behind one address but take commands and files in different shapes, so the driver asks each sprite which it is and speaks to it accordingly; neither streams a command for longer than ten minutes over plain HTTP, so turns run through the polling exec

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use super::http_util::{self, LineBuffer, MAX_REPLY_BYTES, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT};
use super::polled::{PolledOptions, ShortExec, ShortOutput, run_polled};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecOutcome, ExecSink, ExecSpec,
    ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, is_env_name, sh_quote,
};

/// Sent to get the Sprites 2 request and reply shapes; without it the API answers in Sprites 1 shapes.
const API_VERSION_HEADER: &str = "sprites-api-version";
const SPRITES_2_VERSION: &str = "2026-12-01";
/// A server that frames command output by length says so in this reply header.
const FRAMES_HEADER: &str = "sprites-exec-frames";
/// The one guest port a sprite's address leads to.
const PREVIEW_PORT: u16 = 8080;
/// Two streams of this size, base64 encoded, stay far below what one command may return.
const POLL_CHUNK_BYTES: usize = 128 * 1024;
/// A script longer than this goes to the shell on its standard input instead of as an argument.
// why: Linux gives one program argument at most 128 KiB, and a launch script carries the whole prompt
const MAX_ARGUMENT_SCRIPT_BYTES: usize = 96 * 1024;
/// The most variables the Sprites 2 command call takes in its `env` field.
const MAX_ENV_FIELDS: usize = 64;
/// The longest one Sprites command call may run.
const MAX_EXEC_SECS: u64 = 600;
/// How much of a command's error stream is kept for an error message.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// How long creating a Sprites 2 sprite may take; it answers only once the image is pulled and the sprite runs.
const CREATE_TIMEOUT: Duration = Duration::from_secs(600);
/// How many sprites are remembered before the memory is cleared.
const CACHE_LIMIT: usize = 2_048;
/// The slowest transfer a file call is given time for.
const SLOWEST_BYTES_PER_SEC: u64 = 256 * 1024;

/// Writes standard input to the file named by the first argument, as the sprite's own user, and prints how many bytes arrived.
const WRITE_SCRIPT: &str = "set -e\nmkdir -p \"$(dirname \"$1\")\"\nt=\"$1.helmroom-tmp.$$\"\ncat > \"$t\"\nmv -f \"$t\" \"$1\"\nwc -c < \"$1\"\n";
/// Prints the file named by the first argument; exit code 44 means it does not exist, 45 that it is not a file.
const READ_SCRIPT: &str = "[ -e \"$1\" ] || exit 44\n[ -f \"$1\" ] || exit 45\nexec cat \"$1\"\n";

/// Which generation a sprite is, and so which request shapes it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    One,
    Two,
}

#[derive(Debug, Clone, Copy)]
struct Memo {
    backend: Backend,
    /// The sprite refused length-framed command output.
    unframed: bool,
}

#[derive(Debug, Serialize)]
struct UrlSettingsRequest<'a> {
    auth: &'a str,
}

#[derive(Debug, Serialize)]
struct SpriteConfigRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_cpus: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_ram_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_disk_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle_timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
struct CreateSpriteRequest<'a> {
    name: &'a str,
    url_settings: UrlSettingsRequest<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<SpriteConfigRequest<'a>>,
}

#[derive(Debug, Serialize)]
struct UpdateSpriteRequest<'a> {
    url_settings: UrlSettingsRequest<'a>,
}

#[derive(Debug, Serialize)]
struct CheckpointRequest<'a> {
    comment: &'a str,
}

#[derive(Debug, Serialize)]
struct ExecJsonRequest<'a> {
    argv: &'a [&'a str],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<&'a str, &'a str>,
    timeout_ms: u64,
    output_encoding: &'a str,
}

#[derive(Debug, Default, Deserialize)]
struct UrlSettingsRecord {
    #[serde(default)]
    auth: String,
}

#[derive(Debug, Default, Deserialize)]
struct SpriteConfigRecord {
    #[serde(default)]
    max_cpus: Value,
    #[serde(default)]
    max_ram_gb: Value,
    #[serde(default)]
    max_disk_gb: Value,
}

#[derive(Debug, Deserialize)]
struct SpriteRecord {
    #[serde(default)]
    status: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    url_settings: Option<UrlSettingsRecord>,
    #[serde(default)]
    config: Option<SpriteConfigRecord>,
}

#[derive(Debug, Deserialize)]
struct CheckpointRecord {
    #[serde(default)]
    id: String,
    #[serde(default)]
    comment: Option<String>,
}

/// One line of a streamed Sprites reply.
#[derive(Debug, Deserialize)]
struct StreamEvent {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default)]
    exit_status: Option<i64>,
    #[serde(default)]
    stdout: Option<String>,
    #[serde(default)]
    stderr: Option<String>,
    #[serde(default)]
    error: Value,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

impl StreamEvent {
    /// The code and the text of an `error` line. The API sends them under `error`, or the text as `error` with the code beside it.
    fn failure(&self) -> (String, String) {
        let code = self.error["code"]
            .as_str()
            .or(self.code.as_deref())
            .unwrap_or_default();
        let message = self.error["message"]
            .as_str()
            .or_else(|| self.error.as_str())
            .or(self.message.as_deref())
            .or(self.data.as_deref())
            .unwrap_or_default();
        (code.to_string(), message.chars().take(300).collect())
    }
}

/// What Sprites' states mean for Helmroom.
fn map_state(raw: &str) -> SandboxState {
    match raw {
        // why: a sprite sleeps when idle (`warm`, `suspended`, `cold`) and the next command wakes it; Helmroom has no resume for this provider, so reporting a sleeping sprite as paused would strand it
        "running" | "warm" | "suspended" | "cold" => SandboxState::Running,
        "deleting" => SandboxState::Destroying,
        "error" => SandboxState::Failed,
        _ => SandboxState::Starting,
    }
}

fn unusable(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "The Sprites API may have changed. Update Helmroom, or report this.",
    )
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

fn took_too_long(what: &str, limit: Duration) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        format!(
            "{what} failed: it took longer than {} seconds.",
            limit.as_secs()
        ),
        "Try again; if it keeps failing, check the provider's status.",
    )
}

async fn within<T>(
    what: &str,
    limit: Duration,
    work: impl Future<Output = Result<T, CaptainError>>,
) -> Result<T, CaptainError> {
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result,
        Err(_) => Err(took_too_long(what, limit)),
    }
}

fn web_address(raw: Option<&str>) -> Option<String> {
    let url = Url::parse(raw?.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.to_string())
}

fn whole(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n > 0)
}

fn vm_info(record: &SpriteRecord, asked: &str) -> VmInfo {
    let config = record.config.as_ref();
    VmInfo {
        // why: a sprite is addressed by the name Helmroom gave it, so that name is its id
        vm_id: asked.to_string(),
        name: asked.to_string(),
        state: map_state(&record.status),
        preview_url: web_address(record.url.as_deref()),
        vcpu: config
            .and_then(|c| whole(&c.max_cpus))
            .and_then(|n| u32::try_from(n).ok()),
        memory_mib: config
            .and_then(|c| whole(&c.max_ram_gb))
            .map(|gib| gib.saturating_mul(1_024)),
        disk_gib: config.and_then(|c| whole(&c.max_disk_gb)),
    }
}

/// A label Sprites accepts: it starts with a letter or digit and holds only a few punctuation marks.
fn label(key: &str, value: &str) -> Option<String> {
    let text = format!("{key}={value}");
    let ok = text.len() <= 128
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'=' | b'/' | b'-')
        })
        && !text.starts_with("sprite.")
        && !text.starts_with("sprite:");
    ok.then_some(text)
}

fn forced_backend(ctx: &DriverContext) -> Result<Option<Backend>, CaptainError> {
    match ctx.profile.extra_config_str("api_version").as_deref() {
        None | Some("auto") => Ok(None),
        Some("1" | "sprites_1" | "2026-01-09") => Ok(Some(Backend::One)),
        Some("2" | "sprites_2" | SPRITES_2_VERSION) => Ok(Some(Backend::Two)),
        Some(_) => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "The sandbox profile's api_version setting is not one Helmroom knows.",
            "Use \"1\" for Sprites 1, \"2\" for Sprites 2, or leave it out to ask each sprite.",
        )),
    }
}

fn reported_backend(record: &SpriteRecord) -> Backend {
    if record.backend.as_deref() == Some("sprites_2") {
        Backend::Two
    } else {
        Backend::One
    }
}

fn memo_key(ctx: &DriverContext, name: &str) -> String {
    format!(
        "{}\n{name}",
        ctx.profile.effective_endpoint_url().unwrap_or_default()
    )
}

/// The shell text that sets the variables for a script the shell reads from its standard input.
fn export_lines(env: &[(String, String)]) -> String {
    env.iter()
        .map(|(key, value)| format!("export {key}={}\n", sh_quote(value)))
        .collect()
}

/// The whole result of one command call.
#[derive(Debug, Default)]
struct ExecDone {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// The command printed more than the caller allowed; reading stopped there.
    overflow: bool,
}

impl ExecDone {
    fn stderr_excerpt(&self) -> String {
        String::from_utf8_lossy(&self.stderr)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(200)
            .collect::<String>()
            .trim()
            .to_string()
    }
}

/// Splits the reply of the query-string command call into its two streams and the exit code.
#[derive(Debug, Default)]
struct ExecDemux {
    /// True when every piece carries its length; false for the older form, where a marker byte switches the stream.
    framed: bool,
    pending: Vec<u8>,
    current: u8,
    want_exit: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit: Option<i32>,
}

impl ExecDemux {
    fn push(&mut self, chunk: &[u8]) -> Result<(), CaptainError> {
        if self.exit.is_some() {
            return Ok(());
        }
        if self.framed {
            self.pending.extend_from_slice(chunk);
            self.take_frames()?;
        } else {
            self.take_marked(chunk);
        }
        if self.stdout.len() + self.stderr.len() + self.pending.len() > MAX_REPLY_BYTES {
            return Err(unusable(
                "A command in the Fly Sprite printed more than Helmroom reads at once.",
            ));
        }
        Ok(())
    }

    /// Frames are `<stream><length, 4 bytes, big endian><bytes>`; stream 3 holds the exit code in one byte.
    fn take_frames(&mut self) -> Result<(), CaptainError> {
        let mut at = 0;
        while self.exit.is_none() && self.pending.len() - at >= 5 {
            let stream = self.pending[at];
            let len = u32::from_be_bytes([
                self.pending[at + 1],
                self.pending[at + 2],
                self.pending[at + 3],
                self.pending[at + 4],
            ]);
            let len = usize::try_from(len).unwrap_or(usize::MAX);
            if !matches!(stream, 1..=3) || (stream == 3 && len != 1) {
                return Err(unusable(
                    "The Sprites API sent command output in a form Helmroom cannot read.",
                ));
            }
            if self.pending.len() - at - 5 < len {
                break;
            }
            let payload = &self.pending[at + 5..at + 5 + len];
            match stream {
                1 => self.stdout.extend_from_slice(payload),
                2 => self.stderr.extend_from_slice(payload),
                _ => self.exit = Some(i32::from(payload[0])),
            }
            at += 5 + len;
        }
        self.pending.drain(..at);
        Ok(())
    }

    /// The older form: byte 1 or 2 says which stream the following bytes belong to, byte 3 is followed by the exit code.
    // why: this cannot tell a marker from the same byte in the output, so it is used only for the driver's own scripts, which print plain text and base64
    fn take_marked(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if self.want_exit {
                self.exit = Some(i32::from(byte));
                return;
            }
            match byte {
                1 | 2 => self.current = byte,
                3 => self.want_exit = true,
                _ if self.current == 2 => self.stderr.push(byte),
                _ => self.stdout.push(byte),
            }
        }
    }
}

/// Collects the lines of the Sprites 2 command call.
#[derive(Debug, Default)]
struct JsonExec {
    done: ExecDone,
    streamed_stdout: bool,
    streamed_stderr: bool,
    finished: bool,
}

impl JsonExec {
    fn decode(text: &str, encoding: Option<&str>) -> Result<Vec<u8>, CaptainError> {
        if encoding == Some("base64") {
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|_| unusable("The Sprites API sent output that is not valid base64."))
        } else {
            Ok(text.as_bytes().to_vec())
        }
    }

    fn add_stdout(&mut self, bytes: &[u8], max_stdout: u64) {
        if (self.done.stdout.len() as u64).saturating_add(bytes.len() as u64) > max_stdout {
            self.done.overflow = true;
            self.finished = true;
        } else {
            self.done.stdout.extend_from_slice(bytes);
        }
    }

    fn add_stderr(&mut self, bytes: &[u8]) {
        let room = MAX_STDERR_BYTES.saturating_sub(self.done.stderr.len());
        self.done
            .stderr
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    fn take(
        &mut self,
        ctx: &DriverContext,
        what: &str,
        line: &[u8],
        max_stdout: u64,
    ) -> Result<(), CaptainError> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        let event: StreamEvent = http_util::parse_json(ctx, what, line)?;
        let encoding = event.encoding.as_deref();
        match event.kind.as_str() {
            "stdout" => {
                self.streamed_stdout = true;
                let bytes = Self::decode(event.data.as_deref().unwrap_or_default(), encoding)?;
                self.add_stdout(&bytes, max_stdout);
            }
            "stderr" => {
                self.streamed_stderr = true;
                let bytes = Self::decode(event.data.as_deref().unwrap_or_default(), encoding)?;
                self.add_stderr(&bytes);
            }
            "exec" => {
                let Some(code) = event.exit_status.and_then(|code| i32::try_from(code).ok()) else {
                    return Err(unusable(
                        "The Sprites API ended a command without saying how it exited.",
                    ));
                };
                // why: the last line repeats the output, cut at a limit; it is used only for a stream that sent no pieces of its own
                if !self.streamed_stdout {
                    let bytes =
                        Self::decode(event.stdout.as_deref().unwrap_or_default(), encoding)?;
                    self.add_stdout(&bytes, max_stdout);
                }
                if !self.streamed_stderr {
                    let bytes =
                        Self::decode(event.stderr.as_deref().unwrap_or_default(), encoding)?;
                    self.add_stderr(&bytes);
                }
                self.done.exit_code = code;
                self.finished = true;
            }
            "error" => {
                let (code, message) = event.failure();
                if code == "exec_timeout" {
                    self.done.exit_code = 124;
                    self.finished = true;
                } else {
                    return Err(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        ctx.redact(&format!("{what} failed: {message} ({code})")),
                        "Try again; if it keeps failing, check the provider's status.",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Reads a streamed checkpoint or restore reply to its `complete` line and returns the `info` lines.
async fn read_progress(
    ctx: &DriverContext,
    what: &str,
    mut response: reqwest::Response,
) -> Result<Vec<String>, CaptainError> {
    let mut lines = LineBuffer::default();
    let mut notes = Vec::new();
    let mut complete = false;
    let mut take = |line: &[u8]| -> Result<(), CaptainError> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        let event: StreamEvent = http_util::parse_json(ctx, what, line)?;
        match event.kind.as_str() {
            "info" => notes.push(event.data.unwrap_or_default()),
            "complete" => complete = true,
            "error" => {
                let (code, message) = event.failure();
                return Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    ctx.redact(&format!("{what} failed: {message} ({code})")),
                    "Try again; if it keeps failing, check the provider's status.",
                ));
            }
            _ => {}
        }
        Ok(())
    };
    while let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? {
        for line in lines.push(&chunk)? {
            take(&line)?;
        }
    }
    if let Some(rest) = lines.finish() {
        take(&rest)?;
    }
    if !complete {
        // why: a stream that stops early means the work was cut off, however far it got
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("{what} failed: the Sprites API stopped answering before it was done."),
            "Try again; if it keeps failing, check the provider's status.",
        ));
    }
    Ok(notes)
}

/// Talks to the Sprites API with the profile's token.
#[derive(Debug, Clone)]
pub struct SpritesDriver {
    http: reqwest::Client,
    memos: Arc<Mutex<HashMap<String, Memo>>>,
}

impl Default for SpritesDriver {
    fn default() -> Self {
        Self::new()
    }
}

struct SpriteShell<'a> {
    driver: &'a SpritesDriver,
    ctx: &'a DriverContext,
    name: &'a str,
    backend: Backend,
}

impl ShortExec for SpriteShell<'_> {
    fn run<'a>(
        &'a self,
        script: &'a str,
        env: &'a [(String, String)],
        timeout_secs: u64,
    ) -> DriverFuture<'a, ShortOutput> {
        Box::pin(async move {
            let as_argument = self.backend == Backend::Two
                && script.len() <= MAX_ARGUMENT_SCRIPT_BYTES
                && env.len() <= MAX_ENV_FIELDS;
            let done = if as_argument {
                self.driver
                    .exec_json(
                        self.ctx,
                        self.name,
                        &["sh", "-c", script],
                        env,
                        timeout_secs,
                        MAX_REPLY_BYTES as u64,
                    )
                    .await?
            } else {
                // why: the shell reads the script, with the variables in front, from its standard input; that keeps tokens out of the address, where Sprites 1 would otherwise take them, and has no size limit. The closing `exit` ends the shell without waiting for the input to close.
                let stdin = format!("{}{script}\nexit\n", export_lines(env));
                self.driver
                    .exec_stdin(
                        self.ctx,
                        self.name,
                        self.backend,
                        &["sh"],
                        stdin.as_bytes(),
                        Duration::from_secs(timeout_secs.clamp(1, MAX_EXEC_SECS) + 20),
                    )
                    .await?
            };
            if done.overflow {
                return Err(unusable(
                    "A command in the Fly Sprite printed more than Helmroom reads at once.",
                ));
            }
            Ok(ShortOutput {
                exit_code: done.exit_code,
                stdout: done.stdout,
                stderr: done.stderr,
            })
        })
    }
}

impl SpritesDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: http_util::build_client(),
            memos: Arc::default(),
        }
    }

    /// Builds a call under the profile's endpoint, which already ends in `/v1`. `shape` picks the request and reply shapes.
    fn call(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        segments: &[&str],
        query: &[(&str, &str)],
        shape: Backend,
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let mut url = http_util::join(&http_util::endpoint(ctx)?, segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let request = self
            .http
            .request(method, url)
            .bearer_auth(ctx.require_secret()?);
        Ok(match shape {
            Backend::One => request,
            Backend::Two => request.header(API_VERSION_HEADER, SPRITES_2_VERSION),
        })
    }

    fn remember(&self, ctx: &DriverContext, name: &str, backend: Backend) {
        let key = memo_key(ctx, name);
        let mut memos = self.memos.lock();
        if memos.len() >= CACHE_LIMIT {
            memos.clear();
        }
        let unframed = memos
            .get(&key)
            .is_some_and(|memo| memo.unframed && memo.backend == backend);
        memos.insert(key, Memo { backend, unframed });
    }

    fn forget(&self, ctx: &DriverContext, name: &str) {
        self.memos.lock().remove(&memo_key(ctx, name));
    }

    async fn read(&self, ctx: &DriverContext, name: &str) -> Result<SpriteRecord, CaptainError> {
        // why: asked without a version, the API says which generation the sprite is
        let request = self.call(
            ctx,
            reqwest::Method::GET,
            &["sprites", name],
            &[],
            Backend::One,
        )?;
        let record: SpriteRecord =
            http_util::json(ctx, "Reading the Fly Sprite", request, REQUEST_TIMEOUT).await?;
        if forced_backend(ctx)?.is_none() {
            self.remember(ctx, name, reported_backend(&record));
        }
        Ok(record)
    }

    /// Which generation a sprite is: the profile's setting, else what was learned before, else what the API says now.
    async fn backend(&self, ctx: &DriverContext, name: &str) -> Result<Backend, CaptainError> {
        if let Some(forced) = forced_backend(ctx)? {
            return Ok(forced);
        }
        let known = self.memos.lock().get(&memo_key(ctx, name)).copied();
        if let Some(memo) = known {
            return Ok(memo.backend);
        }
        Ok(reported_backend(&self.read(ctx, name).await?))
    }

    async fn remove(&self, ctx: &DriverContext, name: &str) -> Result<(), CaptainError> {
        let request = self.call(
            ctx,
            reqwest::Method::DELETE,
            &["sprites", name],
            &[],
            Backend::One,
        )?;
        let what = "Destroying the Fly Sprite";
        let reply =
            http_util::send(ctx, what, request, SLOW_REQUEST_TIMEOUT, MAX_REPLY_BYTES).await?;
        self.forget(ctx, name);
        // why: a sprite that is already gone is what destroy was asked to achieve
        if reply.status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        http_util::expect_success(ctx, what, reply).map(|_| ())
    }

    /// The Sprites 2 command call: a JSON request, answered line by line with the output as base64.
    async fn exec_json(
        &self,
        ctx: &DriverContext,
        name: &str,
        argv: &[&str],
        env: &[(String, String)],
        timeout_secs: u64,
        max_stdout: u64,
    ) -> Result<ExecDone, CaptainError> {
        let what = "Running a command in the Fly Sprite";
        let timeout_secs = timeout_secs.clamp(1, MAX_EXEC_SECS);
        let body = ExecJsonRequest {
            argv,
            env: env
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect(),
            timeout_ms: timeout_secs.saturating_mul(1_000),
            output_encoding: "base64",
        };
        let request = self
            .call(
                ctx,
                reqwest::Method::POST,
                &["sprites", name, "exec"],
                &[],
                Backend::Two,
            )?
            .json(&body);
        let work = async {
            let mut response = http_util::open_stream(ctx, what, request).await?;
            let mut lines = LineBuffer::default();
            let mut exec = JsonExec::default();
            while !exec.finished {
                let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? else {
                    break;
                };
                for line in lines.push(&chunk)? {
                    if !exec.finished {
                        exec.take(ctx, what, &line, max_stdout)?;
                    }
                }
            }
            if !exec.finished
                && let Some(rest) = lines.finish()
            {
                exec.take(ctx, what, &rest, max_stdout)?;
            }
            if !exec.finished {
                return Err(unusable(format!(
                    "{what} failed: the Sprites API stopped answering before the command ended."
                )));
            }
            Ok(exec.done)
        };
        within(what, Duration::from_secs(timeout_secs + 20), work).await
    }

    /// The query-string command call: the program in the address, its standard input as the request body, and both output streams with the exit code in one binary reply.
    async fn exec_stdin(
        &self,
        ctx: &DriverContext,
        name: &str,
        backend: Backend,
        argv: &[&str],
        stdin: &[u8],
        limit: Duration,
    ) -> Result<ExecDone, CaptainError> {
        let refused_before = self
            .memos
            .lock()
            .get(&memo_key(ctx, name))
            .is_some_and(|memo| memo.unframed);
        // why: only Sprites 2 sprites can say how long each piece of output is; a Sprites 1 sprite refuses the request outright when asked
        let ask_frames = backend == Backend::Two && !refused_before;
        match self
            .exec_stdin_once(ctx, name, argv, stdin, limit, ask_frames)
            .await
        {
            Err(err)
                if ask_frames
                    && err.code == ErrorCode::InvalidInput
                    && err.message.contains("framed_exec_unsupported") =>
            {
                // why: the sprite refused before running anything, so asking again without frames runs the command once
                if let Some(memo) = self.memos.lock().get_mut(&memo_key(ctx, name)) {
                    memo.unframed = true;
                }
                self.exec_stdin_once(ctx, name, argv, stdin, limit, false)
                    .await
            }
            other => other,
        }
    }

    async fn exec_stdin_once(
        &self,
        ctx: &DriverContext,
        name: &str,
        argv: &[&str],
        stdin: &[u8],
        limit: Duration,
        ask_frames: bool,
    ) -> Result<ExecDone, CaptainError> {
        let what = "Running a command in the Fly Sprite";
        let mut query: Vec<(&str, &str)> = argv.iter().map(|arg| ("cmd", *arg)).collect();
        if let Some(program) = argv.first() {
            query.push(("path", program));
        }
        query.push(("stdin", "true"));
        if ask_frames {
            query.push(("frames", "length"));
        }
        let request = self
            .call(
                ctx,
                reqwest::Method::POST,
                &["sprites", name, "exec"],
                &query,
                Backend::One,
            )?
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(stdin.to_vec());
        let work = async {
            let mut response = http_util::open_stream(ctx, what, request).await?;
            let mut demux = ExecDemux {
                framed: response
                    .headers()
                    .get(FRAMES_HEADER)
                    .and_then(|value| value.to_str().ok())
                    == Some("length"),
                ..ExecDemux::default()
            };
            while demux.exit.is_none() {
                let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? else {
                    break;
                };
                demux.push(&chunk)?;
            }
            let Some(exit_code) = demux.exit else {
                return Err(unusable(format!(
                    "{what} failed: the Sprites API stopped answering before the command ended."
                )));
            };
            Ok(ExecDone {
                exit_code,
                stdout: demux.stdout,
                stderr: demux.stderr,
                overflow: false,
            })
        };
        within(what, limit, work).await
    }

    fn guest_failure(ctx: &DriverContext, what: &str, done: &ExecDone) -> CaptainError {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            ctx.redact(&format!(
                "{what} failed inside the Fly Sprite (exit code {}): {}",
                done.exit_code,
                done.stderr_excerpt()
            )),
            "Check that the sprite has free disk space and that its user may use the folder.",
        )
    }

    /// Sprites 1: the file call writes as the sprite's user and creates the folders above the file.
    async fn write_one(
        &self,
        ctx: &DriverContext,
        name: &str,
        guest_path: &str,
        content: &[u8],
    ) -> Result<(), CaptainError> {
        let request = self
            .call(
                ctx,
                reqwest::Method::PUT,
                &["sprites", name, "fs", "write"],
                &[("path", guest_path), ("mkdirParents", "true")],
                Backend::One,
            )?
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(content.to_vec());
        http_util::ok(
            ctx,
            "Writing a file in the Fly Sprite",
            request,
            transfer_timeout(content.len() as u64),
        )
        .await
    }

    /// Sprites 2: the file is piped into a command.
    // why: the Sprites 2 file call writes as root and stops at 16 MiB, which would leave the agent unable to change its own files; a command runs as the sprite's user and has no size limit
    async fn write_two(
        &self,
        ctx: &DriverContext,
        name: &str,
        guest_path: &str,
        content: &[u8],
    ) -> Result<(), CaptainError> {
        let what = "Writing a file in the Fly Sprite";
        let done = self
            .exec_stdin(
                ctx,
                name,
                Backend::Two,
                &["sh", "-c", WRITE_SCRIPT, "sh", guest_path],
                content,
                transfer_timeout(content.len() as u64),
            )
            .await?;
        if done.exit_code != 0 {
            return Err(Self::guest_failure(ctx, what, &done));
        }
        let stored = String::from_utf8_lossy(&done.stdout)
            .trim()
            .parse::<u64>()
            .ok();
        if stored != Some(content.len() as u64) {
            return Err(unusable(format!(
                "{what} failed: the sprite stored {} of {} bytes.",
                stored.map_or_else(|| "an unknown number".to_string(), |n| n.to_string()),
                content.len()
            )));
        }
        Ok(())
    }

    async fn read_one(
        &self,
        ctx: &DriverContext,
        name: &str,
        guest_path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CaptainError> {
        let what = "Reading a file from the Fly Sprite";
        let request = self.call(
            ctx,
            reqwest::Method::GET,
            &["sprites", name, "fs", "read"],
            &[("path", guest_path)],
            Backend::One,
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
        within(what, transfer_timeout(max_bytes.min(1 << 32)), work).await
    }

    /// Sprites 2 has no call that reads a file, so `cat` prints it and the reply carries it as base64.
    async fn read_two(
        &self,
        ctx: &DriverContext,
        name: &str,
        guest_path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CaptainError> {
        let what = "Reading a file from the Fly Sprite";
        let done = self
            .exec_json(
                ctx,
                name,
                &["sh", "-c", READ_SCRIPT, "sh", guest_path],
                &[],
                MAX_EXEC_SECS,
                max_bytes,
            )
            .await?;
        if done.overflow {
            return Err(too_large(max_bytes));
        }
        match done.exit_code {
            0 => Ok(done.stdout),
            44 => Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("{what} failed: there is no such file."),
                "Check the path.",
            )),
            45 => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("{what} failed: the path is not a regular file."),
                "Pass the path of a file, not of a folder.",
            )),
            _ => Err(Self::guest_failure(ctx, what, &done)),
        }
    }

    /// The newest checkpoint with this comment, for a create reply that did not name the new one.
    async fn find_checkpoint(
        &self,
        ctx: &DriverContext,
        name: &str,
        comment: &str,
    ) -> Result<Option<String>, CaptainError> {
        let request = self.call(
            ctx,
            reqwest::Method::GET,
            &["sprites", name, "checkpoints"],
            &[],
            Backend::One,
        )?;
        let listed: Option<Vec<CheckpointRecord>> = http_util::json(
            ctx,
            "Listing the Fly Sprite's checkpoints",
            request,
            REQUEST_TIMEOUT,
        )
        .await?;
        Ok(listed
            .unwrap_or_default()
            .into_iter()
            .find(|checkpoint| checkpoint.comment.as_deref() == Some(comment))
            .map(|checkpoint| checkpoint.id))
    }
}

/// True for the refusal a Sprites 2 sprite gives to a call only Sprites 1 sprites have.
fn is_sprites_2_refusal(err: &CaptainError) -> bool {
    err.code == ErrorCode::Conflict && err.message.contains("unsupported_on_sprites_2")
}

impl SandboxDriver for SpritesDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::FlySprites
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let checked = match forced_backend(ctx).and_then(|_| {
                self.call(
                    ctx,
                    reqwest::Method::GET,
                    &["sprites"],
                    &[("max_results", "1")],
                    Backend::One,
                )
            }) {
                Ok(request) => {
                    http_util::ok(
                        ctx,
                        "Checking the Sprites credential",
                        request,
                        Duration::from_secs(15),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            Ok(match checked {
                Ok(()) => ProbeReport::ok("Fly Sprites is reachable and accepted the token."),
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
            let name = validate_sandbox_vm_ref(&spec.name)?;
            let forced = forced_backend(ctx)?;
            // why: only the Sprites 2 create call takes an image and sizes; without the profile asking for it, the sprite is made the way the account makes them by default
            let config = (forced == Some(Backend::Two))
                .then(|| SpriteConfigRequest {
                    image_url: spec
                        .image
                        .as_deref()
                        .map(str::trim)
                        .filter(|image| !image.is_empty()),
                    max_cpus: spec.vcpu,
                    max_ram_gb: spec.memory_mib.map(|mib| mib.div_ceil(1_024).max(1)),
                    max_disk_gb: spec.disk_gib,
                    idle_timeout_ms: spec
                        .idle_pause_secs
                        .map(|secs| secs.saturating_mul(1_000).clamp(10_000, 86_400_000)),
                })
                .filter(|config| {
                    config.image_url.is_some()
                        || config.max_cpus.is_some()
                        || config.max_ram_gb.is_some()
                        || config.max_disk_gb.is_some()
                        || config.idle_timeout_ms.is_some()
                });
            let body = CreateSpriteRequest {
                name,
                url_settings: UrlSettingsRequest { auth: "sprite" },
                labels: spec
                    .labels
                    .iter()
                    .filter_map(|(key, value)| label(key, value))
                    .collect(),
                config,
            };
            let shape = forced.unwrap_or(Backend::One);
            let request = self
                .call(ctx, reqwest::Method::POST, &["sprites"], &[], shape)?
                .json(&body);
            let record: SpriteRecord =
                http_util::json(ctx, "Creating a Fly Sprite", request, CREATE_TIMEOUT).await?;
            let backend = forced.unwrap_or_else(|| reported_backend(&record));
            self.remember(ctx, name, backend);
            if spec.network_isolated {
                let request = self
                    .call(
                        ctx,
                        reqwest::Method::POST,
                        &["sprites", name, "policy", "network"],
                        &[],
                        backend,
                    )?
                    .json(&json!({ "rules": [{ "domain": "*", "action": "deny" }] }));
                if let Err(err) = http_util::ok(
                    ctx,
                    "Closing the Fly Sprite's network",
                    request,
                    REQUEST_TIMEOUT,
                )
                .await
                {
                    // why: the profile asks for a VM without network access; one that could not be closed off is removed rather than left running open
                    let _ = self.remove(ctx, name).await;
                    return Err(err);
                }
            }
            Ok(vm_info(&record, name))
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let name = validate_sandbox_vm_ref(vm_id)?;
            Ok(vm_info(&self.read(ctx, name).await?, name))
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
            let name = validate_sandbox_vm_ref(vm_id)?;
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
            let shell = SpriteShell {
                driver: self,
                ctx,
                name,
                backend: self.backend(ctx, name).await?,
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
            let name = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            if self.backend(ctx, name).await? == Backend::One {
                match self.write_one(ctx, name, guest_path, content).await {
                    Err(err) if is_sprites_2_refusal(&err) => {
                        self.remember(ctx, name, Backend::Two);
                    }
                    other => return other,
                }
            }
            self.write_two(ctx, name, guest_path, content).await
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
            let name = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            if self.backend(ctx, name).await? == Backend::One {
                match self.read_one(ctx, name, guest_path, max_bytes).await {
                    Err(err) if is_sprites_2_refusal(&err) => {
                        self.remember(ctx, name, Backend::Two);
                    }
                    other => return other,
                }
            }
            self.read_two(ctx, name, guest_path, max_bytes).await
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let name = validate_sandbox_vm_ref(vm_id)?;
            self.remove(ctx, name).await
        })
    }

    fn snapshot<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        name: &'a str,
    ) -> DriverFuture<'a, SnapshotInfo> {
        Box::pin(async move {
            let sprite = validate_sandbox_vm_ref(vm_id)?;
            let comment = validate_sandbox_vm_ref(name)?;
            let what = "Checkpointing the Fly Sprite";
            // why: the checkpoint calls without a version work for both generations of sprite
            let request = self
                .call(
                    ctx,
                    reqwest::Method::POST,
                    &["sprites", sprite, "checkpoint"],
                    &[],
                    Backend::One,
                )?
                .json(&CheckpointRequest { comment });
            let notes = within(what, SLOW_REQUEST_TIMEOUT, async {
                let response = http_util::open_stream(ctx, what, request).await?;
                read_progress(ctx, what, response).await
            })
            .await?;
            // why: the API names the new checkpoint only in a progress line that reads "  ID: v3"
            let named = notes
                .iter()
                .find_map(|note| note.strip_prefix("  ID: "))
                .map(|id| id.trim().to_string());
            let id = match named {
                Some(id) => id,
                None => self
                    .find_checkpoint(ctx, sprite, comment)
                    .await?
                    .ok_or_else(|| {
                        unusable(format!(
                            "{what} failed: the Sprites API did not say which checkpoint it made."
                        ))
                    })?,
            };
            validate_sandbox_vm_ref(&id).map_err(|_| {
                unusable("The Sprites API answered with a checkpoint id Helmroom cannot use.")
            })?;
            Ok(SnapshotInfo {
                snapshot_id: id,
                name: comment.to_string(),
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
            let sprite = validate_sandbox_vm_ref(vm_id)?;
            let checkpoint = validate_sandbox_vm_ref(snapshot_id)?;
            let what = "Restoring the Fly Sprite";
            let request = self.call(
                ctx,
                reqwest::Method::POST,
                &["sprites", sprite, "checkpoints", checkpoint, "restore"],
                &[],
                Backend::One,
            )?;
            within(what, SLOW_REQUEST_TIMEOUT, async {
                let response = http_util::open_stream(ctx, what, request).await?;
                read_progress(ctx, what, response).await
            })
            .await?;
            Ok(vm_info(&self.read(ctx, sprite).await?, sprite))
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
            let name = validate_sandbox_vm_ref(vm_id)?;
            if port != PREVIEW_PORT {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "A Fly Sprite's address always leads to port {PREVIEW_PORT} inside it, so port {port} cannot be exposed."
                    ),
                    format!(
                        "Make the program in the sprite listen on port {PREVIEW_PORT}, or use a sandbox provider that exposes any port."
                    ),
                ));
            }
            // why: a private request never closes an address that was opened to everyone before, and the reply says what is true
            let record: SpriteRecord = if public {
                let request = self
                    .call(
                        ctx,
                        reqwest::Method::PUT,
                        &["sprites", name],
                        &[],
                        Backend::One,
                    )?
                    .json(&UpdateSpriteRequest {
                        url_settings: UrlSettingsRequest { auth: "public" },
                    });
                http_util::json(
                    ctx,
                    "Opening the Fly Sprite's address to everyone",
                    request,
                    REQUEST_TIMEOUT,
                )
                .await?
            } else {
                self.read(ctx, name).await?
            };
            let url = web_address(record.url.as_deref()).ok_or_else(|| {
                unusable("The Sprites API did not say which address the sprite has.")
            })?;
            Ok(ExposedPort {
                port,
                url,
                public: record
                    .url_settings
                    .is_some_and(|settings| settings.auth == "public"),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(stream: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![stream];
        bytes.extend_from_slice(&u32::try_from(payload.len()).expect("length").to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    fn framed() -> ExecDemux {
        ExecDemux {
            framed: true,
            ..ExecDemux::default()
        }
    }

    #[test]
    fn framed_output_is_split_however_the_reads_cut_it() {
        let big = vec![b'a'; 100_000];
        let mut all = frame(1, b"foo\x01\x03\n");
        all.extend(frame(2, b"err\n"));
        all.extend(frame(1, &[]));
        all.extend(frame(1, &big));
        all.extend(frame(3, &[7]));
        all.extend_from_slice(b"ignored after the exit frame");
        let mut expected = b"foo\x01\x03\n".to_vec();
        expected.extend_from_slice(&big);

        let mut whole = framed();
        whole.push(&all).expect("one read");
        let mut bytewise = framed();
        for byte in &all {
            bytewise.push(std::slice::from_ref(byte)).expect("one byte");
        }
        for demux in [whole, bytewise] {
            assert_eq!(demux.exit, Some(7));
            assert!(
                demux.stdout == expected,
                "stream bytes inside the output are kept"
            );
            assert_eq!(demux.stderr, b"err\n");
        }

        let mut cut = framed();
        cut.push(&frame(1, b"partial")[..7])
            .expect("cut inside a frame");
        assert_eq!(
            cut.exit, None,
            "a reply that ends inside a frame has no exit code"
        );
        assert!(cut.stdout.is_empty());
    }

    #[test]
    fn frames_the_driver_does_not_know_are_refused() {
        assert!(framed().push(&frame(9, b"x")).is_err());
        assert!(framed().push(&frame(3, &[0, 0])).is_err());
        assert!(framed().push(&frame(0, b"")).is_err());
    }

    #[test]
    fn the_older_marker_form_is_read_for_text_output() {
        let mut demux = ExecDemux::default();
        demux.push(b"\x01hel").expect("push");
        demux.push(b"lo\n\x02warn\n\x01more\n\x03").expect("push");
        assert_eq!(
            demux.exit, None,
            "the exit code is the byte after the marker"
        );
        demux.push(b"\x03trailing").expect("push");
        assert_eq!(demux.exit, Some(3));
        assert_eq!(demux.stdout, b"hello\nmore\n");
        assert_eq!(demux.stderr, b"warn\n");
    }

    #[test]
    fn sleeping_sprites_count_as_running_because_a_command_wakes_them() {
        for asleep in ["warm", "suspended", "cold"] {
            assert_eq!(map_state(asleep), SandboxState::Running, "{asleep}");
        }
        assert_eq!(map_state("deleting"), SandboxState::Destroying);
        assert_eq!(map_state("error"), SandboxState::Failed);
        assert_eq!(map_state("provisioning"), SandboxState::Starting);
    }

    #[test]
    fn labels_sprites_would_refuse_are_left_out() {
        assert_eq!(
            label("helmroom-mission", "m-0b188170bb").as_deref(),
            Some("helmroom-mission=m-0b188170bb")
        );
        assert_eq!(label("owner", "a b"), None);
        assert_eq!(label("-lead", "x"), None);
        assert_eq!(label("sprite.kind", "x"), None);
        assert_eq!(label("k", &"v".repeat(200)), None);
    }

    #[test]
    fn an_error_line_is_read_in_both_of_its_shapes() {
        let nested: StreamEvent = serde_json::from_str(
            r#"{"type":"error","error":{"code":"exec_timeout","message":"too slow","details":{},"request_id":null}}"#,
        )
        .expect("nested");
        assert_eq!(
            nested.failure(),
            ("exec_timeout".to_string(), "too slow".to_string())
        );
        let flat: StreamEvent = serde_json::from_str(
            r#"{"type":"error","error":"disk is full","code":"checkpoint_failed"}"#,
        )
        .expect("flat");
        assert_eq!(
            flat.failure(),
            ("checkpoint_failed".to_string(), "disk is full".to_string())
        );
    }
}
