//! Finds the workspace files an agent's tool calls name, from the tool call itself.
//!
//! The work for one line of output depends on the length of that line and never on how many files the
//! workspace holds. Whether a named path is a real file is checked once, when the run ends.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;

use helmroom_core::security::validate_shared_rel_path;
use serde_json::Value;

/// Lines longer than this are tool results carrying file contents, not tool calls.
const MAX_LINE_BYTES: usize = 256 * 1024;
/// Only the start of a long command or patch is read for paths.
const MAX_SCANNED_STRING_BYTES: usize = 32 * 1024;
const MAX_JSON_DEPTH: usize = 24;
const MAX_JSON_NODES: usize = 4_096;
const MAX_NEW_PATHS_PER_LINE: usize = 64;
/// Most distinct paths remembered for one run.
pub(crate) const MAX_PATHS_PER_RUN: usize = 2_048;

/// The paths one run's tool calls named, relative to its workspace folder.
#[derive(Debug)]
pub(crate) struct ObservedPaths {
    /// The workspace folder in each spelling a tool may use for it, with forward slashes and a trailing slash.
    roots: Vec<String>,
    paths: BTreeSet<String>,
}

impl ObservedPaths {
    /// Prepares to watch a run in `workdir`. Call it off the async path: it asks the disk for the folder's real path.
    pub(crate) fn new(workdir: &Path) -> Self {
        let mut roots = Vec::new();
        for path in [
            Some(workdir.to_path_buf()),
            std::fs::canonicalize(workdir).ok(),
        ]
        .into_iter()
        .flatten()
        {
            let mut root = path.to_string_lossy().replace('\\', "/");
            // why: Windows spells a resolved path with a `\\?\` prefix that no tool prints
            if let Some(share) = root.strip_prefix("//?/UNC/") {
                root = format!("//{share}");
            } else if let Some(stripped) = root.strip_prefix("//?/") {
                root = stripped.to_string();
            }
            while root.ends_with('/') {
                root.pop();
            }
            if root.is_empty() {
                continue;
            }
            root.push('/');
            // why: tools on Windows spell one drive as `C:/`, as `c:/` and, in Git Bash, as `/c/`
            let spellings = match root.as_bytes() {
                [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => {
                    let (upper, lower) = (
                        drive.to_ascii_uppercase() as char,
                        drive.to_ascii_lowercase() as char,
                    );
                    let rest = &root[3..];
                    vec![
                        format!("{upper}:/{rest}"),
                        format!("{lower}:/{rest}"),
                        format!("/{lower}/{rest}"),
                    ]
                }
                _ => vec![root],
            };
            for spelling in spellings {
                if !roots.contains(&spelling) {
                    roots.push(spelling);
                }
            }
        }
        // why: agents are told the folder through these variables and often spell paths with them
        for name in ["HELMROOM_SHARED_DIR", "CAPTAIN_SHARED_DIR"] {
            roots.push(format!("${name}/"));
            roots.push(format!("${{{name}}}/"));
        }
        Self {
            roots,
            paths: BTreeSet::new(),
        }
    }

    /// Paths named so far. Some name nothing on disk; the caller checks them when the run ends.
    pub(crate) fn candidates(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, rel: &str) -> bool {
        self.paths.contains(rel)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    /// Reads one line of harness output and remembers the paths its tool calls name.
    pub(crate) fn observe_line(&mut self, line: &str) {
        if self.paths.len() >= MAX_PATHS_PER_RUN || line.len() > MAX_LINE_BYTES {
            return;
        }
        let trimmed = line.trim_start();
        if !trimmed.starts_with('{') || !may_name_a_path(trimmed) {
            return;
        }
        let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        let mut found = Vec::new();
        let mut nodes = 0usize;
        self.collect(&frame, false, 0, &mut nodes, &mut found);
        for rel in found {
            if self.paths.len() >= MAX_PATHS_PER_RUN {
                break;
            }
            self.paths.insert(rel);
        }
    }

    fn collect(
        &self,
        value: &Value,
        names_paths: bool,
        depth: usize,
        nodes: &mut usize,
        found: &mut Vec<String>,
    ) {
        *nodes += 1;
        if depth > MAX_JSON_DEPTH
            || *nodes > MAX_JSON_NODES
            || found.len() >= MAX_NEW_PATHS_PER_LINE
        {
            return;
        }
        match value {
            Value::String(text) if names_paths => self.scan_text(text, found),
            Value::Array(items) => {
                for item in items {
                    self.collect(item, names_paths, depth + 1, nodes, found);
                }
            }
            Value::Object(map) => {
                for (key, inner) in map {
                    // why: an object under a path key is a nested tool input, and its own keys say which strings are paths
                    let scan = is_path_key(key) && !inner.is_object();
                    self.collect(inner, scan, depth + 1, nodes, found);
                }
            }
            _ => {}
        }
    }

    /// Pulls paths out of one path, command line, argument list or patch.
    fn scan_text(&self, text: &str, found: &mut Vec<String>) {
        let mut end = text.len().min(MAX_SCANNED_STRING_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut text: Cow<'_, str> = if text[..end].contains('\\') {
            Cow::Owned(text[..end].replace('\\', "/"))
        } else {
            Cow::Borrowed(&text[..end])
        };
        // why: a workspace folder with a space, a drive letter or a variable in its spelling is not one run of path characters, so it is looked for by name first. Each path found that way is then taken out of the text, or the pieces of the folder's own name would be read again as relative paths
        for root in &self.roots {
            if root.bytes().all(is_path_byte) {
                continue;
            }
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for (at, _) in text.match_indices(root.as_str()) {
                let rest = &text[at + root.len()..];
                let (plain, word) = path_extent(rest);
                if plain == word {
                    push_candidate(&rest[..plain], found);
                }
                spans.push((at, at + root.len() + word));
            }
            if spans.is_empty() {
                continue;
            }
            let mut bytes = std::mem::take(&mut text).into_owned().into_bytes();
            for (from, to) in spans {
                let to = to.min(bytes.len());
                bytes[from.min(to)..to].fill(b' ');
            }
            // why: each span starts and ends between characters, so the text is still valid
            text = Cow::Owned(String::from_utf8(bytes).unwrap_or_default());
        }
        for word in text.split(is_delimiter) {
            if word.starts_with('/') {
                // why: an absolute path is one word. Cut at a character no workspace file can have, such as the `~` of a Windows short name, its tail would read as a relative path
                if word.bytes().all(is_path_byte)
                    && let Some(rel) = self
                        .roots
                        .iter()
                        .find_map(|root| word.strip_prefix(root.as_str()))
                {
                    push_candidate(rel, found);
                }
                continue;
            }
            // why: a path that starts at a variable or at the home folder is not relative to the workspace
            if word.is_empty() || word.starts_with(['$', '~']) {
                continue;
            }
            for token in word.split(|c: char| !c.is_ascii() || !is_path_byte(c as u8)) {
                if token.is_empty() {
                    continue;
                }
                if token.starts_with('/') {
                    if let Some(rel) = self
                        .roots
                        .iter()
                        .find_map(|root| token.strip_prefix(root.as_str()))
                    {
                        push_candidate(rel, found);
                    }
                    continue;
                }
                // why: a lowercase word with no dot or slash is a program name or an option value far more often than a file
                if !token.contains(['/', '.']) && !looks_like_bare_file_name(token) {
                    continue;
                }
                push_candidate(token, found);
            }
        }
    }
}

/// Keys whose string values are paths, command lines, argument lists or patches.
fn is_path_key(key: &str) -> bool {
    let mut norm = String::with_capacity(key.len());
    for c in key.chars() {
        if c != '_' && c != '-' {
            norm.push(c.to_ascii_lowercase());
        }
    }
    matches!(
        norm.as_str(),
        "path"
            | "paths"
            | "file"
            | "files"
            | "filepath"
            | "filepaths"
            | "filename"
            | "filenames"
            | "targetpath"
            | "targetfile"
            | "absolutepath"
            | "relativepath"
            | "notebookpath"
            | "sourcepath"
            | "destinationpath"
            | "oldpath"
            | "newpath"
            | "dirpath"
            | "directory"
            | "dir"
            | "cwd"
            | "workdir"
            | "workingdirectory"
            | "uri"
            | "command"
            | "commandline"
            | "cmd"
            | "script"
            | "args"
            | "argv"
            | "arguments"
            | "parameters"
            | "input"
            | "patch"
            | "changes"
    )
}

/// A cheap test that skips the JSON parse for lines that cannot hold a tool call with a path in it.
fn may_name_a_path(line: &str) -> bool {
    [
        "input", "path", "Path", "command", "file", "File", "arg", "param", "cmd", "dir", "Dir",
        "cwd", "script", "patch", "changes", "uri",
    ]
    .iter()
    .any(|needle| line.contains(needle))
}

const fn is_path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/')
}

/// Characters that end a path in a command line, an argument list or a patch.
fn is_delimiter(c: char) -> bool {
    c.is_ascii_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | ';'
                | ','
                | ':'
                | '|'
                | '&'
                | '<'
                | '>'
                | '='
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
        )
}

/// How far a path runs from the start of `text`: first the bytes a workspace path can be made of, then the
/// bytes up to the next delimiter. The two differ when the path holds a character no workspace file can have.
fn path_extent(text: &str) -> (usize, usize) {
    let plain = text.bytes().take_while(|b| is_path_byte(*b)).count();
    let word = text.find(is_delimiter).unwrap_or(text.len());
    (plain, word)
}

fn looks_like_bare_file_name(token: &str) -> bool {
    token.len() >= 3 && token.as_bytes()[0].is_ascii_uppercase()
}

fn push_candidate(raw: &str, found: &mut Vec<String>) {
    if found.len() >= MAX_NEW_PATHS_PER_LINE {
        return;
    }
    let trimmed = raw.trim_start_matches("./").trim_end_matches(['/', '.']);
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || !trimmed.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return;
    }
    if let Ok(rel) = validate_shared_rel_path(trimmed)
        && !found.contains(&rel)
    {
        found.push(rel);
    }
}

#[cfg(test)]
#[path = "run_paths_tests.rs"]
mod tests;
