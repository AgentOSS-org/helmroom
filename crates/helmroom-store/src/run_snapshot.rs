//! A small, bounded record of a shared folder, taken when an agent run starts and compared when it ends.
//!
//! A run only needs to know which files changed while it ran. Keeping every path of a large checkout in
//! memory for the whole run, once per running agent, cost gigabytes; this keeps 24 bytes a file, stops at a
//! fixed number of files and a fixed time, and skips folders that hold toolchains and caches.

use std::collections::VecDeque;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use helmroom_core::security::validate_shared_rel_path;

use crate::db::is_ignored_workspace_dir;
use crate::scoped_fs::ScopedDir;

/// How far one walk of a shared folder may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSnapshotLimits {
    /// Most files recorded in one walk.
    pub max_files: usize,
    /// Most files recorded from a single folder, so one cache folder cannot use the whole allowance.
    pub max_files_per_dir: usize,
    /// Most folders entered in one walk.
    pub max_dirs: usize,
    /// Longest one walk may take.
    pub time_budget: Duration,
}

impl RunSnapshotLimits {
    /// Limits for the walk before and after every agent run.
    pub const DEFAULT: Self = Self {
        max_files: 50_000,
        max_files_per_dir: 2_000,
        max_dirs: 20_000,
        time_budget: Duration::from_millis(1_500),
    };
}

impl Default for RunSnapshotLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

const MAX_DEPTH: usize = 64;
/// Files written in the same second a run started count as written by it.
const CLOCK_SLACK_SECS: i64 = 2;

/// A file a run created or changed, as found on disk after the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunChangedFile {
    pub path: String,
    pub size_bytes: u64,
    pub mtime: i64,
}

/// What a shared folder looked like at one moment, without the paths.
#[derive(Debug, Clone)]
pub struct RunDiskSnapshot {
    // why: sorted by path hash, so a lookup is a binary search and the whole record is one allocation
    entries: Vec<FileMark>,
    complete: bool,
    taken_at: i64,
    limits: RunSnapshotLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileMark {
    path_hash: u64,
    size_bytes: u64,
    mtime: i64,
}

/// What changed in a shared folder between a snapshot and now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunDiskChanges {
    /// Files that are new or whose size or modification time differs, in the order the walk met them.
    pub changed: Vec<RunChangedFile>,
    /// Files of the snapshot that the second walk did not find. Zero when either walk stopped early.
    pub removed: usize,
    /// Both walks saw the whole folder, so `changed` and `removed` are exact.
    pub complete: bool,
}

impl RunDiskChanges {
    /// Whether recorded files of this folder should be checked against the disk: something was removed, or
    /// the walks stopped early and cannot tell.
    #[must_use]
    pub const fn may_have_removed(&self) -> bool {
        self.removed > 0 || !self.complete
    }
}

impl RunDiskSnapshot {
    /// Walks `root` with the default limits.
    #[must_use]
    pub fn capture(root: &Path) -> Self {
        Self::capture_with(root, RunSnapshotLimits::DEFAULT)
    }

    #[must_use]
    pub fn capture_with(root: &Path, limits: RunSnapshotLimits) -> Self {
        let taken_at = unix_now();
        let mut entries = Vec::new();
        let complete = walk_run_files(root, limits, |rel, size_bytes, mtime| {
            entries.push(FileMark {
                path_hash: hash_path(rel),
                size_bytes,
                mtime,
            });
        });
        entries.sort_unstable_by_key(|mark| mark.path_hash);
        entries.shrink_to_fit();
        Self {
            entries,
            complete,
            taken_at,
            limits,
        }
    }

    /// Number of files recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether the walk saw the whole folder.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.complete
    }

    /// Bytes of memory this snapshot holds while a run is in flight.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<FileMark>()
    }

    /// Walks `root` again and reports what is different from this snapshot.
    ///
    /// When the snapshot stopped early, a file it does not know is reported only if it was modified after the
    /// snapshot was taken, because it may simply lie past the point where the first walk stopped.
    #[must_use]
    pub fn changes_since(&self, root: &Path) -> RunDiskChanges {
        let mut seen = vec![false; self.entries.len()];
        let mut changed = Vec::new();
        let fresh_after = self.taken_at.saturating_sub(CLOCK_SLACK_SECS);
        let walk_complete = walk_run_files(root, self.limits, |rel, size_bytes, mtime| {
            let is_changed = match self.find(hash_path(rel)) {
                Some(index) => {
                    seen[index] = true;
                    let mark = self.entries[index];
                    mark.size_bytes != size_bytes || mark.mtime != mtime
                }
                None => self.complete || mtime >= fresh_after,
            };
            if is_changed {
                changed.push(RunChangedFile {
                    path: rel.to_string(),
                    size_bytes,
                    mtime,
                });
            }
        });
        let complete = self.complete && walk_complete;
        let removed = if complete {
            seen.iter().filter(|seen| !**seen).count()
        } else {
            0
        };
        RunDiskChanges {
            changed,
            removed,
            complete,
        }
    }

    fn find(&self, path_hash: u64) -> Option<usize> {
        self.entries
            .binary_search_by_key(&path_hash, |mark| mark.path_hash)
            .ok()
    }
}

/// Keeps the paths that name a file a run could have read: a regular file inside `root`, not behind a link
/// and not in a hidden or generated folder. Each path costs a few stat calls and no folder is listed.
#[must_use]
pub fn existing_run_files<'a>(
    root: &Path,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let Ok(dir) = ScopedDir::open(root) else {
        return Vec::new();
    };
    candidates
        .into_iter()
        .filter_map(|raw| {
            let rel = validate_shared_rel_path(raw).ok()?;
            let mut parts = rel.split('/').peekable();
            while let Some(part) = parts.next() {
                let is_folder = parts.peek().is_some();
                if part.starts_with('.') || (is_folder && is_ignored_workspace_dir(part)) {
                    return None;
                }
            }
            dir.is_plain_file(&rel).then_some(rel)
        })
        .collect()
}

/// Folders that hold toolchains, package stores and caches. A run is never the author of what is in them,
/// and one of them can hold more files than the rest of a workspace together.
// why: this list is only for run snapshots; workspace browsing still shows these folders
fn is_run_noise_dir(name: &str) -> bool {
    is_ignored_workspace_dir(name)
        || matches!(
            name,
            "dist-server"
                | "site-packages"
                | "pyenv"
                | "toolchain"
                | "toolchains"
                | "rustup"
                | "cargo-home"
                | "registry"
                | "corpus"
                | "cache"
                | "caches"
                | "tmp"
                | "chunks"
                | "ranges"
                | "bloodshot"
        )
}

/// Calls `visit` with the relative path, size and modification time of each file under `root`, nearest
/// folders first, and returns whether the whole folder was seen.
fn walk_run_files(
    root: &Path,
    limits: RunSnapshotLimits,
    mut visit: impl FnMut(&str, u64, i64),
) -> bool {
    if !root.is_dir() {
        return true;
    }
    let started = Instant::now();
    let mut complete = true;
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut visited = 0usize;
    let mut queue: VecDeque<(PathBuf, String, usize)> =
        VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
    'walk: while let Some((dir, prefix, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files_in_dir = 0usize;
        for entry in entries.flatten() {
            visited += 1;
            // why: the clock is read once every few hundred entries, not once a file
            if visited.is_multiple_of(256) && started.elapsed() >= limits.time_budget {
                complete = false;
                break 'walk;
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            // why: the folder listing already says what each entry is, so only files that will be recorded cost a stat call
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            if kind.is_dir() {
                if is_run_noise_dir(name)
                    || depth >= MAX_DEPTH
                    || validate_shared_rel_path(&rel).is_err()
                {
                    continue;
                }
                if dirs >= limits.max_dirs {
                    complete = false;
                    continue;
                }
                dirs += 1;
                queue.push_back((entry.path(), rel, depth + 1));
            } else if kind.is_file() {
                let Ok(clean_rel) = validate_shared_rel_path(&rel) else {
                    continue;
                };
                if files_in_dir >= limits.max_files_per_dir {
                    complete = false;
                    continue;
                }
                if files >= limits.max_files {
                    complete = false;
                    break 'walk;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                files += 1;
                files_in_dir += 1;
                visit(&clean_rel, meta.len(), mtime_secs(&meta));
            }
        }
    }
    complete
}

fn mtime_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn hash_path(rel: &str) -> u64 {
    // why: `DefaultHasher::new` always starts from the same keys, so both walks of one run hash a path alike
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rel.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
#[path = "run_snapshot_tests.rs"]
mod tests;
