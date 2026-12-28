//! Made-up data for the benchmarks. Nothing here comes from a real session, key or person.

use std::path::Path;

use helmroom_core::skills::{AttachedSkillRef, SkillId};
use helmroom_core::types::{Mission, WorkspaceId};
use helmroom_core::{CaptainError, Principal, ProviderPlan};
use helmroom_store::CaptainStore;
use serde_json::{Value, json};

pub const KIB: usize = 1024;

/// True under `cargo bench`, false when `cargo test` only runs each benchmark once.
// why: the full database takes a while to fill, and a test run only has to show that the benchmark still works
#[must_use]
pub fn measuring() -> bool {
    std::env::args().any(|arg| arg == "--bench")
}

/// The same made-up words in the same order on every run, so two runs measure the same input.
pub struct MadeUp(u64);

impl Default for MadeUp {
    fn default() -> Self {
        Self(0x2545_F491_4F6C_DD1D)
    }
}

const WORDS: [&str; 24] = [
    "build", "passed", "worker", "mission", "queued", "running", "merge", "review", "plan", "file",
    "changed", "tests", "green", "retry", "after", "before", "notes", "crew", "report", "token",
    "limit", "ready", "done", "next",
];

impl MadeUp {
    pub fn number(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below.max(1) as u64) as usize
    }

    fn letters(&mut self, count: usize) -> String {
        const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        (0..count)
            .map(|_| char::from(LETTERS[self.number(LETTERS.len())]))
            .collect()
    }

    fn line(&mut self) -> String {
        let words: Vec<&str> = (0..6 + self.number(8))
            .map(|_| WORDS[self.number(WORDS.len())])
            .collect();
        format!("[{:05}] {}", self.number(100_000), words.join(" "))
    }

    // why: a key is put together here from its prefix and random letters, so no file of this repository holds one
    fn secret_line(&mut self) -> String {
        const PREFIXES: [&[&str]; 6] = [
            &["hlm", "tok", ""],
            &["cpt", "sess", ""],
            &["ghp", ""],
            &["github", "pat", ""],
            &["sk", "ant", "api03", ""],
            &["xoxb", ""],
        ];
        let key = |made_up: &mut Self| {
            let parts = PREFIXES[made_up.number(PREFIXES.len())];
            let dash = matches!(parts[0], "sk" | "xoxb");
            let prefix = parts.join(if dash { "-" } else { "_" });
            format!("{prefix}{}", made_up.letters(32))
        };
        match self.number(4) {
            0 => format!("Authorization: Bearer {}", key(self)),
            1 => format!(
                "export API_KEY={} # set by {}@example.com",
                key(self),
                self.letters(6)
            ),
            2 => format!(
                "opened /home/{}/src/app.rs with {}",
                self.letters(7),
                key(self)
            ),
            _ => format!("Set-Cookie: sid={}; Path=/; HttpOnly", self.letters(40)),
        }
    }

    /// About `bytes` of log lines without anything to redact.
    pub fn text(&mut self, bytes: usize) -> String {
        let mut out = String::with_capacity(bytes + 128);
        while out.len() < bytes {
            out.push_str(&self.line());
            out.push('\n');
        }
        out
    }

    /// About `bytes` of log lines, with a key, header, home folder or mail address in every `every`th.
    pub fn text_with_secrets(&mut self, bytes: usize, every: usize) -> String {
        let mut out = String::with_capacity(bytes + 128);
        let mut lines = 0usize;
        while out.len() < bytes {
            lines += 1;
            let line = if lines.is_multiple_of(every) {
                self.secret_line()
            } else {
                self.line()
            };
            out.push_str(&line);
            out.push('\n');
        }
        out
    }
}

/// `count` attached skills below `/data/skills`.
#[must_use]
pub fn attached_skills(count: usize) -> Vec<AttachedSkillRef> {
    (0..count)
        .map(|n| {
            let slug = format!("skill-{n:02}");
            AttachedSkillRef {
                id: SkillId::parse(&format!("skl-{n:08}")).expect("skill id"),
                name: format!("Skill {n}"),
                description: "A made-up skill for the benchmarks.".to_string(),
                disk_path: format!("/data/skills/{slug}"),
                skill_md_path: format!("/data/skills/{slug}/SKILL.md"),
                slug,
            }
        })
        .collect()
}

/// One tool call that reads a skill, as each of the seven plans writes it to its output.
#[must_use]
pub fn tool_frames() -> Vec<(&'static str, String)> {
    let path = "/data/skills/skill-05/SKILL.md";
    let command =
        "cat \"$HELMROOM_SKILLS_DIR/skill-03/SKILL.md\" && helmroom skill read skill-05 SKILL.md";
    let frames: [(&str, Value); 7] = [
        (
            "claude",
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Reading the skill."},{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":path}}]}}),
        ),
        (
            "codex",
            json!({"type":"item.started","item":{"id":"item_1","type":"command_execution","command":command}}),
        ),
        (
            "gemini",
            json!({"type":"tool_use","name":"read_file","parameters":{"path":path}}),
        ),
        (
            "grok",
            json!({"type":"tool_use","name":"read_file","arguments":{"file_path":path}}),
        ),
        (
            "opencode",
            json!({"type":"tool_use","part":{"tool":"read","state":{"input":{"filePath":path}}}}),
        ),
        (
            "opencode-go",
            json!({"type":"tool_use","part":{"tool":"bash","state":{"input":{"command":command}}}}),
        ),
        (
            "openrouter",
            json!({"type":"item.completed","item":{"id":"item_2","type":"mcp_tool_call","arguments":{"path":path}}}),
        ),
    ];
    frames
        .into_iter()
        .map(|(plan, frame)| (plan, frame.to_string()))
        .collect()
}

/// A Claude tool call that writes a file of about `bytes`, which names no skill.
#[must_use]
pub fn write_frame(bytes: usize) -> String {
    let content = MadeUp::default().text(bytes);
    json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_2","name":"Write","input":{"file_path":"/work/notes/skill-review.md","content":content}}]}}).to_string()
}

/// A streamed piece of an answer, which is what most lines of a harness are.
#[must_use]
pub fn text_frame() -> String {
    json!({"type":"assistant","message":{"content":[{"type":"text","text":"The skill folder is /data/skills/skill-05, I will read it next."}]}}).to_string()
}

#[must_use]
pub fn operator() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "operator")
}

pub struct Filled {
    pub store: CaptainStore,
    pub missions: Vec<Mission>,
}

/// A store with `missions` crews of `workers_each` crewmates, `messages` chat messages in the first crew's room
/// and `files_each` shared files per crew.
pub fn filled_store(
    dir: &Path,
    missions: usize,
    workers_each: usize,
    files_each: usize,
    messages: usize,
) -> Result<Filled, CaptainError> {
    let store = CaptainStore::open(dir.join("helmroom.db"))?;
    let op = operator();
    let mut made_up = MadeUp::default();
    let mut all = Vec::new();
    for m in 0..missions {
        let name = format!("Captain {m}");
        let mission = store.create_mission_named(
            &op,
            Some(&name),
            Some("nova"),
            &format!("Crew {m}"),
            "A made-up goal for the benchmarks.",
            "",
            "",
            ProviderPlan::Claude,
        )?;
        let mut leads = Vec::new();
        for w in 0..workers_each {
            // why: one in ten crewmates leads the nine after it, as a real crew is a tree and not a list
            let parent = if w % 10 == 0 { None } else { leads.last() };
            let worker = store.spawn_worker_nested(
                &op,
                &mission.id,
                parent,
                Some(&format!("Crewmate {w}")),
                None,
                &format!("Task {w}"),
                &made_up.text(400),
                ProviderPlan::Claude,
            )?;
            if w % 10 == 0 {
                leads.push(worker.id);
            }
        }
        for f in 0..files_each {
            // why: a few files at the top and the rest two folders down in 200 folders, as a crew that sorts its notes leaves them
            let path = if f < 16 {
                format!("notes-{f:05}.md")
            } else {
                format!(
                    "area-{:02}/part-{:02}/notes-{f:05}.md",
                    f % 20,
                    (f / 20) % 10
                )
            };
            store.write_shared_file(&op, &mission.id, &path, "made-up notes\n")?;
        }
        all.push(mission);
    }
    if let Some(first) = all.first() {
        for _ in 0..messages {
            store.send_chat_message(&op, &first.id, None, None, None, &made_up.text(300))?;
        }
    }
    Ok(Filled {
        store,
        missions: all,
    })
}
