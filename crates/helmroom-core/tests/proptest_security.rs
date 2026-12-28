//! Made-up input for secret redaction and the relative-path validators.
//!
//! A failing case is saved beside this file as `proptest_security.proptest-regressions` and tried first on later runs.
#![allow(clippy::expect_used)]

use std::path::{Component, Path, PathBuf};

use helmroom_core::security::{
    redact_secrets, validate_shared_rel_path, validate_worktree_rel_path,
};
use helmroom_core::skills::{MAX_SKILL_REL_PATH_DEPTH, validate_skill_rel_path};
use helmroom_core::types::{MissionId, WorkerId};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::FileFailurePersistence;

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

static TOKEN_PREFIXES: [&str; 18] = [
    "hlm_tok_",
    "hlm_cap_",
    "hlm_wrk_",
    "hlm_sess_",
    "cpt_tok_",
    "cpt_cap_",
    "cpt_wrk_",
    "cpt_sess_",
    "sk-ant-",
    "sk-or-v1-",
    "sk-proj-",
    "sk-",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AIza",
];
static HEADER_NAMES: [&str; 3] = ["authorization:", "cookie:", "set-cookie:"];
static HOME_ROOTS: [&str; 2] = ["/home/", "/Users/"];
/// Everything the redactor writes in place of a secret.
static MARKERS: [&str; 3] = [" [REDACTED]", "[REDACTED_EMAIL]", "<user>"];
static GLUE: [&str; 20] = [
    " ", "\t", "\n", "\r\n", "\r", ":", "/", "@", ".", "\"", "'", ")", "=", "-", "_", "@.",
    "/home", "/Users", "Bearer ", "sk",
];
static GAPS: [&str; 3] = ["", " ", "\t"];
static TLDS: [&str; 3] = ["test", "example", "invalid"];

/// Text that leans on the characters and words the redactor looks for.
fn noise() -> impl Strategy<Value = String> {
    let triggers: Vec<&'static str> = TOKEN_PREFIXES
        .iter()
        .chain(&HEADER_NAMES)
        .chain(&HOME_ROOTS)
        .chain(&MARKERS)
        .copied()
        .chain(["Authorization:", "COOKIE:", "Set-Cookie:"])
        .collect();
    let atom = prop_oneof![
        3 => any::<char>().prop_map(String::from),
        3 => "[ -~]{1,8}",
        3 => select(&GLUE[..]).prop_map(str::to_string),
        2 => select(triggers).prop_map(str::to_string),
    ];
    vec(atom, 0..10).prop_map(|atoms| atoms.concat())
}

fn token_body() -> &'static str {
    "[A-Za-z0-9_=.-]{12,40}"
}

fn header_name() -> impl Strategy<Value = String> {
    (select(&HEADER_NAMES[..]), vec(any::<bool>(), 14)).prop_map(|(name, upper)| {
        name.chars()
            .zip(upper.iter().cycle())
            .map(|(ch, up)| if *up { ch.to_ascii_uppercase() } else { ch })
            .collect()
    })
}

fn header_value() -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        3 => proptest::char::range('!', '~'),
        1 => any::<char>(),
        1 => Just(' '),
    ];
    vec(
        ch.prop_filter("a header value ends at the line break", |c| *c != '\n'),
        8..40,
    )
    .prop_map(String::from_iter)
}

fn home_user() -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        3 => proptest::char::range('a', 'z'),
        1 => select(vec!['.', '_', '-', '@', '+', 'é', '日']),
        1 => any::<char>(),
    ];
    vec(
        ch.prop_filter("the redactor ends a user name at these", |c| {
            !matches!(c, '/' | ' ' | '\t' | '"' | '\'' | ':' | ')' | '\n')
        }),
        6..16,
    )
    .prop_map(String::from_iter)
}

/// The local part and the domain of an address under a reserved test domain.
fn email_parts() -> impl Strategy<Value = (String, String)> {
    // why: a label such as `task-force` holds the `sk-` token prefix
    let label = prop_oneof![
        3 => "[a-z0-9]{2,10}",
        1 => "[a-z]{1,5}sk-[a-z]{2,6}",
    ];
    ("[a-z0-9][a-z0-9._+-]{2,11}", label, select(&TLDS[..]))
        .prop_map(|(local, label, tld)| (local, format!("{label}.{tld}")))
}

/// Words the redactor has no reason to touch, joined by single spaces.
fn plain_text() -> impl Strategy<Value = String> {
    let word = prop_oneof![
        4 => "[a-z0-9]{1,8}",
        1 => "@[a-z0-9]{1,8}",
        1 => "[a-z0-9]{1,6}@[a-z0-9]{1,6}",
        1 => "/(usr|opt|var)/[a-z0-9]{1,8}",
        1 => "[a-z0-9]{1,6}\\.[a-z]{2,3}",
    ];
    vec(word, 0..5).prop_map(|words| words.join(" "))
}

/// True when `needle` can only reach the output if the redactor let the planted value through.
fn only_planted(needle: &str, before: &str, after: &str) -> bool {
    !MARKERS
        .iter()
        .chain(&[before, after])
        .any(|text| text.contains(needle))
}

/// A few neighbouring characters of `secret` found in `out`, when the text on either side of the secret cannot explain them.
fn leaked_piece(secret: &str, out: &str, left: &str, right: &str) -> Option<String> {
    let chars: Vec<char> = secret.chars().collect();
    chars
        .windows(4)
        .map(String::from_iter)
        // why: a piece holding the first or last character of a marker can sit half in a marker and half in the text beside it
        .filter(|piece| !piece.contains([' ', '[', ']', '<', '>']))
        .find(|piece| out.contains(piece.as_str()) && only_planted(piece, left, right))
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn redaction_takes_any_text_and_a_second_pass_changes_nothing(
        input in prop_oneof![noise(), vec(any::<char>(), 0..120).prop_map(String::from_iter)],
    ) {
        let once = redact_secrets(&input);
        for prefix in TOKEN_PREFIXES {
            prop_assert!(!once.contains(prefix), "{prefix:?} survived in {once:?}");
        }
        // why: the redactor rebuilds its input from `str::lines`, so each pass drops one trailing line break; nothing else may differ
        let same_lines = once.lines().collect::<Vec<_>>().join("\n");
        prop_assert_eq!(redact_secrets(&once), same_lines);
    }

    #[test]
    fn a_planted_token_never_survives(
        before in noise(),
        prefix in select(&TOKEN_PREFIXES[..]),
        body in token_body(),
        after in noise(),
    ) {
        prop_assume!(only_planted(&body, &before, &after));
        let left = format!("{before}{prefix}");
        let out = redact_secrets(&format!("{left}{body}{after}"));
        prop_assert!(!out.contains(&body), "token body survived in {out:?}");
        prop_assert_eq!(leaked_piece(&body, &out, &left, &after), None, "in {:?}", out);
    }

    #[test]
    fn a_planted_header_value_never_survives(
        before in noise(),
        name in header_name(),
        gap in select(&GAPS[..]),
        value in header_value(),
        after in noise(),
    ) {
        prop_assume!(only_planted(&value, &before, &after));
        let left = format!("{before}{name}{gap}");
        let out = redact_secrets(&format!("{left}{value}{after}"));
        prop_assert!(!out.contains(&value), "header value survived in {out:?}");
        prop_assert_eq!(leaked_piece(&value, &out, &left, &after), None, "in {:?}", out);
    }

    #[test]
    fn a_planted_home_user_never_survives(
        before in noise(),
        root in select(&HOME_ROOTS[..]),
        user in home_user(),
        after in noise(),
    ) {
        prop_assume!(only_planted(&user, &before, &after));
        // why: straight after `/home` the planted root reads as the user `home` and a sub-folder, so the name is no longer a user name
        let apart = if before.ends_with("/home") || before.ends_with("/Users") { " " } else { "" };
        let left = format!("{before}{apart}{root}");
        let out = redact_secrets(&format!("{left}{user}{after}"));
        prop_assert!(!out.contains(&user), "user name survived in {out:?}");
        prop_assert_eq!(leaked_piece(&user, &out, &left, &after), None, "in {:?}", out);
    }

    #[test]
    fn a_planted_email_never_survives(
        before in noise(),
        (local, domain) in email_parts(),
        after in noise(),
    ) {
        prop_assume!(only_planted(&local, &before, &after));
        prop_assume!(only_planted(&domain, &before, &after));
        let right = format!("@{domain}{after}");
        let out = redact_secrets(&format!("{before}{local}{right}"));
        prop_assert!(!out.contains(&local), "local part survived in {out:?}");
        prop_assert!(!out.contains(&domain), "domain survived in {out:?}");
        prop_assert_eq!(leaked_piece(&local, &out, &before, &right), None, "in {:?}", out);
    }

    #[test]
    fn only_the_secret_is_replaced_in_plain_text(
        before in plain_text(),
        after in plain_text(),
        prefix in select(&TOKEN_PREFIXES[..]),
        // why: these characters cannot spell a second token prefix, which would leave two markers
        body in "[0-9a-f_=.-]{12,40}",
        (local, domain) in email_parts(),
        root in select(&HOME_ROOTS[..]),
        user in home_user(),
        name in header_name(),
        value in header_value(),
    ) {
        prop_assert_eq!(
            redact_secrets(&format!("{before} {prefix}{body} {after}")),
            format!("{before} [REDACTED] {after}")
        );
        prop_assert_eq!(
            redact_secrets(&format!("{before} {local}@{domain} {after}")),
            format!("{before} [REDACTED_EMAIL] {after}")
        );
        prop_assert_eq!(
            redact_secrets(&format!("{before} {root}{user}/src {after}")),
            format!("{before} {root}<user>/src {after}")
        );
        prop_assert_eq!(
            redact_secrets(&format!("{before} {name} {value}")),
            format!("{before} {name} [REDACTED]")
        );
        prop_assert_eq!(
            redact_secrets(&format!("{before} {after}")),
            format!("{before} {after}")
        );
    }
}

static CLEAN_SEGMENT: &str = "[A-Za-z0-9._-]{1,8}";
static BAD_SEGMENTS: [&str; 26] = [
    "..",
    ".",
    "",
    "...",
    "..a",
    "a..",
    "C:",
    "c:",
    "~",
    "%2e%2e",
    "NUL",
    " ",
    "\u{2024}\u{2024}",
    "\u{ff0e}\u{ff0e}",
    "\0",
    "\u{202e}",
    "\t",
    "é",
    "a b",
    "a\0b",
    ".. ",
    " ..",
    ". .",
    "a\\b",
    "..\\x",
    "\\\\srv\\share",
];
static BAD_JOINTS: [&str; 8] = ["\\", "//", "/./", "/../", "\\..\\", ":", "\n", " / "];
static BAD_STARTS: [&str; 17] = [
    "/",
    "\\",
    "\\\\",
    "\\\\?\\",
    "\\\\srv\\share\\",
    "C:\\",
    "C:/",
    "C:",
    "~/",
    "../",
    "..\\",
    "./../",
    ".//",
    "\0",
    "\u{feff}",
    "file://",
    " / ",
];
static BAD_ENDS: [&str; 9] = ["/", "/..", "/.", "\\", "\0", "\n", "/../..", " ..", ":"];
static LEADS: [&str; 6] = ["", "", "./", "././", " ", " ./"];
static DOT_SLASHES: [&str; 3] = ["", "./", "././"];
static PADS: [&str; 3] = ["", " ", "  "];

#[derive(Debug, Clone)]
enum Damage {
    Segment(Index, &'static str),
    Joint(Index, &'static str),
    Start(&'static str),
    End(&'static str),
}

fn damage() -> impl Strategy<Value = Damage> {
    prop_oneof![
        (any::<Index>(), select(&BAD_SEGMENTS[..])).prop_map(|(at, seg)| Damage::Segment(at, seg)),
        (any::<Index>(), select(&BAD_JOINTS[..])).prop_map(|(at, joint)| Damage::Joint(at, joint)),
        select(&BAD_STARTS[..]).prop_map(Damage::Start),
        select(&BAD_ENDS[..]).prop_map(Damage::End),
    ]
}

/// A clean relative path with up to two hostile edits, or now and then any text at all.
fn hostile_path(max_segments: usize) -> impl Strategy<Value = String> {
    let edited = (
        vec(CLEAN_SEGMENT, 1..=max_segments),
        vec(damage(), 0..=2),
        select(&LEADS[..]),
    )
        .prop_map(|(mut segments, damages, lead)| {
            let mut joints = vec!["/"; segments.len() - 1];
            let (mut start, mut end) = (lead, "");
            for damage in damages {
                match damage {
                    Damage::Segment(at, seg) => {
                        let at = at.index(segments.len());
                        segments[at] = seg.to_string();
                    }
                    Damage::Joint(at, joint) => {
                        if !joints.is_empty() {
                            let at = at.index(joints.len());
                            joints[at] = joint;
                        }
                    }
                    Damage::Start(text) => start = text,
                    Damage::End(text) => end = text,
                }
            }
            let mut path = String::from(start);
            for (at, segment) in segments.iter().enumerate() {
                if at > 0 {
                    path.push_str(joints[at - 1]);
                }
                path.push_str(segment);
            }
            path.push_str(end);
            path
        });
    prop_oneof![
        8 => edited,
        // why: long enough to cross the length limit
        1 => vec(CLEAN_SEGMENT, 20..60).prop_map(|segments| segments.join("/")),
        1 => vec(any::<char>(), 0..24).prop_map(String::from_iter),
    ]
}

/// An ID as it arrives in a request body: deserialising does not run `parse`.
fn unchecked_id() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => CLEAN_SEGMENT.prop_map(String::from),
        3 => select(&BAD_SEGMENTS[..]).prop_map(str::to_string),
        1 => select(&BAD_STARTS[..]).prop_map(str::to_string),
        1 => vec(any::<char>(), 0..12).prop_map(String::from_iter),
    ]
}

/// Folds `.` and `..` without touching the file system. `None` means the path climbed above where it started.
fn fold_dots(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => out.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1)?;
                out.pop();
            }
            Component::Normal(name) => {
                depth += 1;
                out.push(name);
            }
        }
    }
    Some(out)
}

fn starts_with_drive(rel: &str) -> bool {
    let bytes = rel.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn assert_cannot_escape(rel: &str) -> Result<(), TestCaseError> {
    prop_assert!(!rel.contains('\\'), "backslash in {rel:?}");
    prop_assert!(
        !rel.chars().any(char::is_control),
        "control character in {rel:?}"
    );
    prop_assert!(
        !rel.starts_with('/') && !starts_with_drive(rel),
        "{rel:?} is rooted"
    );
    prop_assert!(
        rel.split('/').all(|segment| segment != ".."),
        "`..` in {rel:?}"
    );

    let as_path = Path::new(rel);
    prop_assert!(as_path.is_relative() && !as_path.has_root());
    prop_assert!(
        as_path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "{rel:?} has a prefix, a root or a parent step"
    );
    let root = std::env::temp_dir().join("helmroom-proptest-root");
    let inside = fold_dots(&root.join(as_path)).zip(fold_dots(&root));
    prop_assert!(
        inside.is_some_and(|(joined, root)| joined != root && joined.starts_with(root)),
        "{rel:?} leaves its root"
    );
    Ok(())
}

fn assert_canonical(rel: &str) -> Result<(), TestCaseError> {
    for segment in rel.split('/') {
        prop_assert!(
            !segment.is_empty() && segment != ".",
            "empty or `.` segment in {rel:?}"
        );
        prop_assert!(
            segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
            "unexpected character in {rel:?}"
        );
    }
    Ok(())
}

fn id_from_json<T: serde::de::DeserializeOwned>(raw: &str) -> T {
    serde_json::from_value(serde_json::Value::String(raw.to_string())).expect("string ID")
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn an_accepted_shared_path_cannot_leave_the_workspace(raw in hostile_path(6)) {
        if let Ok(clean) = validate_shared_rel_path(&raw) {
            assert_cannot_escape(&clean)?;
            assert_canonical(&clean)?;
            prop_assert!(clean.len() <= 200);
            prop_assert_eq!(validate_shared_rel_path(&clean).ok(), Some(clean));
        }
    }

    #[test]
    fn an_accepted_skill_path_cannot_leave_the_skill_folder(raw in hostile_path(10)) {
        if let Ok(clean) = validate_skill_rel_path(&raw) {
            assert_cannot_escape(&clean)?;
            assert_canonical(&clean)?;
            prop_assert!(clean.len() <= 200);
            prop_assert!(clean.split('/').count() <= MAX_SKILL_REL_PATH_DEPTH);
            prop_assert_eq!(validate_skill_rel_path(&clean).ok(), Some(clean));
        }
    }

    #[test]
    fn clean_relative_paths_are_accepted_as_they_are(
        segments in vec(
            CLEAN_SEGMENT.prop_filter("a dot segment is not clean", |s| s != "." && s != ".."),
            1..=10,
        ),
        dots in select(&DOT_SLASHES[..]),
        left in select(&PADS[..]),
        right in select(&PADS[..]),
    ) {
        let path = segments.join("/");
        let raw = format!("{left}{dots}{path}{right}");
        prop_assert_eq!(validate_shared_rel_path(&raw).ok(), Some(path.clone()));
        let shallow = segments.len() <= MAX_SKILL_REL_PATH_DEPTH;
        prop_assert_eq!(validate_skill_rel_path(&raw).ok(), shallow.then_some(path));
    }

    #[test]
    fn an_accepted_worktree_path_cannot_leave_the_repo(
        mission in unchecked_id(),
        worker in unchecked_id(),
    ) {
        let accepted = validate_worktree_rel_path(
            &id_from_json::<MissionId>(&mission),
            &id_from_json::<WorkerId>(&worker),
        );
        if let Ok(rel) = accepted {
            prop_assert_eq!(&rel, &format!(".helmroom/worktrees/{mission}/{worker}"));
            assert_cannot_escape(&rel)?;
            // why: each ID must name one folder of its own, or two workers could be handed the same folder
            let folders = rel.split('/').filter(|part| !part.is_empty() && *part != ".").count();
            prop_assert_eq!(folders, 4, "{:?} is not one folder per ID", rel);
        }
    }

    #[test]
    fn parsed_ids_always_give_a_clean_worktree_path(
        mission in unchecked_id(),
        worker in unchecked_id(),
    ) {
        if let (Ok(mission), Ok(worker)) = (MissionId::parse(&mission), WorkerId::parse(&worker)) {
            let rel = validate_worktree_rel_path(&mission, &worker);
            prop_assert!(rel.is_ok(), "{mission:?} and {worker:?} were refused");
            let rel = rel.unwrap();
            assert_cannot_escape(&rel)?;
            assert_canonical(&rel)?;
            // why: a worktree path is also a clean workspace path, so the stricter validator must agree
            prop_assert_eq!(validate_shared_rel_path(&rel).ok(), Some(rel));
        }
    }
}

// why: the shrunk inputs of bugs the properties found stay as plain tests, so they still run if the generators change

#[test]
fn a_header_value_is_redacted_when_a_token_prefix_touches_the_header_name() {
    let prefix = ["hlm", "tok", ""].join("_");
    let out = redact_secrets(&format!("{prefix}authorization:!aA!aa0A"));
    assert!(!out.contains("!aA!aa0A"), "{out}");
    // why: `sk-` also sits inside ordinary words such as `task-`
    let out = redact_secrets("x-task-cookie: session=made-up-value");
    assert!(!out.contains("made-up-value"), "{out}");
}

#[test]
fn an_address_is_redacted_whole_when_its_domain_holds_a_token_prefix() {
    assert_eq!(redact_secrets("a-0@ask-aa.test"), "[REDACTED_EMAIL]");
}

#[test]
fn an_address_after_a_stray_at_sign_is_redacted() {
    assert_eq!(redact_secrets("@a+_@00.test"), "[REDACTED_EMAIL]");
}

#[test]
fn a_worktree_id_that_is_not_one_plain_folder_name_is_refused() {
    for raw in ["\0", "\\", "a\\b", "a\nb", "", ".", "C:", "D:foo"] {
        assert!(
            validate_worktree_rel_path(&id_from_json(raw), &id_from_json("w-1")).is_err(),
            "mission {raw:?}"
        );
        assert!(
            validate_worktree_rel_path(&id_from_json("m-1"), &id_from_json(raw)).is_err(),
            "worker {raw:?}"
        );
    }
}
