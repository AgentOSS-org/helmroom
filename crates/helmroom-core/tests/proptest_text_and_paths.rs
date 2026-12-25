//! Made-up pins, paths and tool frames for the pin formatter, the platform path helpers and skill detection.
//!
//! A failing case is saved beside this file as `proptest_text_and_paths.proptest-regressions` and tried first on later runs.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};

use helmroom_core::pins::{
    AGENT_CONTEXT_PINS_MAX_BYTES, PinId, PinItem, PinScope, format_context_pins_section,
};
use helmroom_core::platform::{executable_names, expand_home_from};
use helmroom_core::skills::{
    AttachedSkillRef, SkillId, detect_pulled_skill_slugs_from_tool_frame, validate_skill_slug,
};
use helmroom_core::types::WorkspaceId;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::FileFailurePersistence;
use serde_json::{Value, json};

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    // why: PROPTEST_CASES=<n> must still raise the count for a deeper run
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config.failure_persistence = Some(Box::new(FileFailurePersistence::WithSource(
        "proptest-regressions",
    )));
    config
}

/// Text with a good share of multi-byte characters, line breaks and odd white space.
fn text(max_chars: usize) -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        3 => proptest::char::range(' ', '~'),
        2 => select(vec!['é', '日', '😀', '\n', ' ', '\t', '\r', '\u{a0}', '\u{2028}']),
        2 => any::<char>(),
    ];
    vec(ch, 0..max_chars).prop_map(String::from_iter)
}

fn pin() -> impl Strategy<Value = PinItem> {
    let scope = select(vec![
        PinScope::Global,
        PinScope::Project,
        PinScope::Mission,
        PinScope::Worker,
    ]);
    let body = prop_oneof![
        2 => text(120),
        // why: a long body is what pushes a pin over the budget
        1 => (text(12), 1usize..200).prop_map(|(unit, times)| unit.repeat(times)),
    ];
    (scope, text(40), body, vec(text(8), 0..3)).prop_map(|(scope, title, body, tags)| PinItem {
        id: PinId::parse("pin-made-up").expect("pin id"),
        workspace_id: WorkspaceId::default_workspace(),
        scope,
        project_id: None,
        mission_id: None,
        worker_id: None,
        source_message_id: None,
        title,
        body,
        tags,
        include_in_agent_context: true,
        visible_to_crewmates: true,
        pinned_by: "made-up".to_string(),
        created_at: 0,
        updated_at: 0,
    })
}

fn byte_budget() -> impl Strategy<Value = usize> {
    prop_oneof![
        1 => 0usize..48,
        4 => 32usize..600,
        2 => 600usize..20_000,
        1 => Just(AGENT_CONTEXT_PINS_MAX_BYTES),
    ]
}

static PATH_STARTS: [&str; 19] = [
    "",
    "",
    "/",
    "~",
    "~/",
    "~\\",
    "~//",
    "~user/",
    "./",
    "../",
    "C:",
    "C:\\",
    "c:/",
    "\\\\server\\share\\",
    "\\\\?\\C:\\",
    "\\\\.\\pipe\\",
    "//",
    "\\",
    " ~/",
];
static PATH_PARTS: [&str; 12] = [
    "..", ".", "", "~", " ", "a b", "é", "日本", "%dp0%", "CON", "x:y", "\0",
];
static PATH_JOINTS: [&str; 5] = ["/", "/", "\\", "//", "\\\\"];
static PATH_ENDS: [&str; 6] = ["", "", "/", "\\", " ", "\n"];

/// A Unix or Windows style path: drive and UNC prefixes, either separator, dots, spaces and stray bytes.
fn pathish() -> impl Strategy<Value = String> {
    let part = prop_oneof![
        3 => "[A-Za-z0-9_.-]{1,8}",
        1 => select(&PATH_PARTS[..]).prop_map(str::to_string),
        1 => any::<char>().prop_map(String::from),
    ];
    (
        select(&PATH_STARTS[..]),
        vec((part, select(&PATH_JOINTS[..])), 0..5),
        select(&PATH_ENDS[..]),
    )
        .prop_map(|(start, parts, end)| {
            let mut path = String::from(start);
            for (part, joint) in parts {
                path.push_str(&part);
                path.push_str(joint);
            }
            path.push_str(end);
            path
        })
}

/// A home folder without a verbatim (`\\?\`) prefix, which makes Windows fold `..` while joining.
fn plain_home() -> impl Strategy<Value = String> {
    static ROOTS: [&str; 6] = [
        "/",
        "/home/",
        "C:\\Users\\",
        "D:/",
        "\\\\server\\homes\\",
        "",
    ];
    (select(&ROOTS[..]), vec("[A-Za-z0-9_.-]{1,8}", 1..3))
        .prop_map(|(root, parts)| format!("{root}{}", parts.join("/")))
}

fn is_windows_program(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn skill(slug: &str, id: &str, disk_path: String) -> AttachedSkillRef {
    AttachedSkillRef {
        id: SkillId::parse(id).expect("skill id"),
        slug: slug.to_string(),
        name: slug.to_string(),
        description: String::new(),
        skill_md_path: format!("{disk_path}/SKILL.md"),
        disk_path,
    }
}

static SLUG: &str = "[a-z0-9][a-z0-9-]{0,10}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirStyle {
    Unix,
    WindowsDrive,
    Unc,
}

#[derive(Debug, Clone)]
struct SkillsDir {
    style: DirStyle,
    text: String,
}

impl SkillsDir {
    fn separator(&self) -> char {
        if self.style == DirStyle::Unix {
            '/'
        } else {
            '\\'
        }
    }

    fn skill_folder(&self, slug: &str) -> String {
        format!("{}{}{slug}", self.text, self.separator())
    }
}

fn skills_dir() -> impl Strategy<Value = SkillsDir> {
    let parts = vec("[A-Za-z0-9_.-]{1,8}", 1..4);
    prop_oneof![
        parts.clone().prop_map(|parts| SkillsDir {
            style: DirStyle::Unix,
            text: format!("/{}", parts.join("/")),
        }),
        ("[A-Za-z]", parts.clone()).prop_map(|(drive, parts)| SkillsDir {
            style: DirStyle::WindowsDrive,
            text: format!("{drive}:\\{}", parts.join("\\")),
        }),
        ("[a-z0-9]{1,8}", parts).prop_map(|(host, parts)| SkillsDir {
            style: DirStyle::Unc,
            text: format!("\\\\{host}\\{}", parts.join("\\")),
        }),
    ]
}

/// How an agent might write the same skill folder in a command.
#[derive(Debug, Clone, Copy)]
enum Spelling {
    AsStored,
    ForwardSlashes,
    DoubledSeparators,
    OtherCase,
    GitBash,
    EnvVar(&'static str),
    Cli(&'static str, &'static str),
}

static ENV_VARS: [&str; 10] = [
    "$HELMROOM_SKILLS_DIR",
    "${HELMROOM_SKILLS_DIR}",
    "$env:HELMROOM_SKILLS_DIR",
    "${env:HELMROOM_SKILLS_DIR}",
    "%HELMROOM_SKILLS_DIR%",
    "$CAPTAIN_SKILLS_DIR",
    "${CAPTAIN_SKILLS_DIR}",
    "$env:CAPTAIN_SKILLS_DIR",
    "${env:CAPTAIN_SKILLS_DIR}",
    "%CAPTAIN_SKILLS_DIR%",
];
static CLI_PROGRAMS: [&str; 7] = [
    "helmroom",
    "captain",
    "$HELMROOM_BIN",
    "/usr/local/bin/helmroom",
    "C:\\tools\\helmroom.exe",
    "helmroom --format json",
    "helmroom --json",
];
static CLI_VERBS: [&str; 3] = ["show", "read", "files"];
static PATH_TAILS: [&str; 3] = ["", "/SKILL.md", "/scripts/run.sh"];
static WRAPPERS: [(&str, &str); 6] = [
    ("", ""),
    ("cat ", ""),
    ("cat \"", "\""),
    ("type '", "'"),
    ("cat ", " | head -5"),
    ("(cat ", ")"),
];

fn spelling(style: DirStyle) -> BoxedStrategy<Spelling> {
    let anywhere = prop_oneof![
        2 => Just(Spelling::AsStored),
        1 => Just(Spelling::ForwardSlashes),
        1 => Just(Spelling::DoubledSeparators),
        1 => select(&ENV_VARS[..]).prop_map(Spelling::EnvVar),
        1 => (select(&CLI_PROGRAMS[..]), select(&CLI_VERBS[..]))
            .prop_map(|(program, verb)| Spelling::Cli(program, verb)),
    ];
    if style == DirStyle::WindowsDrive {
        // why: Windows paths ignore case, and Git Bash writes `C:\x` as `/c/x`
        prop_oneof![4 => anywhere, 1 => Just(Spelling::OtherCase), 1 => Just(Spelling::GitBash)]
            .boxed()
    } else {
        anywhere.boxed()
    }
}

fn swap_ascii_case(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect()
}

/// The text of a command or path argument that reaches for the skill `slug`.
fn mention(dir: &SkillsDir, slug: &str, spelling: Spelling, tail: &str) -> String {
    let stored = format!("{}{tail}", dir.skill_folder(slug));
    match spelling {
        Spelling::AsStored => stored,
        Spelling::ForwardSlashes => stored.replace('\\', "/"),
        Spelling::DoubledSeparators => {
            let separator = dir.separator();
            stored.replace(separator, &format!("{separator}{separator}"))
        }
        Spelling::OtherCase => swap_ascii_case(&stored),
        Spelling::GitBash => {
            let (drive, rest) = stored.split_at(1);
            format!("/{drive}{}", rest[1..].replace('\\', "/"))
        }
        Spelling::EnvVar(var) => format!("{var}/{slug}{tail}"),
        Spelling::Cli(program, verb) => format!("{program} skill {verb} {slug}"),
    }
}

/// A stream frame in which an agent starts a tool with `argument`, in the shape each harness uses.
fn tool_frame(shape: usize, argument: &str) -> Value {
    match shape {
        0 => json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "made-up"},
            {"type": "tool_use", "name": "Bash", "input": {"command": argument}},
        ]}}),
        1 => json!({"type": "tool_use", "name": "read_file", "parameters": {"path": argument}}),
        2 => {
            json!({"type": "tool_use", "part": {"tool": "read", "state": {"input": {"filePath": argument}}}})
        }
        3 => json!({"type": "tool_execution_start", "args": {"command": argument}}),
        4 => {
            json!({"type": "step_update", "step_update": {"step_type": "tool", "input": {"path": argument}}})
        }
        5 => json!({"step": {"type": "tool", "args": {"command": argument}}}),
        6 => {
            json!({"type": "item.started", "item": {"type": "command_execution", "command": argument}})
        }
        7 => {
            json!({"type": "item.completed", "item": {"type": "file_change", "changes": [{"path": argument}]}})
        }
        _ => json!({"event": "tool_use", "arguments": {"nested": [{"deep": argument}]}}),
    }
}

/// A frame that only talks about `text`: a reply, a thought or a tool result.
fn talk_frame(shape: usize, text: &str) -> Value {
    match shape {
        0 => json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}),
        1 => {
            json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": text}]}})
        }
        2 => json!({"type": "tool_result", "content": text}),
        3 => {
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": text}]}})
        }
        4 => json!({"type": "item.completed", "item": {"type": "agent_message", "text": text}}),
        5 => {
            json!({"type": "step_update", "step_update": {"step_type": "agent_response", "text_delta": text}})
        }
        _ => json!({"type": "system", "message": text}),
    }
}

static FRAME_KEYS: [&str; 20] = [
    "type",
    "event",
    "message",
    "content",
    "input",
    "parameters",
    "arguments",
    "args",
    "part",
    "state",
    "step",
    "step_type",
    "step_update",
    "item",
    "command",
    "path",
    "changes",
    "text",
    "name",
    "",
];
static FRAME_WORDS: [&str; 13] = [
    "assistant",
    "tool_use",
    "tool_execution_start",
    "step_update",
    "item.started",
    "item.completed",
    "tool",
    "command_execution",
    "mcp_tool_call",
    "tool_call",
    "file_change",
    "text",
    "skill",
];

/// Any JSON built from the keys and words the detector reads, with `mentions` among its strings.
fn frame_like(mentions: Vec<String>) -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        3 => select(&FRAME_WORDS[..]).prop_map(Value::from),
        3 => select(mentions).prop_map(Value::from),
        2 => pathish().prop_map(Value::from),
        1 => any::<i64>().prop_map(Value::from),
        1 => any::<bool>().prop_map(Value::from),
        1 => Just(Value::Null),
    ];
    leaf.prop_recursive(5, 32, 5, |inner| {
        prop_oneof![
            1 => vec(inner.clone(), 0..4).prop_map(Value::from),
            3 => vec((select(&FRAME_KEYS[..]), inner), 0..5).prop_map(|pairs| {
                Value::Object(
                    pairs
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), value))
                        .collect(),
                )
            }),
        ]
    })
}

type FrameCase = (Vec<AttachedSkillRef>, String, String);

/// Attached skills, a skills folder and one stream line that may or may not reach for them.
fn frame_case() -> impl Strategy<Value = FrameCase> {
    let skills = vec((SLUG, prop_oneof![pathish(), Just(String::new())]), 0..4);
    (skills, pathish()).prop_flat_map(|(skills, dir)| {
        let attached: Vec<AttachedSkillRef> = skills
            .into_iter()
            .enumerate()
            .map(|(at, (slug, disk_path))| {
                let disk_path = if disk_path.is_empty() {
                    format!("{dir}/{slug}")
                } else {
                    disk_path
                };
                skill(&slug, &format!("SKL-{at}"), disk_path)
            })
            .collect();
        let mut mentions = vec!["helmroom skill show".to_string()];
        for skill in &attached {
            mentions.push(format!("cat {}/SKILL.md", skill.disk_path));
            mentions.push(format!("helmroom skill read {}", skill.slug));
            mentions.push(format!("$HELMROOM_SKILLS_DIR/{}/run.sh", skill.slug));
        }
        let line = prop_oneof![
            6 => frame_like(mentions).prop_map(|frame| frame.to_string()),
            1 => pathish().prop_map(|text| format!("{{{text}")),
            1 => text(40),
        ];
        (Just(attached), Just(dir), line)
    })
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn the_pins_section_keeps_to_its_byte_budget(
        pins in vec(pin(), 0..5),
        max_bytes in byte_budget(),
    ) {
        let section = format_context_pins_section(&pins, max_bytes);
        prop_assert_eq!(&section, &format_context_pins_section(&pins, max_bytes));
        // why: the first pin always gets at least its opening characters, so only an empty list or a tiny budget gives nothing
        prop_assert_eq!(section.is_some(), !pins.is_empty() && max_bytes >= 32);

        if let Some(section) = section {
            prop_assert!(section.len() <= max_bytes, "{} bytes for a budget of {max_bytes}", section.len());
            prop_assert!(section.starts_with("Pinned notes:\n- ["));
            prop_assert_eq!(section.trim_end(), section.as_str());

            // why: a cut may only drop the end of the full text and add `...`; a cut inside a character would not be a prefix
            let full = format_context_pins_section(&pins, usize::MAX).expect("unbounded section");
            let shown = section.strip_suffix("...").unwrap_or(&section);
            prop_assert!(
                full.starts_with(&section) || full.starts_with(shown),
                "{section:?} is not the start of {full:?}"
            );
            // why: only the white space at the very end of the section is trimmed, so everything else of each pin is there in full
            for pin in &pins {
                let mut heading = format!("- [{}] {}", pin.scope.as_str(), pin.title);
                if !pin.tags.is_empty() {
                    heading = format!("{heading} ({})", pin.tags.join(", "));
                }
                prop_assert!(full.contains(heading.trim_end()), "{heading:?} is missing");
                for line in pin.body.lines() {
                    let line = format!("\n  {line}");
                    prop_assert!(full.contains(line.trim_end()), "{line:?} is missing");
                }
            }
        }
    }

    #[test]
    fn home_expansion_takes_any_path(
        raw in pathish(),
        home in proptest::option::of(pathish()),
    ) {
        let expanded = expand_home_from(&raw, home.as_deref().map(Path::new));
        let trimmed = raw.trim();
        // why: only a leading `~` is special, and only when a home folder is known
        if home.is_none() || !trimmed.starts_with('~') {
            prop_assert_eq!(expanded, PathBuf::from(trimmed));
        }
    }

    #[test]
    fn a_tilde_path_stays_under_the_home_folder(
        home in plain_home(),
        rest in pathish(),
        backslash in any::<bool>(),
        left in select(vec!["", " ", "\t"]),
    ) {
        let home = Path::new(&home);
        prop_assert_eq!(expand_home_from(&format!("{left}~ "), Some(home)), home);

        let raw = if backslash { format!("{left}~\\{rest}") } else { format!("{left}~/{rest}") };
        let expanded = expand_home_from(&raw, Some(home));
        if backslash && !cfg!(windows) {
            // why: outside Windows a backslash is an ordinary character, so `~\x` is a file name
            prop_assert_eq!(expanded, PathBuf::from(raw.trim()));
        } else if !(cfg!(windows) && rest.contains(':')) {
            // why: a drive letter in the remainder is the one thing this test cannot place under home on Windows
            let below = rest.trim_end().trim_start_matches(|c| c == '/' || (cfg!(windows) && c == '\\'));
            prop_assert!(expanded.starts_with(home), "{raw:?} left {home:?}: {expanded:?}");
            prop_assert_eq!(expanded, home.join(below));
        }
    }

    #[test]
    fn program_names_follow_the_platform_rules(
        binary in prop_oneof![
            2 => "[A-Za-z0-9_.-]{0,10}",
            2 => ("[A-Za-z0-9_-]{1,8}", select(vec![".exe", ".EXE", ".Cmd", ".bat", ".com", ".COM", ".sh", ".js", ".exe.old", "."]))
                .prop_map(|(stem, ext)| format!("{stem}{ext}")),
            1 => pathish(),
        ],
        windows in any::<bool>(),
    ) {
        let names = executable_names(&binary, windows);
        prop_assert!(!names.is_empty());
        prop_assert!(names.iter().all(|name| name.starts_with(&binary)));
        if windows {
            // why: npm leaves an extensionless shell script beside its `.cmd`, and Windows cannot start that
            prop_assert!(names.iter().all(|name| is_windows_program(name)), "{names:?}");
            prop_assert_eq!(names.contains(&binary), is_windows_program(&binary));
            prop_assert_eq!(names.len(), if is_windows_program(&binary) { 1 } else { 3 });
        } else {
            prop_assert_eq!(names, vec![binary]);
        }
    }

    #[test]
    fn skill_detection_takes_any_frame_and_reports_only_attached_slugs(
        (attached, dir, line) in frame_case(),
    ) {
        let found = detect_pulled_skill_slugs_from_tool_frame(&line, &dir, &attached);
        prop_assert!(found.windows(2).all(|pair| pair[0] < pair[1]), "{found:?} is not sorted and unique");
        for slug in &found {
            prop_assert!(attached.iter().any(|skill| &skill.slug == slug), "{slug:?} is not attached");
            prop_assert!(validate_skill_slug(slug).is_ok());
        }
        let reversed: Vec<AttachedSkillRef> = attached.iter().rev().cloned().collect();
        prop_assert_eq!(&found, &detect_pulled_skill_slugs_from_tool_frame(&line, &dir, &reversed));
        prop_assert!(detect_pulled_skill_slugs_from_tool_frame(&line, &dir, &[]).is_empty());
    }

    #[test]
    fn a_tool_call_that_reaches_for_a_skill_is_detected_however_the_path_is_written(
        (dir, how) in skills_dir().prop_flat_map(|dir| {
            let how = spelling(dir.style);
            (Just(dir), how)
        }),
        (slug, other) in (SLUG, SLUG, 0usize..4).prop_map(|(slug, other, relation)| {
            // why: a skill whose name starts with, or is the start of, the one in use must not be reported with it
            let other = match relation {
                0 => format!("{slug}-{other}"),
                1 if slug.len() > 1 => slug[..1].to_string(),
                _ if other == slug => format!("{slug}0"),
                _ => other,
            };
            (slug, other)
        }),
        tail in select(&PATH_TAILS[..]),
        (open, close) in select(&WRAPPERS[..]),
        shape in 0usize..9,
        talk_shape in 0usize..7,
    ) {
        let attached = [
            skill(&other, "SKL-A", dir.skill_folder(&other)),
            skill(&slug, "SKL-B", dir.skill_folder(&slug)),
        ];
        // why: inside quotes a command is one argument to something else, not a call to the CLI
        let quoted = open.contains(['"', '\'']);
        let argument = if quoted && matches!(how, Spelling::Cli(..)) {
            mention(&dir, &slug, how, tail)
        } else {
            format!("{open}{}{close}", mention(&dir, &slug, how, tail))
        };

        let tool = tool_frame(shape, &argument).to_string();
        prop_assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(&tool, &dir.text, &attached),
            vec![slug.clone()],
            "{}", tool
        );
        // why: only starting a tool counts; a reply or a tool result that names the path is not a pull
        let talk = talk_frame(talk_shape, &argument).to_string();
        prop_assert!(
            detect_pulled_skill_slugs_from_tool_frame(&talk, &dir.text, &attached).is_empty(),
            "{}", talk
        );

        let both = format!("{} ; {}", mention(&dir, &slug, how, tail), mention(&dir, &other, how, tail));
        let both = tool_frame(shape, &both).to_string();
        let mut in_order = vec![slug.clone(), other];
        in_order.sort();
        prop_assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(&both, &dir.text, &attached),
            in_order,
            "{}", both
        );

        // why: a longer path that only ends like the skill folder belongs to something else; a program path may be longer
        if !matches!(how, Spelling::Cli(..)) {
            let buried = format!("backup{}", mention(&dir, &slug, how, tail));
            let buried = tool_frame(shape, &buried).to_string();
            prop_assert!(
                detect_pulled_skill_slugs_from_tool_frame(&buried, &dir.text, &attached).is_empty(),
                "{}", buried
            );
        }
    }
}

// why: the shrunk input of a bug the properties found stays as a plain test, so it still runs if the generators change
#[test]
fn a_tilde_path_with_a_doubled_slash_stays_under_home() {
    let home = Path::new("/a");
    assert_eq!(expand_home_from("~///", Some(home)), home.join(""));
    assert_eq!(
        expand_home_from("~//etc/made-up", Some(home)),
        home.join("etc/made-up")
    );
}
