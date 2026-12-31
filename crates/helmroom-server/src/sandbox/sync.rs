//! Copies the shared workspace and attached skills into a VM before a turn, and what the agent changed back out after it.
// why: the agent's files live in the guest while it works, but people and other agents read the workspace on the host; only the two named folders ever cross, each file through a handle that cannot leave its folder

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use helmroom_core::sandbox::{validate_guest_path, validate_synced_rel_path};
use helmroom_core::{CaptainError, ErrorCode};
use helmroom_store::SandboxArtifactDir;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::task::JoinSet;

use super::auth_sync::is_login_path;
use super::{CancelToken, DriverContext, ExecSpec, SandboxDriver, exec_collect, sh_quote};

/// Folder names that are never copied in either direction.
// why: build output is large and rebuilt in place, and a `.git` entry written by a guest could plant a hook that runs on the host
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "__pycache__",
    "venv",
    "dist",
    "build",
    "out",
    "vendor",
    "coverage",
    "pkg",
    "Pods",
    "DerivedData",
];

fn is_skipped_name(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
        || name.ends_with(".git")
        || name.ends_with("-venv")
        || name.ends_with("_venv")
}

/// True when every part of a workspace-relative path may be copied.
#[must_use]
pub fn is_synced_path(rel: &str) -> bool {
    validate_synced_rel_path(rel).is_ok()
        && !rel.split('/').any(is_skipped_name)
        // why: a CLI login is copied into a guest's home on purpose and must never come back with the workspace, wherever a profile puts its workspace folder; it is not sent with it either, so both sides agree on what is synced
        && !is_login_path(rel)
}

/// How much one sync may move.
#[derive(Debug, Clone, Copy)]
pub struct SyncLimits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub concurrency: usize,
}

impl Default for SyncLimits {
    fn default() -> Self {
        Self {
            max_files: 20_000,
            max_file_bytes: 64 * 1024 * 1024,
            max_total_bytes: 2 * 1024 * 1024 * 1024,
            concurrency: 8,
        }
    }
}

// All VM syncs share one budget. Charge by KiB before reading, with a
// little headroom for host or guest changes between listing and transfer.
const PAYLOAD_KIB: usize = 64 * 1024;
static PAYLOADS: Semaphore = Semaphore::const_new(PAYLOAD_KIB);

async fn transfer_budget(
    size: u64,
    limit: u64,
    cancel: &CancelToken,
) -> Result<(SemaphorePermit<'static>, u64), CaptainError> {
    let max = limit
        .min(size.saturating_add(64 * 1024))
        .min(PAYLOAD_KIB as u64 * 1024);
    let units =
        u32::try_from(max.div_ceil(1024)).map_err(|_| sync_error("Invalid transfer size."))?;
    let permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(cancelled()),
        slot = PAYLOADS.acquire_many(units) => slot.map_err(|_|cancelled())?,
    };
    Ok((permit, max))
}

/// Size, modification time in seconds and executable bit of a file on one side.
type FileSig = (u64, i64, bool);

/// A file that was sent to the guest, or `None` for one that vanished on the host first.
type UploadResult = Result<Option<(String, FileSig, u64)>, CaptainError>;
/// A file that was fetched from the guest, with what it now looks like on the host.
type DownloadResult = Result<(String, FileSig, Option<FileSig>, u64), CaptainError>;

#[derive(Debug, Clone, Default)]
struct SyncedFile {
    /// The host file as it was when the two sides last matched.
    host: Option<FileSig>,
    /// The guest file as it was when the two sides last matched.
    guest: Option<FileSig>,
}

/// What one folder pair looked like after the last sync, so the next one only moves what changed.
#[derive(Debug, Default)]
pub struct SyncState {
    files: BTreeMap<String, SyncedFile>,
}

impl SyncState {
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// A state that only records that a one-off copy was made.
    #[must_use]
    pub(crate) fn marked() -> Self {
        let mut state = Self::default();
        state
            .files
            .insert("done".to_string(), SyncedFile::default());
        state
    }
}

/// What a sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub removed_in_guest: usize,
    pub removed_on_host: usize,
    pub bytes: u64,
    /// Why some files were left out, in words a person can act on. At most a handful.
    pub skipped: Vec<String>,
}

impl SyncReport {
    fn skip(&mut self, reason: String) {
        if self.skipped.len() < 12 {
            self.skipped.push(reason);
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.uploaded += other.uploaded;
        self.downloaded += other.downloaded;
        self.removed_in_guest += other.removed_in_guest;
        self.removed_on_host += other.removed_on_host;
        self.bytes += other.bytes;
        for reason in other.skipped {
            self.skip(reason);
        }
    }
}

/// The VM a sync talks to.
#[derive(Debug, Clone)]
pub struct SyncTarget {
    pub driver: Arc<dyn SandboxDriver>,
    pub ctx: Arc<DriverContext>,
    pub vm_id: String,
}

fn sync_error(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "Check that the sandbox is running and its workspace folder is writable, then try again.",
    )
}

fn guest_path(guest_root: &str, rel: &str) -> Result<String, CaptainError> {
    let full = format!("{}/{rel}", guest_root.trim_end_matches('/'));
    validate_guest_path(&full).map(str::to_string)
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Lists the regular files below a host folder that may be copied. Links are never followed or listed.
fn scan_host(root: &Path, limits: SyncLimits) -> (BTreeMap<String, FileSig>, Vec<String>) {
    let mut files = BTreeMap::new();
    let mut skipped = Vec::new();
    let mut total = 0u64;
    let mut queue: std::collections::VecDeque<(PathBuf, String, usize)> =
        std::collections::VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.is_empty() || is_skipped_name(&name) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if validate_synced_rel_path(&rel).is_err() {
                continue;
            }
            if meta.is_file() && is_login_path(&rel) {
                continue;
            }
            if meta.is_dir() {
                if depth < 64 {
                    queue.push_back((entry.path(), rel, depth + 1));
                }
            } else if meta.is_file() {
                if meta.len() > limits.max_file_bytes {
                    skipped.push(format!(
                        "{rel} is larger than {} MiB and stays on the host",
                        limits.max_file_bytes / (1024 * 1024)
                    ));
                    continue;
                }
                if files.len() >= limits.max_files
                    || total.saturating_add(meta.len()) > limits.max_total_bytes
                {
                    skipped.push(format!(
                        "the workspace holds more than the sandbox sync moves ({} files, {} MiB); the rest stays on the host",
                        limits.max_files,
                        limits.max_total_bytes / (1024 * 1024)
                    ));
                    return (files, skipped);
                }
                total = total.saturating_add(meta.len());
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                files.insert(rel, (meta.len(), mtime, is_executable(&meta)));
            }
        }
    }
    (files, skipped)
}

fn prune_expr() -> String {
    let mut parts: Vec<String> = SKIPPED_DIRS
        .iter()
        .map(|name| format!("-name {}", sh_quote(name)))
        .collect();
    for pattern in ["*.git", "*-venv", "*_venv"] {
        parts.push(format!("-name {}", sh_quote(pattern)));
    }
    parts.join(" -o ")
}

fn parse_stat_lines(text: &str) -> BTreeMap<String, FileSig> {
    let mut files = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.splitn(4, ' ');
        let (Some(size), Some(mtime), Some(mode), Some(path)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(size), Ok(mtime), Ok(mode)) = (
            size.parse::<u64>(),
            mtime.parse::<i64>(),
            u32::from_str_radix(mode, 8),
        ) else {
            continue;
        };
        let rel = path.strip_prefix("./").unwrap_or(path);
        // why: the guest wrote these names, so anything that is not a plain path inside the folder is dropped here, before it can name a file on the host
        if is_synced_path(rel) {
            files.insert(rel.to_string(), (size, mtime, mode & 0o100 != 0));
        }
    }
    files
}

const LIST_END: &str = "::helmroom-list-end";
const LIST_NO_STAT: &str = "::helmroom-no-stat";

/// Shell lines that find out which `stat` the guest has and leave its flag in `$sf` and its format in `$sx`; `$sf` stays empty when neither works. Both formats print `size mtime mode name`.
// why: GNU and BusyBox take `-c`, the BSDs and macOS take `-f`. A reply only counts when it is a number, because GNU's `-f` means something else (file system status) and would otherwise pass for the BSD one
const PICK_STAT: &str = "if [ \"$(stat -c %s . 2>/dev/null)\" -ge 0 ] 2>/dev/null; then sf=-c; sx='%s %Y %a %n'\nelif [ \"$(stat -f %z . 2>/dev/null)\" -ge 0 ] 2>/dev/null; then sf=-f; sx='%z %m %Lp %N'\nelse sf=; fi\n";

/// The script that lists every file below `root` (already quoted) that may be copied.
fn list_script(root: &str) -> String {
    // why: without `stat` every file would look deleted, so its absence is reported instead of an empty list
    format!(
        "mkdir -p {root} && cd {root} || exit 3\n{PICK_STAT}[ -n \"$sf\" ] || {{ echo {LIST_NO_STAT}; exit 0; }}\nfind . \\( {prune} \\) -prune -o -type f -exec stat \"$sf\" \"$sx\" {{}} + 2>/dev/null\necho {LIST_END}\n",
        prune = prune_expr(),
    )
}

/// The script that reads size, time and mode of the named files (already quoted) below `root`.
fn stat_script(root: &str, names: &[String]) -> String {
    format!(
        "cd {root} || exit 3\n{PICK_STAT}[ -n \"$sf\" ] && stat \"$sf\" \"$sx\" -- {} 2>/dev/null\ntrue\n",
        names.join(" ")
    )
}

async fn guest_shell(
    target: &SyncTarget,
    script: String,
    cancel: &CancelToken,
    what: &str,
) -> Result<String, CaptainError> {
    let spec = ExecSpec::shell(script).with_timeout(Duration::from_secs(300));
    let got = exec_collect(
        target.driver.as_ref(),
        &target.ctx,
        &target.vm_id,
        &spec,
        cancel,
        64 * 1024 * 1024,
    )
    .await?;
    if got.outcome.canceled {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!("{what} was stopped."),
            "The turn was cancelled.",
        ));
    }
    if got.outcome.exit_code != 0 || got.outcome.timed_out || got.truncated {
        return Err(sync_error(target.ctx.redact(&format!(
            "{what} failed in the sandbox (exit code {}): {}",
            got.outcome.exit_code,
            got.stderr_text().chars().take(200).collect::<String>()
        ))));
    }
    Ok(got.stdout_text())
}

/// Lists every file below a guest folder that may be copied. Fails unless the listing is complete.
async fn guest_list(
    target: &SyncTarget,
    guest_root: &str,
    cancel: &CancelToken,
) -> Result<BTreeMap<String, FileSig>, CaptainError> {
    let root = sh_quote(validate_guest_path(guest_root)?);
    let script = list_script(&root);
    let text = guest_shell(target, script, cancel, "Listing the sandbox workspace").await?;
    if text.lines().any(|line| line.trim() == LIST_NO_STAT) {
        return Err(sync_error(
            "The sandbox image has no `stat` that prints a file's size, time and mode (GNU, BusyBox or BSD), which workspace sync needs.",
        ));
    }
    if text.lines().last().map(str::trim) != Some(LIST_END) {
        return Err(sync_error(
            "The sandbox returned an incomplete workspace listing.",
        ));
    }
    Ok(parse_stat_lines(&text))
}

/// Reads the size, time and mode of the named guest files. Files that are missing are left out.
async fn guest_stat(
    target: &SyncTarget,
    guest_root: &str,
    rels: &[String],
    cancel: &CancelToken,
) -> Result<BTreeMap<String, FileSig>, CaptainError> {
    // why: past this many names one full listing is cheaper than many small commands
    if rels.len() > 1_500 {
        return guest_list(target, guest_root, cancel).await;
    }
    let root = sh_quote(validate_guest_path(guest_root)?);
    let mut found = BTreeMap::new();
    let mut batch: Vec<String> = Vec::new();
    let mut batch_bytes = 0usize;
    let mut batches: Vec<Vec<String>> = Vec::new();
    for rel in rels {
        let quoted = sh_quote(&format!("./{rel}"));
        if batch_bytes + quoted.len() > 24 * 1024 && !batch.is_empty() {
            batches.push(std::mem::take(&mut batch));
            batch_bytes = 0;
        }
        batch_bytes += quoted.len() + 1;
        batch.push(quoted);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    for names in batches {
        let script = stat_script(&root, &names);
        let text = guest_shell(target, script, cancel, "Reading sandbox file times").await?;
        found.extend(parse_stat_lines(&text));
    }
    Ok(found)
}

async fn guest_batch(
    target: &SyncTarget,
    guest_root: &str,
    command: &str,
    rels: &[String],
    cancel: &CancelToken,
    what: &str,
) -> Result<(), CaptainError> {
    let root = sh_quote(validate_guest_path(guest_root)?);
    for chunk in rels.chunks(150) {
        let names: Vec<String> = chunk
            .iter()
            .map(|rel| sh_quote(&format!("./{rel}")))
            .collect();
        let script = format!(
            "cd {root} || exit 3\n{command} -- {}\ntrue\n",
            names.join(" ")
        );
        guest_shell(target, script, cancel, what).await?;
    }
    Ok(())
}

fn open_dir(root: &Path) -> Result<Arc<SandboxArtifactDir>, CaptainError> {
    SandboxArtifactDir::open(root).map(Arc::new)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, CaptainError> {
    tokio::task::spawn_blocking(work).await.map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("A workspace sync step stopped unexpectedly: {err}"),
            "Try again.",
        )
    })
}

fn cancelled() -> CaptainError {
    CaptainError::new(
        ErrorCode::Conflict,
        "Workspace sync was stopped.",
        "The turn was cancelled.",
    )
}

/// Copies what changed on the host into the guest, and removes from the guest what was removed on the host.
/// The host wins here: a file changed on both sides since the last sync is overwritten in the guest.
pub async fn push_tree(
    target: &SyncTarget,
    host_root: &Path,
    guest_root: &str,
    state: &mut SyncState,
    limits: SyncLimits,
    cancel: &CancelToken,
) -> Result<SyncReport, CaptainError> {
    let mut report = SyncReport::default();
    let scan_root = host_root.to_path_buf();
    let (host_files, skipped) = blocking(move || scan_host(&scan_root, limits)).await?;
    for reason in skipped {
        report.skip(reason);
    }

    let to_upload: Vec<(String, FileSig)> = host_files
        .iter()
        .filter(|(rel, sig)| {
            state
                .files
                .get(*rel)
                .and_then(|known| known.host)
                .is_none_or(|known| known != **sig)
        })
        .map(|(rel, sig)| (rel.clone(), *sig))
        .collect();
    let removed_on_host: Vec<String> = state
        .files
        .iter()
        .filter(|(rel, known)| known.host.is_some() && !host_files.contains_key(*rel))
        .map(|(rel, _)| rel.clone())
        .collect();

    if !removed_on_host.is_empty() {
        guest_batch(
            target,
            guest_root,
            "rm -f",
            &removed_on_host,
            cancel,
            "Removing deleted files from the sandbox",
        )
        .await?;
        for rel in &removed_on_host {
            state.files.remove(rel);
        }
        report.removed_in_guest = removed_on_host.len();
    }
    if to_upload.is_empty() {
        return Ok(report);
    }

    let dir = open_dir(host_root)?;
    let mut pending = to_upload.into_iter();
    let mut tasks: JoinSet<UploadResult> = JoinSet::new();
    let mut uploaded: Vec<(String, FileSig)> = Vec::new();
    loop {
        while tasks.len() < limits.concurrency.max(1) {
            let Some((rel, sig)) = pending.next() else {
                break;
            };
            let target = target.clone();
            let dir = Arc::clone(&dir);
            let dest = guest_path(guest_root, &rel)?;
            let cancel = cancel.clone();
            tasks.spawn(async move {
                let (permit, max) = transfer_budget(sig.0, limits.max_file_bytes, &cancel).await?;
                let read_rel = rel.clone();
                let (_permit, result) =
                    blocking(move || (permit, dir.read(&read_rel, max))).await?;
                let bytes = match result {
                    Ok(bytes) => bytes,
                    // why: a file removed or turned into a link since the scan is simply not sent
                    Err(err)
                        if matches!(err.code, ErrorCode::NotFound | ErrorCode::WorktreeEscape) =>
                    {
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                };
                target
                    .driver
                    .upload(&target.ctx, &target.vm_id, &dest, &bytes)
                    .await?;
                Ok(Some((rel, sig, bytes.len() as u64)))
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        if cancel.is_cancelled() {
            tasks.abort_all();
            return Err(cancelled());
        }
        match joined {
            Ok(Ok(Some((rel, sig, bytes)))) => {
                report.bytes += bytes;
                uploaded.push((rel, sig));
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                tasks.abort_all();
                return Err(err);
            }
            Err(err) => {
                tasks.abort_all();
                return Err(sync_error(format!("An upload stopped unexpectedly: {err}")));
            }
        }
    }

    let executables: Vec<String> = uploaded
        .iter()
        .filter(|(_, sig)| sig.2)
        .map(|(rel, _)| rel.clone())
        .collect();
    if !executables.is_empty() {
        guest_batch(
            target,
            guest_root,
            "chmod +x",
            &executables,
            cancel,
            "Marking uploaded programs executable",
        )
        .await?;
    }
    let names: Vec<String> = uploaded.iter().map(|(rel, _)| rel.clone()).collect();
    let guest_sigs = guest_stat(target, guest_root, &names, cancel).await?;
    report.uploaded = uploaded.len();
    for (rel, sig) in uploaded {
        state.files.insert(
            rel.clone(),
            SyncedFile {
                host: Some(sig),
                guest: guest_sigs.get(&rel).copied(),
            },
        );
    }
    Ok(report)
}

/// Copies what changed in the guest back to the host, and removes from the host what the agent removed in the guest.
/// Every path is checked and written through the folder handle, so nothing lands outside `host_root`.
pub async fn pull_tree(
    target: &SyncTarget,
    host_root: &Path,
    guest_root: &str,
    state: &mut SyncState,
    limits: SyncLimits,
    cancel: &CancelToken,
) -> Result<SyncReport, CaptainError> {
    let mut report = SyncReport::default();
    let listing = guest_list(target, guest_root, cancel).await?;
    let dir = open_dir(host_root)?;

    let mut to_download: Vec<(String, FileSig)> = Vec::new();
    let mut total = 0u64;
    for (rel, sig) in &listing {
        if state
            .files
            .get(rel)
            .and_then(|known| known.guest)
            .is_some_and(|known| known == *sig)
        {
            continue;
        }
        if sig.0 > limits.max_file_bytes {
            report.skip(format!(
                "{rel} is larger than {} MiB and stays in the sandbox",
                limits.max_file_bytes / (1024 * 1024)
            ));
            continue;
        }
        if to_download.len() >= limits.max_files
            || total.saturating_add(sig.0) > limits.max_total_bytes
        {
            report.skip(
                "the agent changed more than one sync moves; the rest stays in the sandbox until the next turn"
                    .to_string(),
            );
            break;
        }
        total = total.saturating_add(sig.0);
        to_download.push((rel.clone(), *sig));
    }

    let mut pending = to_download.into_iter();
    let mut tasks: JoinSet<DownloadResult> = JoinSet::new();
    loop {
        while tasks.len() < limits.concurrency.max(1) {
            let Some((rel, sig)) = pending.next() else {
                break;
            };
            let target = target.clone();
            let dir = Arc::clone(&dir);
            let source = guest_path(guest_root, &rel)?;
            let cancel = cancel.clone();
            tasks.spawn(async move {
                let (permit, max) = transfer_budget(sig.0, limits.max_file_bytes, &cancel).await?;
                let bytes = target
                    .driver
                    .download(&target.ctx, &target.vm_id, &source, max)
                    .await?;
                let size = bytes.len() as u64;
                let write_rel = rel.clone();
                let host_sig = blocking(move || {
                    let _permit = permit;
                    dir.write(&write_rel, &bytes, sig.2)?;
                    Ok::<_, CaptainError>(dir.stat(&write_rel))
                })
                .await??;
                Ok((rel, sig, host_sig, size))
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        if cancel.is_cancelled() {
            tasks.abort_all();
            return Err(cancelled());
        }
        match joined {
            Ok(Ok((rel, guest_sig, host_sig, bytes))) => {
                report.downloaded += 1;
                report.bytes += bytes;
                state.files.insert(
                    rel,
                    SyncedFile {
                        host: host_sig,
                        guest: Some(guest_sig),
                    },
                );
            }
            // why: one file that vanished, or one refused path, must not lose the rest of the agent's work
            Ok(Err(err)) => match err.code {
                ErrorCode::NotFound => {}
                ErrorCode::WorktreeEscape | ErrorCode::InvalidInput => {
                    report.skip(err.message);
                }
                _ => {
                    tasks.abort_all();
                    return Err(err);
                }
            },
            Err(err) => {
                tasks.abort_all();
                return Err(sync_error(format!(
                    "A download stopped unexpectedly: {err}"
                )));
            }
        }
    }

    let gone: BTreeSet<String> = state
        .files
        .iter()
        .filter(|(rel, known)| known.guest.is_some() && !listing.contains_key(*rel))
        .map(|(rel, _)| rel.clone())
        .collect();
    if !gone.is_empty() {
        // why: a listing that suddenly misses most files is more likely a broken guest than an agent that deleted them, so the host copies are kept
        let allowed = (state.files.len() / 2).max(25);
        if gone.len() > allowed {
            report.skip(format!(
                "{} files are missing in the sandbox; they were kept on the host",
                gone.len()
            ));
            for rel in &gone {
                if let Some(known) = state.files.get_mut(rel) {
                    known.guest = None;
                }
            }
        } else {
            for rel in gone {
                let known = state.files.remove(&rel);
                let dir = Arc::clone(&dir);
                let removed = blocking(move || {
                    let unchanged = known
                        .and_then(|k| k.host)
                        .is_some_and(|host| dir.stat(&rel) == Some(host));
                    // why: a file changed on the host since the last sync is someone else's newer work
                    if unchanged {
                        dir.remove(&rel)
                    } else {
                        Ok(false)
                    }
                })
                .await?;
                if matches!(removed, Ok(true)) {
                    report.removed_on_host += 1;
                }
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn large_sync_files_share_a_cancellable_budget() -> Result<(), CaptainError> {
        let cancel = CancelToken::new();
        let max = SyncLimits::default().max_file_bytes;
        let (large, admitted) = transfer_budget(max, max, &cancel).await?;
        assert_eq!(admitted, max);
        assert!(PAYLOADS.try_acquire().is_err());
        cancel.cancel();
        assert!(transfer_budget(1, max, &cancel).await.is_err());
        drop(large);
        let (_slot, small) = transfer_budget(100, max, &CancelToken::new()).await?;
        assert!(small >= 100 && small < max);
        Ok(())
    }

    #[test]
    fn only_plain_paths_outside_skipped_folders_are_synced() {
        for ok in [
            "README.md",
            "src/main.rs",
            ".github/workflows/ci.yml",
            ".helmroom/messages/abc.md",
            "docs/a b/c.txt",
        ] {
            assert!(is_synced_path(ok), "{ok}");
        }
        for bad in [
            ".git/hooks/pre-commit",
            "repo/.git/config",
            "worktrees/x/.git",
            "node_modules/a/index.js",
            "web/node_modules/a.js",
            "target/debug/app",
            "../outside",
            "a/../../outside",
            "/etc/passwd",
            "a\\b",
            "C:evil",
            "a//b",
            "",
            "bare.git/HEAD",
        ] {
            assert!(!is_synced_path(bad), "{bad}");
        }
    }

    #[test]
    fn a_cli_login_never_travels_with_a_workspace() {
        // Where a login lies when a profile puts its workspace at the guest user's home or above it.
        for login in [
            ".codex/auth.json",
            ".claude/.credentials.json",
            "home/user/.grok/auth.json",
            "home/user/.gemini/oauth_creds.json",
            ".gemini/google_accounts.json",
            ".codex/.helmroom-login-sync",
            ".codex/.helmroom-login-incoming/auth.json",
            "home/user/.claude/.helmroom-login-incoming/.credentials.json",
        ] {
            assert!(!is_synced_path(login), "{login}");
        }
        // The same names anywhere else are ordinary files.
        for ordinary in [
            "auth.json",
            "src/auth.json",
            "codex/auth.json",
            ".codex/config.toml",
            "notes/.credentials.json",
        ] {
            assert!(is_synced_path(ordinary), "{ordinary}");
        }

        // A guest that lists a login is not believed: it is never read back.
        let listed = "12 1700000000 600 ./.codex/auth.json\n12 1700000000 600 ./home/user/.claude/.credentials.json\n9 1700000000 600 ./.codex/.helmroom-login-sync\n7 1700000000 644 ./.codex/config.toml\n::helmroom-list-end\n";
        assert_eq!(
            parse_stat_lines(listed)
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec![".codex/config.toml"]
        );

        // And a login that lies in the shared folder on this machine is not sent into a guest with it.
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        for (folder, file) in [
            (".codex", "auth.json"),
            (".codex", "config.toml"),
            ("home/user/.claude", ".credentials.json"),
            ("home/user/.claude", "settings.json"),
        ] {
            std::fs::create_dir_all(root.join(folder)).expect("folder");
            std::fs::write(root.join(folder).join(file), "made up").expect("file");
        }
        let (files, skipped) = scan_host(root, SyncLimits::default());
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            vec![".codex/config.toml", "home/user/.claude/settings.json"]
        );
    }

    #[test]
    fn guest_listing_lines_are_parsed_and_hostile_names_dropped() {
        let text = "12 1700000000 644 ./notes.md\n0 1700000001 755 ./bin/run me.sh\n5 1 644 ./../escape\n5 1 644 /abs/path\n5 1 644 ./.git/hooks/pre-commit\nnot a line\n7 x 644 ./bad-time\n::helmroom-list-end\n";
        let files = parse_stat_lines(text);
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["bin/run me.sh", "notes.md"]
        );
        assert_eq!(files["notes.md"], (12, 1_700_000_000, false));
        assert_eq!(files["bin/run me.sh"], (0, 1_700_000_001, true));
    }

    /// Runs a guest script on this machine, optionally with a folder of stand-in tools in front of `PATH`.
    #[cfg(unix)]
    fn run_guest_script(script: &str, tools: Option<&Path>) -> String {
        let mut path = std::env::var("PATH").unwrap_or_default();
        if let Some(tools) = tools {
            path = format!("{}:{path}", tools.display());
        }
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .env("PATH", path)
            .output()
            .expect("sh");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).expect("utf8")
    }

    /// Writes an executable stand-in for `stat` into a new folder and returns the folder.
    #[cfg(unix)]
    fn stand_in_stat(body: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let tools = tempfile::tempdir().expect("tools");
        let stat = tools.path().join("stat");
        std::fs::write(&stat, body).expect("stat");
        std::fs::set_permissions(&stat, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        tools
    }

    /// A guest workspace with a plain file, a program, a link and folders that are never copied.
    #[cfg(unix)]
    fn guest_workspace() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("bin")).expect("bin");
        std::fs::create_dir_all(root.join("node_modules/x")).expect("nm");
        std::fs::create_dir_all(root.join(".git")).expect("git");
        std::fs::write(root.join("notes.md"), "twelve bytes").expect("notes");
        std::fs::write(root.join("bin/run me.sh"), "#!/bin/sh\n").expect("program");
        std::fs::set_permissions(
            root.join("bin/run me.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("chmod");
        std::fs::write(root.join("node_modules/x/i.js"), "x").expect("js");
        std::fs::write(root.join(".git/config"), "x").expect("config");
        std::os::unix::fs::symlink("/etc/passwd", root.join("link")).expect("link");
        dir
    }

    #[cfg(unix)]
    fn assert_listed_and_read(dir: &Path, tools: Option<&Path>) {
        let root = sh_quote(&dir.display().to_string());
        let listing = run_guest_script(&list_script(&root), tools);
        assert_eq!(listing.lines().last(), Some(LIST_END), "{listing}");
        let files = parse_stat_lines(&listing);
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["bin/run me.sh", "notes.md"],
            "{listing}"
        );
        let (size, mtime, executable) = files["notes.md"];
        assert_eq!((size, executable), (12, false));
        assert!(mtime > 1_600_000_000, "a time in seconds: {mtime}");
        assert!(
            files["bin/run me.sh"].2,
            "the program keeps its execute bit"
        );

        let names = [sh_quote("./notes.md"), sh_quote("./gone.txt")];
        let read = parse_stat_lines(&run_guest_script(&stat_script(&root, &names), tools));
        assert_eq!(read.len(), 1, "a missing file is left out: {read:?}");
        assert_eq!(read["notes.md"], files["notes.md"]);
    }

    // why: on Linux this is GNU `stat -c`, on macOS it is BSD `stat -f`; a guest may have either
    #[cfg(unix)]
    #[test]
    fn a_guest_workspace_is_listed_with_the_stat_this_machine_has() {
        let dir = guest_workspace();
        assert_listed_and_read(dir.path(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_guest_workspace_is_listed_with_a_bsd_stat() {
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|folder| folder.join("stat"))
            .find(|candidate| candidate.is_file())
            .expect("this machine has stat");
        // The stand-in refuses `-c`, as BSD does, and answers the two `-f` formats Helmroom sends.
        let tools = stand_in_stat(&format!(
            "#!/bin/sh\n[ \"$1\" = -f ] || {{ echo 'stat: illegal option -- c' >&2; exit 1; }}\ncase \"$2\" in\n  %z) fmt=%s ;;\n  '%z %m %Lp %N') fmt='%s %Y %a %n' ;;\n  *) echo \"stat: unexpected format $2\" >&2; exit 1 ;;\nesac\nshift 2\nexec {} -c \"$fmt\" \"$@\"\n",
            sh_quote(&real.display().to_string())
        ));
        let dir = guest_workspace();
        assert_listed_and_read(dir.path(), Some(tools.path()));
    }

    #[cfg(unix)]
    #[test]
    fn a_guest_without_a_usable_stat_is_reported_and_not_listed_as_empty() {
        let dir = guest_workspace();
        let root = sh_quote(&dir.path().display().to_string());
        // One that fails, and one that succeeds without printing a size, as GNU's `-f` does for a BSD format.
        for body in ["#!/bin/sh\nexit 1\n", "#!/bin/sh\necho '  File: \".\"'\n"] {
            let tools = stand_in_stat(body);
            let listing = run_guest_script(&list_script(&root), Some(tools.path()));
            assert_eq!(listing.trim(), LIST_NO_STAT, "{body}");
            let names = [sh_quote("./notes.md")];
            let read = run_guest_script(&stat_script(&root, &names), Some(tools.path()));
            assert!(parse_stat_lines(&read).is_empty(), "{body}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_host_scan_never_follows_links_and_skips_git_and_build_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret"), "id_rsa").expect("secret");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).expect("src");
        std::fs::create_dir_all(root.join(".git/hooks")).expect("git");
        std::fs::create_dir_all(root.join("node_modules/x")).expect("nm");
        std::fs::create_dir_all(root.join(".helmroom/messages")).expect("messages");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("main");
        std::fs::write(root.join(".gitignore"), "target").expect("ignore");
        std::fs::write(root.join(".git/hooks/pre-commit"), "#!/bin/sh").expect("hook");
        std::fs::write(root.join("node_modules/x/i.js"), "x").expect("js");
        std::fs::write(root.join(".helmroom/messages/m.md"), "prompt").expect("msg");
        std::os::unix::fs::symlink(outside.path().join("secret"), root.join("link")).expect("link");
        std::os::unix::fs::symlink(outside.path(), root.join("linkdir")).expect("linkdir");

        let (files, skipped) = scan_host(root, SyncLimits::default());
        assert!(skipped.is_empty());
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            vec![".gitignore", ".helmroom/messages/m.md", "src/main.rs"]
        );

        let tight = SyncLimits {
            max_file_bytes: 5,
            ..SyncLimits::default()
        };
        let (files, skipped) = scan_host(root, tight);
        assert!(files.is_empty());
        assert_eq!(skipped.len(), 3, "{skipped:?}");
    }
}
