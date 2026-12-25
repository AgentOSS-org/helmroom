//! Made-up `.cmd` shims for the shim reader.
//!
//! A failing case is saved beside this file as `platform_proptests.proptest-regressions` and tried first on later runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::FileFailurePersistence;

use super::{LaunchTarget, MAX_SHIM_BYTES, parse_shim, resolve_launch_target};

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

static SHIM_WORDS: [&str; 24] = [
    "%*",
    " %*",
    "\"",
    "\"\"",
    "%dp0%\\",
    "%~dp0\\",
    "%~dp0",
    "%",
    "\\",
    "/",
    "\r\n",
    "\n",
    " ",
    "--",
    "--flag",
    "--no-warnings=DEP0040",
    "node",
    "tool",
    ".exe",
    ".js",
    "..",
    "C:",
    "@ECHO off",
    "\"%_prog%\"",
];
static SHIM_DIRS: [&str; 6] = [
    "",
    "bin",
    "relative/dir",
    "/opt/tools",
    "C:\\Program Files\\nodejs",
    "\\\\server\\share\\bin",
];
// why: `%~dp0` already ends in a separator, so a shim may or may not write one after it, in either direction
static DIR_VARS: [&str; 4] = ["%dp0%\\", "%~dp0\\", "%~dp0", "%~dp0/"];
static SEPARATORS: [&str; 3] = ["\\", "/", "\\\\"];
static LINE_BREAKS: [&str; 2] = ["\r\n", "\n"];
static LINES_BEFORE: [&str; 7] = [
    "@ECHO off",
    "SETLOCAL",
    ":find_dp0",
    "SET dp0=%~dp0",
    "IF EXIST \"%dp0%\\node.exe\" (",
    // why: pnpm writes two launch lines, and the last one is the one to follow
    "  \"%~dp0\\other.exe\"  \"%~dp0\\decoy.js\" %*",
    ") ELSE (",
];
static LINES_AFTER: [&str; 4] = [")", "ENDLOCAL", "EXIT /b %errorlevel%", ""];
static FILE_NAMES: [&str; 5] = ["tool.cmd", "tool.CMD", "tool.bat", "tool.exe", "tool"];

/// Text built from the pieces of a shim in no sensible order.
fn shim_text() -> impl Strategy<Value = String> {
    let atom = prop_oneof![
        5 => select(&SHIM_WORDS[..]).prop_map(str::to_string),
        2 => "[ -~]{1,6}",
        1 => any::<char>().prop_map(String::from),
    ];
    vec(atom, 0..24).prop_map(|atoms| atoms.concat())
}

/// How the launch line of a shim names the program that runs the target.
#[derive(Debug, Clone, Copy)]
enum Launcher {
    Direct,
    NpmProgram,
    PnpmNode,
    BareNode,
}

#[derive(Debug, Clone)]
struct Shim {
    launcher: Launcher,
    dir_var: &'static str,
    separator: &'static str,
    parts: Vec<String>,
    /// Each word between the interpreter and the target, and whether it is a `--flag` to hand on.
    words: Vec<(String, bool)>,
    before: Vec<&'static str>,
    after: Vec<&'static str>,
    line_break: &'static str,
}

impl Shim {
    fn script(&self) -> String {
        let target = format!("{}{}", self.dir_var, self.parts.join(self.separator));
        let words: Vec<&str> = self.words.iter().map(|(word, _)| word.as_str()).collect();
        let flags = words.join(" ");
        let launch = match self.launcher {
            Launcher::Direct => format!("\"{target}\"   %*"),
            Launcher::NpmProgram => format!(
                "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" {flags} \"{target}\" %*"
            ),
            Launcher::PnpmNode => format!("  \"%~dp0\\node.exe\" {flags} \"{target}\" %*"),
            Launcher::BareNode => format!("  node {flags} \"{target}\" %* 2>NUL"),
        };
        let mut lines: Vec<&str> = self.before.clone();
        lines.push(&launch);
        lines.extend(&self.after);
        lines.join(self.line_break)
    }

    fn flags_read(&self) -> Vec<String> {
        // why: a direct launch has no interpreter in front of the target to hand flags to
        let none = matches!(self.launcher, Launcher::Direct);
        self.words
            .iter()
            .filter(|(_, is_flag)| *is_flag && !none)
            .map(|(word, _)| word.clone())
            .collect()
    }
}

fn shim() -> impl Strategy<Value = Shim> {
    (
        select(vec![
            Launcher::Direct,
            Launcher::NpmProgram,
            Launcher::PnpmNode,
            Launcher::BareNode,
        ]),
        select(&DIR_VARS[..]),
        select(&SEPARATORS[..]),
        vec("[A-Za-z0-9_.-]{1,10}", 1..5),
        vec(
            prop_oneof![
                3 => "--[a-z][a-z-]{0,8}(=[A-Za-z0-9]{1,6})?".prop_map(|flag| (flag, true)),
                1 => select(vec!["-r", "-", "run", "2>NUL"]).prop_map(|word| (word.to_string(), false)),
            ],
            0..4,
        ),
        vec(select(&LINES_BEFORE[..]), 0..4),
        vec(select(&LINES_AFTER[..]), 0..3),
        select(&LINE_BREAKS[..]),
    )
        .prop_map(
            |(launcher, dir_var, separator, parts, words, before, after, line_break)| Shim {
                launcher,
                dir_var,
                separator,
                parts,
                words,
                before,
                after,
                line_break,
            },
        )
}

/// A folder of its own under the system temp folder, removed when the case ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "helmroom-core-shim-proptest-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch folder");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn any_shim_text_is_read_without_a_panic(
        script in shim_text(),
        dir in select(&SHIM_DIRS[..]),
    ) {
        let dir = Path::new(dir);
        if let Some((target, flags)) = parse_shim(&script, dir) {
            prop_assert!(
                flags.iter().all(|flag| flag.starts_with("--") && !flag.contains(char::is_whitespace)),
                "{flags:?}"
            );
            // why: a part that still holds a `%VAR%` cannot be followed without cmd.exe
            prop_assert!(!target.to_string_lossy().contains('%'), "{target:?}");
            // why: on Windows a part such as `C:` replaces the path it is pushed onto, so this holds elsewhere only
            if !cfg!(windows) {
                prop_assert!(target.starts_with(dir), "{target:?} is outside {dir:?}");
            }
        }
    }

    #[test]
    fn a_well_formed_shim_points_at_the_program_beside_it(
        shim in shim(),
        dir in select(&SHIM_DIRS[..]),
    ) {
        let dir = Path::new(dir);
        let mut target = dir.to_path_buf();
        target.extend(&shim.parts);
        prop_assert_eq!(
            parse_shim(&shim.script(), dir),
            Some((target, shim.flags_read())),
            "{}", shim.script()
        );
    }

    #[test]
    fn a_target_with_an_unexpanded_variable_is_not_followed(
        mut shim in shim(),
        at in any::<Index>(),
        dir in select(&SHIM_DIRS[..]),
    ) {
        let at = at.index(shim.parts.len());
        shim.parts[at] = "%NAME%".to_string();
        prop_assert_eq!(parse_shim(&shim.script(), Path::new(dir)), None, "{}", shim.script());
    }
}

proptest! {
    #![proptest_config(config(48))]

    #[test]
    fn any_shim_file_resolves_without_a_panic(
        bytes in prop_oneof![
            3 => shim_text().prop_map(String::into_bytes),
            2 => shim().prop_map(|shim| shim.script().into_bytes()),
            1 => vec(any::<u8>(), 0..64),
            // why: long enough to cross the size above which a shim is not read at all
            1 => (shim_text(), 200usize..600).prop_map(|(text, times)| format!("x{text}").repeat(times).into_bytes()),
        ],
        name in select(&FILE_NAMES[..]),
    ) {
        let scratch = Scratch::new();
        let path = scratch.0.join(name);
        std::fs::write(&path, &bytes).expect("write shim");
        let unchanged = LaunchTarget { program: path.clone(), prefix_args: Vec::new() };
        let resolved = resolve_launch_target(&path, || None);

        let is_script = [".cmd", ".bat"].iter().any(|ext| name.to_ascii_lowercase().ends_with(ext));
        let small = u64::try_from(bytes.len()).expect("length") <= MAX_SHIM_BYTES;
        let followed = std::str::from_utf8(&bytes)
            .ok()
            .filter(|_| is_script && small)
            .and_then(|script| parse_shim(script, &scratch.0));
        match followed {
            // why: with no node.exe to hand, only a program that exists on disk can replace the shim
            Some((target, _)) if target.is_file() => {
                prop_assert!(resolved == unchanged || resolved.program == target, "{resolved:?}");
                prop_assert!(resolved.prefix_args.is_empty());
            }
            _ => prop_assert_eq!(resolved, unchanged),
        }
    }
}
