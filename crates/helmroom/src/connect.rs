//! Adds Helmroom to the AI clients on this computer, only after somebody asked for it.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use clap::ValueEnum;
use helmroom_core::platform::user_home_dir;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::process::Command;

use crate::config::{Mode, replace_file};
use crate::moment::in_home;
use crate::scan;

const NAME: &str = "helmroom";
const CURSOR_FILE: &str = ".cursor/mcp.json";
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Client {
    ClaudeCode,
    Codex,
    Cursor,
}

impl Client {
    pub const ALL: [Self; 3] = [Self::ClaudeCode, Self::Codex, Self::Cursor];

    pub const fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
        }
    }

    const fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }

    fn path(self) -> Option<PathBuf> {
        scan::search_folders()
            .iter()
            .map(|folder| folder.join(self.program()))
            .find(|path| scan::is_program(path))
    }

    /// Whether this client is on this computer.
    pub fn is_here(self) -> bool {
        let has_folder = || {
            user_home_dir().is_some_and(|home| home.join(".cursor").is_dir())
                || (cfg!(target_os = "macos") && Path::new("/Applications/Cursor.app").is_dir())
        };
        self.path().is_some() || (self == Self::Cursor && has_folder())
    }

    /// What its own program is told. Cursor has a file instead.
    fn arguments(self, mcp: &str) -> Vec<&str> {
        match self {
            // why: without a scope Claude Code would know Helmroom in this one folder only
            Self::ClaudeCode => vec![
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "http",
                NAME,
                mcp,
            ],
            Self::Codex => vec!["mcp", "add", NAME, "--url", mcp],
            Self::Cursor => vec![],
        }
    }

    /// What to do by hand where the automatic way failed, ready to paste.
    pub fn by_hand(self, mcp: &str) -> String {
        if self == Self::Cursor {
            let entry = json!({ "mcpServers": { NAME: { "url": mcp } } });
            return format!("add to ~/{CURSOR_FILE}: {entry}");
        }
        let mut words = vec![self.program().to_string()];
        words.extend(self.arguments(mcp).into_iter().map(quoted));
        words.join(" ")
    }

    pub async fn connect(self, mcp: &str) -> Result<(), String> {
        if self == Self::Cursor {
            let home = user_home_dir().ok_or("cannot find your home folder")?;
            return add_to_file(&home.join(CURSOR_FILE), mcp);
        }
        let program = self
            .path()
            .ok_or_else(|| format!("{} is not on this computer any more", self.program()))?;
        let Err(why) = run(&program, &self.arguments(mcp)).await else {
            return Ok(());
        };
        // why: Claude Code refuses a name that it has. That is fine if it has this very address
        if self == Self::ClaudeCode && why.contains("already exists") {
            let known = run(&program, &["mcp", "get", NAME])
                .await
                .unwrap_or_default();
            if known.split_whitespace().any(|word| word == mcp) {
                return Ok(());
            }
            return Err(
                "it knows another 'helmroom'; first run: claude mcp remove helmroom".into(),
            );
        }
        Err(why)
    }
}

fn quoted(word: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    if word.chars().all(is_plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Runs a program and returns what it said, or the last line of its complaint.
async fn run(program: &Path, arguments: &[&str]) -> Result<String, String> {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    let command = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(PATIENCE, command).await {
        Err(_) => Err(format!(
            "{name} did not finish in {} seconds",
            PATIENCE.as_secs()
        )),
        Ok(Err(err)) => Err(format!("cannot run {name}: {err}")),
        Ok(Ok(output)) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(Ok(output)) => {
            let said = [&output.stderr, &output.stdout]
                .map(|raw| String::from_utf8_lossy(raw).trim().to_string());
            let said = said.iter().find_map(|text| text.lines().last());
            Err(said.unwrap_or("it did not say why").to_string())
        }
    }
}

/// A JSON object whose fields keep their order, and whose values keep every byte they were written with.
// why: `serde_json::Map` sorts the fields. Its `preserve_order` feature would change that for the daemon too, which is built together with this program
#[derive(Default)]
struct Fields(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Fields;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        from.deserialize_map(Reader)
    }
}

impl Fields {
    fn get(&self, name: &str) -> Option<&RawValue> {
        let field = self.0.iter().find(|(known, _)| known == name);
        field.map(|(_, value)| &**value)
    }

    fn set(&mut self, name: &str, value: Box<RawValue>) {
        match self.0.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value,
            None => self.0.push((name.to_string(), value)),
        }
    }

    /// As JSON with one field in each line, `depth` steps deep in the file it goes into.
    fn text(&self, depth: usize) -> Result<Box<RawValue>, serde_json::Error> {
        let outer = "  ".repeat(depth);
        let lines = self.0.iter().map(|(name, value)| {
            serde_json::to_string(name).map(|name| format!("{outer}  {name}: {}", value.get()))
        });
        let lines = lines.collect::<Result<Vec<_>, _>>()?.join(",\n");
        RawValue::from_string(format!("{{\n{lines}\n{outer}}}"))
    }
}

/// Adds Helmroom to a settings file of Cursor and leaves everything else in it alone.
fn add_to_file(path: &Path, mcp: &str) -> Result<(), String> {
    let name = in_home(path);
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("cannot read {name}: {err}")),
    };
    let text = if text.trim().is_empty() { "{}" } else { &text };
    // why: Cursor also reads comments, which would be lost here
    if serde_json::from_str::<Value>(text).is_err() {
        return Err(format!("{name} is not plain JSON, so it was left alone"));
    }
    let odd = |_| format!("{name} has an unknown form, so it was left alone");
    let mut settings: Fields = serde_json::from_str(text).map_err(odd)?;
    let mut servers: Fields = match settings.get("mcpServers") {
        Some(servers) => serde_json::from_str(servers.get()).map_err(odd)?,
        None => Fields::default(),
    };
    let wanted = json!({ "url": mcp });
    let known = servers.get(NAME);
    if known.is_some_and(|known| serde_json::from_str(known.get()).ok() == Some(wanted.clone())) {
        return Ok(());
    }
    let mut merge = || {
        let mut entry = Fields::default();
        entry.set("url", serde_json::value::to_raw_value(mcp)?);
        servers.set(NAME, entry.text(2)?);
        settings.set("mcpServers", servers.text(1)?);
        settings.text(0)
    };
    let merged = merge().map_err(|err: serde_json::Error| format!("cannot write {name}: {err}"))?;
    replace_file(path, &format!("{merged}\n"), Mode::AsBefore)
        .map_err(|err| format!("cannot write {name}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const MCP: &str = "http://127.0.0.1:7710/mcp";

    #[test]
    fn commands_can_be_pasted_into_a_shell() {
        assert_eq!(
            Client::ClaudeCode.by_hand(MCP),
            format!("claude mcp add --scope user --transport http helmroom {MCP}")
        );
        assert_eq!(
            Client::Codex.by_hand("http://[::1]:7710/mcp"),
            "codex mcp add helmroom --url 'http://[::1]:7710/mcp'"
        );
        assert_eq!(
            Client::Cursor.by_hand(MCP),
            format!(
                r#"add to ~/.cursor/mcp.json: {{"mcpServers":{{"helmroom":{{"url":"{MCP}"}}}}}}"#
            )
        );
    }

    #[test]
    fn cursor_keeps_its_other_settings_byte_for_byte_and_a_broken_file_stays() -> TestResult {
        let dir = std::env::temp_dir().join(format!("helmroom-cursor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(".cursor/mcp.json");
        let read = || fs::read_to_string(&path);

        add_to_file(&path, MCP)?;
        let fresh = format!(
            "{{\n  \"mcpServers\": {{\n    \"helmroom\": {{\n      \"url\": \"{MCP}\"\n    }}\n  }}\n}}\n"
        );
        assert_eq!(read()?, fresh);

        fs::write(
            &path,
            r#"{
  "z1.50": 1.50,
  "mcpServers": {
    "other": {
      "command": "x",
      "args": ["\u00e9", "b"]
    },
    "helmroom": { "url": "old" }
  },
  "a": {"y": 1, "b": 2}
}
"#,
        )?;
        add_to_file(&path, MCP)?;
        let wanted = format!(
            r#"{{
  "z1.50": 1.50,
  "mcpServers": {{
    "other": {{
      "command": "x",
      "args": ["\u00e9", "b"]
    }},
    "helmroom": {{
      "url": "{MCP}"
    }}
  }},
  "a": {{"y": 1, "b": 2}}
}}
"#
        );
        assert_eq!(read()?, wanted);
        add_to_file(&path, MCP)?;
        assert_eq!(read()?, wanted, "a second time changes nothing");

        for bad in ["{ // comment\n}", "[]", r#"{"mcpServers":[]}"#] {
            fs::write(&path, bad)?;
            assert!(add_to_file(&path, MCP).is_err());
            assert_eq!(read()?, bad);
        }
        let files = fs::read_dir(dir.join(".cursor"))?.count();
        assert_eq!(files, 1, "no draft is left behind");
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
