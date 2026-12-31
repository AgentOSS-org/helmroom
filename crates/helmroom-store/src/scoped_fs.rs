//! Opens files below a directory through a handle to that directory, so no path can lead out of it.
// why: checking a path and then opening it by name leaves a moment in which a folder can be swapped for a link; resolving every part from an open directory handle has no such moment, on Linux, macOS and Windows alike

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, OpenOptions};

const MAX_LINK_REWRITES: usize = 16;

/// Why a path below a scoped directory was refused or could not be used.
#[derive(Debug)]
pub(crate) enum ScopedFsError {
    /// The path is not a plain relative path: it is absolute, has `..`, a drive letter, a backslash or a NUL byte.
    InvalidPath,
    /// The path leads out of the directory, through `..` or through a link.
    Escape,
    /// A part of the path is a link where this operation accepts none.
    Symlink,
    NotFound,
    /// The path names something other than a regular file.
    NotRegular,
    /// A part of the path that must be a folder is something else.
    NotDirectory,
    AlreadyExists,
    Io(io::Error),
}

impl ScopedFsError {
    /// True when the path was refused for leaving the directory or passing through a link.
    pub(crate) fn is_refusal(&self) -> bool {
        matches!(self, Self::InvalidPath | Self::Escape | Self::Symlink)
    }
}

impl std::fmt::Display for ScopedFsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("path is not a plain relative path"),
            Self::Escape => f.write_str("path leads out of the directory"),
            Self::Symlink => f.write_str("path passes through a symlink"),
            Self::NotFound => f.write_str("not found"),
            Self::NotRegular => f.write_str("not a regular file"),
            Self::NotDirectory => f.write_str("a part of the path is not a folder"),
            Self::AlreadyExists => f.write_str("already exists"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

fn classify(err: io::Error) -> ScopedFsError {
    match err.kind() {
        // why: cap-std reports a path that leaves the directory as a made-up "permission denied" with no OS error code, while a real permission problem carries one
        io::ErrorKind::PermissionDenied if err.raw_os_error().is_none() => ScopedFsError::Escape,
        io::ErrorKind::NotFound => ScopedFsError::NotFound,
        io::ErrorKind::AlreadyExists => ScopedFsError::AlreadyExists,
        io::ErrorKind::NotADirectory => ScopedFsError::NotDirectory,
        _ => ScopedFsError::Io(err),
    }
}

/// Refuses anything that is not a plain relative forward-slash path, the same way on every platform.
fn plain_rel(rel: &str) -> Result<&Path, ScopedFsError> {
    // why: Windows interprets `:` in any segment as a drive prefix (`a/C:`) or NTFS alternate data stream (`foo:bar`)
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains(['\\', '\0', ':'])
        || rel.split('/').any(|part| part.is_empty() || part == "..")
    {
        return Err(ScopedFsError::InvalidPath);
    }
    Ok(Path::new(rel))
}

fn push_parts(out: &mut VecDeque<OsString>, path: &Path) -> Result<(), ScopedFsError> {
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push_back(name.to_os_string()),
            Component::ParentDir => out.push_back(OsString::from("..")),
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return Err(ScopedFsError::Escape),
        }
    }
    Ok(())
}

/// A regular file opened below a scoped directory, with what its handle says about it.
#[derive(Debug)]
pub(crate) struct OpenedFile {
    pub(crate) file: std::fs::File,
    pub(crate) len: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) executable: bool,
}

impl OpenedFile {
    pub(crate) fn mtime_secs(&self) -> i64 {
        self.modified
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
    }

    pub(crate) fn mtime_nanos(&self) -> u128 {
        self.modified
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos())
    }

    /// Reads at most `limit` bytes from the start of the file.
    pub(crate) fn read_prefix(self, limit: u64) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let mut buf = Vec::new();
        self.file.take(limit).read_to_end(&mut buf)?;
        Ok(buf)
    }

    #[cfg(test)]
    pub(crate) fn read_all(self) -> io::Result<Vec<u8>> {
        self.read_prefix(u64::MAX)
    }
}

/// One entry of a folder listing. Links are never listed.
#[derive(Debug)]
pub(crate) struct ScopedEntry {
    pub(crate) name: String,
    /// Only ever true in a listing that asked for links.
    pub(crate) is_symlink: bool,
    pub(crate) is_dir: bool,
    pub(crate) len: u64,
    pub(crate) mtime_secs: i64,
    pub(crate) executable: bool,
}

/// A directory held open as a capability: paths are resolved from the handle, never from the root of the filesystem.
#[derive(Debug)]
pub(crate) struct ScopedDir {
    dir: Dir,
    real_root: PathBuf,
    // why: OS path aliases (such as macOS `/var` -> `/private/var` or Windows `\\?\C:\` -> `C:\`) mean an absolute intra-workspace symlink may spell the same directory differently than `canonicalize`; stripping an alias only yields a relative path that is still opened strictly through `self.dir`
    alias_roots: Vec<PathBuf>,
}

impl ScopedDir {
    /// Opens an existing directory. Links on the way to it are followed, because the directory itself is ours; only what lies below it is untrusted.
    pub(crate) fn open(root: &Path) -> Result<Self, ScopedFsError> {
        let real_root = std::fs::canonicalize(root).map_err(classify)?;
        let dir = Dir::open_ambient_dir(&real_root, ambient_authority()).map_err(classify)?;
        let mut alias_roots = Vec::new();
        if root.is_absolute() && root != real_root {
            alias_roots.push(root.to_path_buf());
        }
        #[cfg(target_os = "macos")]
        {
            for (real_prefix, alias_prefix) in [("/private/var", "/var"), ("/private/tmp", "/tmp")]
            {
                if let Ok(rest) = real_root.strip_prefix(real_prefix) {
                    let alias = Path::new(alias_prefix).join(rest);
                    if alias != real_root && !alias_roots.contains(&alias) {
                        alias_roots.push(alias);
                    }
                }
            }
        }
        #[cfg(windows)]
        {
            if let Some(s) = real_root.to_str()
                && let Some(stripped) = s.strip_prefix(r"\\?\")
                && !stripped.starts_with("UNC\\")
            {
                let alias = PathBuf::from(stripped);
                if alias != real_root && !alias_roots.contains(&alias) {
                    alias_roots.push(alias);
                }
            }
        }
        Ok(Self {
            dir,
            real_root,
            alias_roots,
        })
    }

    /// Creates the directory when it is missing, then opens it.
    pub(crate) fn create(root: &Path) -> Result<Self, ScopedFsError> {
        std::fs::create_dir_all(root).map_err(classify)?;
        Self::open(root)
    }

    /// The directory's own path with every link above it resolved.
    pub(crate) fn real_root(&self) -> &Path {
        &self.real_root
    }

    /// Opens a regular file for reading. A link as the last part is refused; links above it are followed only while they stay inside.
    pub(crate) fn open_regular(&self, rel: &str) -> Result<OpenedFile, ScopedFsError> {
        let path = plain_rel(rel)?;
        self.with_local_links(path, false, |p| open_regular_in(&self.dir, p))
    }

    /// The real path of a file below this directory, for handing to a program that needs a path.
    pub(crate) fn real_path(&self, rel: &str) -> Result<PathBuf, ScopedFsError> {
        let path = plain_rel(rel)?;
        self.with_local_links(path, false, |p| {
            let inside = self.dir.canonicalize(p).map_err(classify)?;
            Ok(self.real_root.join(inside))
        })
    }

    /// Writes a file, creating the folders above it. Links are followed only while they stay inside.
    pub(crate) fn write(&self, rel: &str, bytes: &[u8]) -> Result<(), ScopedFsError> {
        let path = plain_rel(rel)?;
        self.with_local_links(path, true, |p| {
            match self.dir.write(p, bytes) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                other => return other.map_err(classify),
            }
            if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                self.dir.create_dir_all(parent).map_err(classify)?;
            }
            self.dir.write(p, bytes).map_err(classify)
        })
    }

    /// Creates a folder and the folders above it. Links are followed only while they stay inside.
    pub(crate) fn create_dir_all(&self, rel: &str) -> Result<(), ScopedFsError> {
        let path = plain_rel(rel)?;
        self.with_local_links(path, true, |p| match self.dir.create_dir_all(p) {
            Ok(()) => Ok(()),
            // why: creating a folder over a link answers "already exists" instead of saying where the link leads
            Err(err) => match self.dir.metadata(p).map_err(classify) {
                Err(ScopedFsError::Escape) => Err(ScopedFsError::Escape),
                Ok(meta) if meta.is_dir() => Ok(()),
                _ => Err(classify(err)),
            },
        })
    }

    /// Says whether nothing exists at the path. A link counts as existing, whatever it points to.
    pub(crate) fn is_missing(&self, rel: &str) -> Result<bool, ScopedFsError> {
        let path = plain_rel(rel)?;
        match self.dir.symlink_metadata(path) {
            Ok(_) => Ok(false),
            Err(err) => match classify(err) {
                ScopedFsError::NotFound | ScopedFsError::NotDirectory => Ok(true),
                other => Err(other),
            },
        }
    }

    /// Says whether a regular file is at the path with only real folders, no links, on the way to it.
    pub(crate) fn is_plain_file(&self, rel: &str) -> bool {
        let Ok(path) = plain_rel(rel) else {
            return false;
        };
        let mut prefix = PathBuf::new();
        let mut parts = path.components().peekable();
        while let Some(part) = parts.next() {
            prefix.push(part);
            let Ok(meta) = self.dir.symlink_metadata(&prefix) else {
                return false;
            };
            if parts.peek().is_none() {
                return meta.is_file();
            }
            if !meta.is_dir() {
                return false;
            }
        }
        false
    }

    /// Says whether a folder is at the path. Links are followed only while they stay inside.
    pub(crate) fn is_dir(&self, rel: &str) -> bool {
        let Ok(path) = plain_rel(rel) else {
            return false;
        };
        self.with_local_links(path, true, |p| self.dir.metadata(p).map_err(classify))
            .is_ok_and(|meta| meta.is_dir())
    }

    /// Lists a folder (`""` for this directory itself), leaving out links and names that are not UTF-8.
    pub(crate) fn list(&self, rel_dir: &str) -> Result<Vec<ScopedEntry>, ScopedFsError> {
        let path = if rel_dir.is_empty() {
            Path::new(".")
        } else {
            plain_rel(rel_dir)?
        };
        self.with_local_links(path, true, |p| list_entries(&self.dir, p, false))
    }

    /// Opens a regular file for reading, refusing a link anywhere on the path.
    pub(crate) fn open_regular_strict(&self, rel: &str) -> Result<OpenedFile, ScopedFsError> {
        let (parent, name) = self.descend_strict(rel, false)?;
        open_regular_in(&parent, Path::new(&name))
    }

    /// Writes a file, creating the folders above it and refusing a link anywhere on the path.
    /// With `exclusive`, an existing file is an error instead of being replaced.
    /// On Unix the file gets `mode` when one is given.
    pub(crate) fn write_strict(
        &self,
        rel: &str,
        bytes: &[u8],
        exclusive: bool,
        mode: Option<u32>,
    ) -> Result<(), ScopedFsError> {
        let (parent, name) = self.descend_strict(rel, true)?;
        let mut opts = OpenOptions::new();
        opts.write(true).follow(FollowSymlinks::No);
        if exclusive {
            opts.create_new(true);
        } else {
            opts.create(true).truncate(true);
        }
        let file = match parent.open_with(&name, &opts) {
            Ok(file) => file,
            Err(err) => return Err(leaf_error(&parent, Path::new(&name), err)),
        };
        let mut file = file.into_std();
        file.write_all(bytes).map_err(classify)?;
        set_mode(&file, mode).map_err(classify)
    }

    /// Removes a regular file, refusing a link anywhere on the path, the file itself included.
    pub(crate) fn remove_file_strict(&self, rel: &str) -> Result<(), ScopedFsError> {
        let (parent, name) = self.descend_strict(rel, false)?;
        let meta = parent.symlink_metadata(&name).map_err(classify)?;
        if meta.file_type().is_symlink() {
            return Err(ScopedFsError::Symlink);
        }
        if !meta.is_file() {
            return Err(ScopedFsError::NotRegular);
        }
        parent.remove_file(&name).map_err(classify)
    }

    /// Lists a folder, refusing a link anywhere on the path to it. Links inside it are left out unless `with_links` is set.
    pub(crate) fn list_strict(
        &self,
        rel_dir: &str,
        with_links: bool,
    ) -> Result<Vec<ScopedEntry>, ScopedFsError> {
        list_entries(&self.strict_dir(rel_dir)?, Path::new("."), with_links)
    }

    /// Let a bounded scan stop before collecting or statting the entire directory.
    pub(crate) fn entries_strict(
        &self,
        rel_dir: &str,
    ) -> Result<cap_std::fs::ReadDir, ScopedFsError> {
        self.strict_dir(rel_dir)?.entries().map_err(classify)
    }

    fn strict_dir(&self, rel_dir: &str) -> Result<Dir, ScopedFsError> {
        if rel_dir.is_empty() {
            self.dir.try_clone().map_err(classify)
        } else {
            let (parent, name) = self.descend_strict(rel_dir, false)?;
            open_dir_strict(&parent, &name)
        }
    }

    /// Makes sure a folder exists with no link anywhere on the path, creating it and the folders above it when `create` is set.
    /// On Unix the folder gets `mode` when one is given.
    pub(crate) fn ensure_dir_strict(
        &self,
        rel_dir: &str,
        create: bool,
        mode: Option<u32>,
    ) -> Result<(), ScopedFsError> {
        let (parent, name) = self.descend_strict(rel_dir, create)?;
        let dir = match open_dir_strict(&parent, &name) {
            Err(ScopedFsError::NotFound) if create => {
                match parent.create_dir(&name) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(classify(err)),
                }
                open_dir_strict(&parent, &name)?
            }
            other => other?,
        };
        set_dir_mode(&dir, mode).map_err(classify)
    }

    /// Removes a folder below this directory with everything in it, refusing a link anywhere on the path, the folder itself included.
    pub(crate) fn remove_dir_all_strict(&self, rel_dir: &str) -> Result<(), ScopedFsError> {
        let (parent, name) = self.descend_strict(rel_dir, false)?;
        let dir = open_dir_strict(&parent, &name)?;
        // why: removing through the opened handle deletes the folder we checked, not whatever now carries its name
        dir.remove_open_dir_all().map_err(classify)
    }

    /// Removes a folder below this directory when it is empty. Fails otherwise.
    pub(crate) fn remove_empty_dir_strict(&self, rel_dir: &str) -> Result<(), ScopedFsError> {
        let (parent, name) = self.descend_strict(rel_dir, false)?;
        let meta = parent.symlink_metadata(&name).map_err(classify)?;
        if meta.file_type().is_symlink() {
            return Err(ScopedFsError::Symlink);
        }
        parent.remove_dir(&name).map_err(classify)
    }

    /// Says what a link below this directory leads to: `Ok(true)` when it stays inside, `Err(Escape)` when it leaves.
    pub(crate) fn link_stays_inside(&self, rel: &str) -> Result<bool, ScopedFsError> {
        let path = plain_rel(rel)?;
        self.with_local_links(path, true, |p| {
            self.dir.metadata(p).map(|_| true).map_err(classify)
        })
    }

    /// Walks to the folder that holds the last part of `rel`, opening each folder from the one before without following links.
    fn descend_strict(&self, rel: &str, create: bool) -> Result<(Dir, OsString), ScopedFsError> {
        let path = plain_rel(rel)?;
        let mut parts: Vec<OsString> = Vec::new();
        for part in path.components() {
            match part {
                Component::Normal(name) => parts.push(name.to_os_string()),
                Component::CurDir => {}
                _ => return Err(ScopedFsError::InvalidPath),
            }
        }
        let Some(name) = parts.pop() else {
            return Err(ScopedFsError::InvalidPath);
        };
        let mut cur = self.dir.try_clone().map_err(classify)?;
        for part in &parts {
            cur = match open_dir_strict(&cur, part) {
                Err(ScopedFsError::NotFound) if create => {
                    match cur.create_dir(part) {
                        Ok(()) => {}
                        // why: someone else creating the same folder at the same time is fine
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(err) => return Err(classify(err)),
                    }
                    open_dir_strict(&cur, part)?
                }
                other => other?,
            };
        }
        Ok((cur, name))
    }

    /// Runs `op` on the path, and once more with absolute links rewritten when the first try was refused as leaving the directory.
    // why: cap-std refuses every absolute link target, yet agents link to places in their own workspace by absolute path; a rewritten path is still opened through the handle, so it cannot leave either
    fn with_local_links<T>(
        &self,
        path: &Path,
        follow_last: bool,
        op: impl Fn(&Path) -> Result<T, ScopedFsError>,
    ) -> Result<T, ScopedFsError> {
        match op(path) {
            Err(ScopedFsError::Escape) => {
                let local = self.localize(path, follow_last)?;
                if local == path {
                    return Err(ScopedFsError::Escape);
                }
                op(&local)
            }
            other => other,
        }
    }

    /// Rewrites absolute links that point back inside this directory into paths relative to it.
    fn localize(&self, path: &Path, follow_last: bool) -> Result<PathBuf, ScopedFsError> {
        let mut pending = VecDeque::new();
        push_parts(&mut pending, path)?;
        let mut done = PathBuf::new();
        let mut rewrites = 0;
        while let Some(part) = pending.pop_front() {
            let candidate = done.join(&part);
            if pending.is_empty() && !follow_last {
                done = candidate;
                break;
            }
            let is_link = self
                .dir
                .symlink_metadata(&candidate)
                .is_ok_and(|meta| meta.file_type().is_symlink());
            let target = if is_link {
                self.dir.read_link_contents(&candidate).map_err(classify)?
            } else {
                PathBuf::new()
            };
            // why: cap-std follows relative links itself, and refuses the ones that leave
            if !target.is_absolute() {
                done = candidate;
                continue;
            }
            rewrites += 1;
            let inside = target
                .strip_prefix(&self.real_root)
                .ok()
                .or_else(|| {
                    self.alias_roots
                        .iter()
                        .find_map(|alias| target.strip_prefix(alias).ok())
                })
                .ok_or(ScopedFsError::Escape)?;
            if rewrites > MAX_LINK_REWRITES {
                return Err(ScopedFsError::Escape);
            }
            let mut next = VecDeque::new();
            push_parts(&mut next, inside)?;
            next.append(&mut pending);
            pending = next;
            done = PathBuf::new();
        }
        if done.as_os_str().is_empty() {
            done.push(".");
        }
        Ok(done)
    }
}

fn list_entries(
    dir: &Dir,
    path: &Path,
    with_links: bool,
) -> Result<Vec<ScopedEntry>, ScopedFsError> {
    let mut out = Vec::new();
    for entry in dir.read_dir(path).map_err(classify)? {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        let is_symlink = meta.file_type().is_symlink();
        if is_symlink && !with_links {
            continue;
        }
        if !(is_symlink || meta.is_dir() || meta.is_file()) {
            continue;
        }
        out.push(ScopedEntry {
            name,
            is_symlink,
            is_dir: meta.is_dir(),
            len: meta.len(),
            mtime_secs: mtime_secs(&meta),
            executable: is_executable(&meta),
        });
    }
    Ok(out)
}

fn open_dir_strict(parent: &Dir, name: &OsString) -> Result<Dir, ScopedFsError> {
    match parent.open_dir_nofollow(name) {
        Ok(dir) => Ok(dir),
        Err(err) => Err(match parent.symlink_metadata(name) {
            Ok(meta) if meta.file_type().is_symlink() => ScopedFsError::Symlink,
            Ok(meta) if !meta.is_dir() => ScopedFsError::NotDirectory,
            _ => classify(err),
        }),
    }
}

fn open_regular_in(dir: &Dir, path: &Path) -> Result<OpenedFile, ScopedFsError> {
    let mut opts = OpenOptions::new();
    // why: without nonblock, opening a named pipe an agent left behind would wait for a writer forever
    opts.read(true).follow(FollowSymlinks::No).nonblock(true);
    let file = match dir.open_with(path, &opts) {
        Ok(file) => file,
        Err(err) => return Err(leaf_error(dir, path, err)),
    };
    let meta = file.metadata().map_err(classify)?;
    if !meta.is_file() {
        return Err(ScopedFsError::NotRegular);
    }
    Ok(OpenedFile {
        len: meta.len(),
        modified: meta
            .modified()
            .ok()
            .map(cap_std::time::SystemTime::into_std),
        executable: is_executable(&meta),
        file: file.into_std(),
    })
}

/// Names the reason an open of the last path part failed, which differs by platform for links and folders.
fn leaf_error(dir: &Dir, path: &Path, err: io::Error) -> ScopedFsError {
    match classify(err) {
        ScopedFsError::Io(err) => match dir.symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => ScopedFsError::Symlink,
            Ok(meta) if !meta.is_file() => ScopedFsError::NotRegular,
            _ => ScopedFsError::Io(err),
        },
        other => other,
    }
}

fn mtime_secs(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.into_std().duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

#[cfg(unix)]
fn is_executable(meta: &Metadata) -> bool {
    use cap_std::fs::PermissionsExt;
    (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_mode(file: &std::fs::File, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match mode {
        Some(mode) => file.set_permissions(std::fs::Permissions::from_mode(mode)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn set_mode(_file: &std::fs::File, _mode: Option<u32>) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_dir_mode(dir: &Dir, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match mode {
        // why: "." of an opened folder is that folder, so the mode lands on the one that was checked
        Some(mode) => dir.set_permissions(
            ".",
            cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(mode)),
        ),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn set_dir_mode(_dir: &Dir, _mode: Option<u32>) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "scoped_fs_tests.rs"]
mod tests;
