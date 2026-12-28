use helmroom_core::skills::{
    AttachedSkillRef, SkillId, detect_pulled_skill_slugs_from_tool_frame as detect,
    validate_skill_slug,
};
use serde_json::{Value, json};

use crate::Input;

const SLUG_LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789-";
const SKILLS_DIRS: [&str; 5] = [
    "/data/skills",
    "/home/dev/.local/share/helmroom/skills/",
    "C:\\Users\\dev\\AppData\\Local\\helmroom\\skills",
    "  /srv/skills  ",
    "",
];

fn skill(id: &str, slug: &str, disk_path: String) -> AttachedSkillRef {
    AttachedSkillRef {
        id: SkillId::parse(id).unwrap_or_else(|e| panic!("{id}: {e:?}")),
        slug: slug.to_string(),
        name: slug.to_uppercase(),
        description: String::new(),
        skill_md_path: format!("{disk_path}/SKILL.md"),
        disk_path,
    }
}

// why: these are the skills the daemon would pass, with slugs it has validated; they differ so that each path names one skill
fn valid_skills(input: &mut Input<'_>, skills_dir: &str) -> Vec<AttachedSkillRef> {
    let dir = skills_dir.trim().trim_end_matches(['/', '\\']);
    let dir = if dir.is_empty() { "/opt/skills" } else { dir };
    let mut skills = vec![
        skill("skl-11111111", "ops", format!("{dir}/ops")),
        skill("skl-22222222", "ops-deploy", format!("{dir}/ops-deploy")),
    ];
    let slug = input.word(20, SLUG_LETTERS);
    if validate_skill_slug(&slug).is_ok() && !slug.starts_with("ops") {
        let separator = if dir.contains('\\') { '\\' } else { '/' };
        skills.push(skill(
            "skl-33333333",
            &slug,
            format!("{dir}{separator}{slug}"),
        ));
    }
    skills
}

fn any_skills(input: &mut Input<'_>) -> Vec<AttachedSkillRef> {
    (0..input.byte() % 4)
        .map(|n| AttachedSkillRef {
            id: SkillId::parse(&format!("skl-{n}")).unwrap_or_else(|e| panic!("{e:?}")),
            slug: input.text(24),
            name: input.text(8),
            description: input.text(8),
            disk_path: input.text(40),
            skill_md_path: input.text(8),
        })
        .collect()
}

// why: one frame for every harness that can read a file or run a command, as each of the seven plans writes it
fn tool_frame(shape: u8, text: &str) -> Value {
    match shape % 13 {
        0 => {
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":text}}]}})
        }
        1 => {
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"ok"},{"type":"tool_use","id":"t2","name":"Bash","input":{"command":text,"timeout":5}}]}})
        }
        2 => {
            json!({"type":"item.started","item":{"id":"i1","type":"command_execution","command":text}})
        }
        3 => {
            json!({"type":"item.completed","item":{"id":"i2","type":"file_change","changes":[{"path":text,"kind":"update"}]}})
        }
        4 => {
            json!({"type":"item.completed","item":{"id":"i3","type":"mcp_tool_call","arguments":{"deep":[{"path":text}]}}})
        }
        5 => json!({"type":"tool_use","name":"read_file","parameters":{"path":text}}),
        6 => json!({"type":"tool_use","name":"read_file","arguments":{"file_path":text}}),
        7 => json!({"type":"tool_use","part":{"tool":"read","state":{"input":{"filePath":text}}}}),
        8 => json!({"type":"tool_use","part":{"tool":"bash","input":{"command":text}}}),
        9 => {
            json!({"type":"step_update","step_update":{"step_type":"tool","tool_name":"read_file","input":{"path":text}}})
        }
        10 => json!({"step":{"type":"tool","args":{"command":text}}}),
        11 => {
            json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":text}})
        }
        _ => json!({"event":"tool_use","args":[text]}),
    }
}

// why: an agent that only talks about a skill has not read it, and a tool's answer is not a tool call
fn other_frame(shape: u8, text: &str) -> Value {
    match shape % 9 {
        0 => json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}),
        1 => {
            json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":text}]}})
        }
        2 => json!({"type":"tool_result","content":text}),
        3 => json!({"type":"user","message":{"content":[{"type":"tool_result","content":text}]}}),
        4 => json!({"type":"system","message":text}),
        5 => json!({"type":"reasoning","text":text}),
        6 => json!({"type":"item.completed","item":{"type":"agent_message","text":text}}),
        7 => {
            json!({"type":"step_update","step_update":{"step_type":"agent_response","text_delta":text}})
        }
        _ => json!({"type":"result","result":text,"input":text}),
    }
}

fn reference(input: &mut Input<'_>, skills_dir: &str, skill: &AttachedSkillRef) -> (String, bool) {
    let slug = &skill.slug;
    let dir = skills_dir.trim().trim_end_matches(['/', '\\']);
    // why: on Windows the folder is found in any case, with single or doubled backslashes, and as Git Bash writes it
    let on_a_drive = skill.disk_path.strip_prefix("C:");
    let path = match input.byte() % 16 {
        0 => format!("{}/SKILL.md", skill.disk_path),
        1 => skill.disk_path.clone(),
        2 => skill.disk_path.replace('/', "\\") + "\\scripts\\run.ps1",
        3 if !dir.is_empty() => format!("{dir}/{slug}/references/notes.md"),
        4 => format!("$HELMROOM_SKILLS_DIR/{slug}/SKILL.md"),
        5 => format!("${{HELMROOM_SKILLS_DIR}}/{slug}"),
        6 => return (format!("helmroom skill read {slug} SKILL.md"), true),
        7 => {
            return (
                format!(
                    "/usr/local/bin/helmroom --json --url http://127.0.0.1:7710 skill files {slug}"
                ),
                true,
            );
        }
        8 => {
            return (
                format!("${{HELMROOM_BIN}} skill show {}", skill.id.as_str()),
                true,
            );
        }
        9 => format!("$env:HELMROOM_SKILLS_DIR/{slug}/SKILL.md"),
        10 => format!("%HELMROOM_SKILLS_DIR%\\{slug}\\SKILL.md"),
        11 => format!("${{CAPTAIN_SKILLS_DIR}}/{slug}"),
        12 => format!("${{env:CAPTAIN_SKILLS_DIR}}\\\\{slug}\\\\SKILL.md"),
        13 => skill.disk_path.replace(['/', '\\'], "\\\\") + "\\\\SKILL.md",
        14 => on_a_drive.map_or_else(
            || skill.disk_path.clone(),
            |rest| format!("c:{}", rest.to_ascii_uppercase()),
        ),
        _ => on_a_drive.map_or_else(
            || skill.disk_path.clone(),
            |rest| format!("/c{}/SKILL.md", rest.replace('\\', "/")),
        ),
    };
    (path, false)
}

fn check(line: &str, skills_dir: &str, attached: &[AttachedSkillRef]) -> Vec<String> {
    let found = detect(line, skills_dir, attached);
    assert!(
        found.windows(2).all(|pair| pair[0] < pair[1]),
        "not in order, or twice"
    );
    for slug in &found {
        assert!(
            attached.iter().any(|s| &s.slug == slug),
            "{slug} is not attached"
        );
    }
    assert_eq!(
        found,
        detect(line, skills_dir, attached),
        "two answers for one frame"
    );
    let trimmed = line.trim();
    let is_object = trimmed.starts_with('{') && serde_json::from_str::<Value>(trimmed).is_ok();
    assert!(
        is_object || found.is_empty(),
        "a skill in a line that is no frame"
    );
    found
}

pub fn skill_pull_detect(data: &[u8]) {
    let mut input = Input::new(data);
    let plan = input.byte();
    let skills_dir = input.pick(&SKILLS_DIRS);
    if plan.is_multiple_of(4) {
        let attached = any_skills(&mut input);
        let skills_dir = input.text(40);
        check(&input.rest(), &skills_dir, &attached);
        return;
    }
    let attached = valid_skills(&mut input, skills_dir);
    if plan % 4 == 1 {
        check(&input.rest(), skills_dir, &attached);
        return;
    }
    let shape = input.byte();
    let wanted = input.pick(&attached.iter().collect::<Vec<_>>());
    let (reference, is_command) = reference(&mut input, skills_dir, wanted);
    let before = input.text(60);
    let after = input.rest();
    // why: inside a quotation the shell would not run the command, so the detector is right to ignore it there
    let clean = |text: &str| text.replace(['\'', '"', '\\'], " ");
    let text = if is_command {
        format!("{}\n{reference}\n{}", clean(&before), clean(&after))
    } else {
        let left = input_boundary(plan, &[" ", "\"", "'", "=", "(", "\n", ""]);
        let right = input_boundary(shape, &["/x", " ", "\"", "'", ")", "\n", ""]);
        let before = if left.is_empty() { "" } else { before.as_str() };
        let after = if right.is_empty() { "" } else { after.as_str() };
        format!("{before}{left}{reference}{right}{after}")
    };

    if plan % 4 == 2 {
        let line = tool_frame(shape, &text).to_string();
        let found = check(&line, skills_dir, &attached);
        assert!(
            found.contains(&wanted.slug),
            "{} was read in {line}",
            wanted.slug
        );
        let padded = format!("  {line}\r\n");
        assert_eq!(check(&padded, skills_dir, &attached), found);
    } else {
        let line = other_frame(shape, &text).to_string();
        let found = check(&line, skills_dir, &attached);
        assert!(found.is_empty(), "{found:?} was not read in {line}");
    }
}

fn input_boundary(choice: u8, choices: &[&'static str]) -> &'static str {
    choices[usize::from(choice / 16) % choices.len()]
}
