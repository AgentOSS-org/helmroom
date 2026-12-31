//! The help pages of `helmroom`: the commands most people need for `helmroom --help`, short enough for a small terminal pane, and every command for `helmroom help --all`.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::Path;

use clap::Command;

/// The commands of `helmroom --help`, in reading order.
// why: with its other lines the page has 18 rows, so all of it and the next prompt stand in a terminal pane of 19 rows
const SHORT: &[(&str, &[&str])] = &[
    (
        "Get Started",
        &["setup", "open", "status", "doctor", "update"],
    ),
    ("Manage", &["captain", "crewmate", "chat", "workspace"]),
];

/// Every command of `helmroom help --all`, in reading order.
// why: clap lists subcommands in one flat block. Every command that is not hidden stands in exactly one group here, and a test keeps it so
const GROUPS: &[(&str, &[&str])] = &[
    (
        "Get Started",
        &["setup", "open", "status", "doctor", "update", "demo"],
    ),
    (
        "Command Room",
        &[
            "captain",
            "crewmate",
            "chat",
            "workspace",
            "project",
            "progress",
            "card",
        ],
    ),
    (
        "Knowledge, Timers & Sandboxes",
        &["pin", "skill", "schedule", "sandbox"],
    ),
    ("Plans & Models", &["usage", "providers", "models"]),
    ("System", &["restart", "config", "mcp", "uninstall"]),
];

/// The widest line of the short page.
const COLS: usize = 80;

/// The heading of `helmroom help --all` over the commands that are hidden everywhere else.
const SELDOM: &str = "Rarely Needed";

/// What `helmroom help --all` says about `help` itself.
// why: clap adds that command while it reads the arguments, so it is not there to take a description from
const ABOUT_HELP: &str = "Print the one-screen help, or the help of the command you name";

/// The commands under one heading, each as its name and what it does.
type Group = (String, Vec<(String, String)>);

/// A command as the page of every command names it: `crewmate (crew)`.
fn label(sub: &Command) -> String {
    let aliases: Vec<&str> = sub.get_visible_aliases().collect();
    if aliases.is_empty() {
        sub.get_name().to_string()
    } else {
        format!("{} ({})", sub.get_name(), aliases.join(", "))
    }
}

fn about(sub: &Command) -> String {
    sub.get_about().map(ToString::to_string).unwrap_or_default()
}

/// The commands that work but are left out of the groups. Only `helmroom help --all` shows them.
fn hidden(cmd: &Command) -> impl Iterator<Item = &Command> {
    cmd.get_subcommands().filter(|sub| sub.is_hide_set())
}

/// Writes each group as its heading and one line for each command, with what the commands do in one column.
fn write_groups(page: &mut String, cmd: &Command, groups: &[Group]) {
    let styles = cmd.get_styles();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let wide = groups
        .iter()
        .flat_map(|(_, rows)| rows)
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    for (title, rows) in groups {
        let _ = writeln!(page, "{header}{title}:{header:#}");
        for (label, about) in rows {
            let gap = " ".repeat(wide.saturating_sub(label.chars().count()));
            let _ = writeln!(page, "  {literal}{label}{literal:#}{gap}  {about}");
        }
        page.push('\n');
    }
}

/// `names` after `More:`, in lines that a terminal does not break.
fn more_lines(names: &[&str]) -> String {
    const INDENT: &str = "     ";
    let mut lines = String::new();
    let mut used = INDENT.len();
    for (n, name) in names.iter().enumerate() {
        let word = if n + 1 < names.len() {
            format!(" {name},")
        } else {
            format!(" {name}")
        };
        if used + word.len() > COLS {
            lines += "\n";
            lines += INDENT;
            used = INDENT.len();
        }
        used += word.len();
        lines += &word;
    }
    // why: the first line has the word `More:` in place of the indent
    lines
}

/// Gives `cmd` the help page that fits on one screen: the commands most people need, in two groups, and the names of the rest.
// why: the names and one-line descriptions are read from the command itself, so the page cannot drift from what clap parses
pub(crate) fn short(cmd: Command) -> Command {
    let groups: Vec<Group> = SHORT
        .iter()
        .map(|(title, names)| {
            let subs = names.iter().filter_map(|name| cmd.find_subcommand(name));
            let rows = subs.map(|sub| (sub.get_name().to_string(), about(sub)));
            ((*title).to_string(), rows.collect())
        })
        .collect();
    let is_shown = |name: &&str| SHORT.iter().any(|(_, names)| names.contains(name));
    let more: Vec<&str> = GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .filter(|name| !is_shown(name))
        .collect();

    let styles = cmd.get_styles().clone();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let name = cmd.get_name().to_string();
    let mut page = String::from("{usage-heading} {usage}\n\n");
    write_groups(&mut page, &cmd, &groups);
    let _ = writeln!(page, "{header}More:{header:#}{}", more_lines(&more));
    let _ = write!(
        page,
        "Run '{literal}{name} <cmd> --help{literal:#}' for details, '{literal}{name} help --all{literal:#}' for everything."
    );
    cmd.help_template(page)
}

/// Each command as the page of every command lists it: its names, and what it does.
fn full_rows<'a>(subs: impl Iterator<Item = &'a Command>) -> Vec<(String, String)> {
    subs.map(|sub| (label(sub), about(sub))).collect()
}

/// Gives `cmd` the help page of `helmroom help --all`: every command in its group with its other names, every option, and the examples.
pub(crate) fn full(cmd: Command) -> Command {
    let mut groups: Vec<Group> = GROUPS
        .iter()
        .map(|(title, names)| {
            let subs = names.iter().filter_map(|name| cmd.find_subcommand(name));
            ((*title).to_string(), full_rows(subs))
        })
        .collect();
    let mut seldom = full_rows(hidden(&cmd));
    seldom.push(("help".to_string(), ABOUT_HELP.to_string()));
    groups.push((SELDOM.to_string(), seldom));

    let styles = cmd.get_styles().clone();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let name = cmd.get_name().to_string();
    let mut page = String::from("{before-help}{about-with-newline}\n{usage-heading} {usage}\n\n");
    write_groups(&mut page, &cmd, &groups);
    let _ = write!(
        page,
        "{header}Options:{header:#}\n{{options}}\n\nRun '{literal}{name} <cmd> --help{literal:#}' for details.{{after-help}}"
    );
    cmd.help_template(page)
}

/// Whether these arguments ask for the page of every command: `help --all`, or `--all` next to `--help` or `-h`.
// why: clap's own `help` command takes the names of commands and nothing else. A `help` command of our own would have to switch clap's off, and that takes `help` away from every command below too, such as `helmroom captain help`
pub(crate) fn asks_for_everything(args: &[OsString]) -> bool {
    let is_all = |arg: &OsString| arg.as_os_str() == "--all";
    let is_help = |arg: &OsString| {
        ["help", "--help", "-h"]
            .iter()
            .any(|word| arg.as_os_str() == *word)
    };
    args.iter().any(is_all)
        && args.iter().any(is_help)
        && args.iter().all(|arg| is_all(arg) || is_help(arg))
}

/// Gives `cmd` the name this program was started under, the way clap does once it has read the arguments: the name of the file, which is `helmroom.exe` on Windows.
// why: a page that is printed before clap reads the arguments would call the program `helmroom` there, next to pages that call it `helmroom.exe`
pub(crate) fn named_as(cmd: Command, started: Option<&OsStr>) -> Command {
    let name = started
        .map(Path::new)
        .and_then(Path::file_name)
        .and_then(OsStr::to_str);
    match name {
        Some(name) => cmd.bin_name(name),
        None => cmd,
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;
    use crate::Cli;

    /// Checks that `parts` stand in `page` in this order.
    fn in_order(page: &str, parts: &[&str]) {
        let mut from = 0;
        for part in parts {
            let at = page[from..].find(part);
            assert!(at.is_some(), "`{part}` is missing or out of order:\n{page}");
            from += at.unwrap_or(0) + part.len();
        }
    }

    #[test]
    fn every_visible_command_is_in_exactly_one_group() {
        let cmd = Cli::command();
        let grouped: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, names)| names.iter().copied())
            .collect();
        for name in &grouped {
            assert!(
                cmd.find_subcommand(name)
                    .is_some_and(|sub| sub.get_name() == *name && !sub.is_hide_set()),
                "`{name}` is in a help group but is not a visible command"
            );
            assert_eq!(
                grouped.iter().filter(|other| other == &name).count(),
                1,
                "`{name}` is in two help groups"
            );
        }
        for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            assert!(
                grouped.contains(&sub.get_name()),
                "`{}` is missing from the help groups",
                sub.get_name()
            );
        }
        for (_, names) in SHORT {
            for name in *names {
                assert!(grouped.contains(name), "`{name}` is in no group");
            }
        }
        let hidden: Vec<&str> = hidden(&cmd).map(Command::get_name).collect();
        assert_eq!(hidden, ["hello", "inbox", "feedback", "completions"]);
    }

    #[test]
    fn the_main_help_fits_on_one_screen_and_names_every_command() {
        let page = crate::command().render_help().to_string();
        assert_eq!(
            page,
            crate::command().render_long_help().to_string(),
            "-h and --help print the same page"
        );
        // why: a terminal pane of 19 rows shows 18 lines and the next prompt, and one of 80 columns breaks a longer line in two
        assert!(page.lines().count() <= 18, "{page}");
        for line in page.lines() {
            assert!(line.chars().count() <= COLS, "wider than 80: `{line}`");
            assert_eq!(line, line.trim_end(), "`{line}` ends in spaces");
        }
        assert_eq!(
            page,
            "\
Usage: helmroom [OPTIONS] [COMMAND]

Get Started:
  setup      Choose your settings and start Helmroom
  open       Start Helmroom and open it in its app or your browser
  status     See whether Helmroom runs, and which AI tools are ready
  doctor     Find out what is wrong when something does not work
  update     Install the newest signed release

Manage:
  captain    Create, list and message your Captains
  crewmate   Add, list, steer or stop the crewmates of a Captain
  chat       Read and send messages in a chatroom
  workspace  Read and write the files a crew shares

More: demo, project, progress, card, pin, skill, schedule, sandbox, usage,
      providers, models, restart, config, mcp, uninstall
Run 'helmroom <cmd> --help' for details, 'helmroom help --all' for everything.
"
        );
        for left_out in ["System:", "Options:", "Examples:", "Commands:"] {
            assert!(!page.contains(left_out), "`{left_out}` in:\n{page}");
        }
        assert!(!page.contains('\x1b'), "plain help has no control codes");

        // why: a command that is not hidden has a line of its own with its own description, or is named in `More:`, once, so nobody has to guess that it exists. A hidden one is on neither
        let cmd = Cli::command();
        let more: Vec<&str> = page
            .split_once("More: ")
            .and_then(|(_, rest)| rest.split_once("\nRun "))
            .map_or_else(Vec::new, |(names, _)| {
                names.split(',').map(str::trim).collect()
            });
        for sub in cmd.get_subcommands() {
            let name = sub.get_name();
            let row = format!("\n  {name:<9}  {}\n", about(sub));
            let is_row = page.contains(&row);
            let is_named = more.contains(&name);
            if sub.is_hide_set() {
                assert!(!is_row && !is_named, "`{name}` is hidden");
            } else {
                assert!(is_row != is_named, "`{name}` on the one-screen help");
            }
        }
        for (old, new) in [("mission", "captain"), ("crew", "crewmate"), ("up", "open")] {
            assert_eq!(
                cmd.find_subcommand(old).map(Command::get_name),
                Some(new),
                "`{old}` keeps working"
            );
        }
    }

    #[test]
    fn help_all_lists_every_command_once_with_its_other_names() {
        let page = full(Cli::command()).render_help().to_string();
        in_order(
            &page,
            &[
                "Usage: helmroom [OPTIONS] [COMMAND]",
                "Get Started:",
                "Command Room:",
                "Knowledge, Timers & Sandboxes:",
                "Plans & Models:",
                "System:",
                "Rarely Needed:",
                "Options:",
                "Run 'helmroom <cmd> --help' for details.",
                "Examples:",
            ],
        );
        for line in [
            "  open (up)             Start Helmroom and open it in its app or your browser",
            "  setup                 Choose your settings and start Helmroom",
            "  status                See whether Helmroom runs, and which AI tools are ready",
            "  hello                 Show your AI tools as a crew card (saveable PNG)",
            "  captain (mission)     Create, list and message your Captains",
            "  crewmate (crew)       Add, list, steer or stop the crewmates of a Captain",
            "  project (projects)    Organize Captains into sidebar projects",
            "  card (cards)          Publish, list, update, or respond to interactive chat cards",
            "  schedule (schedules)  Manage daemon-owned scheduled timers",
            "  sandbox (sandboxes)   Manage MicroVM sandbox profiles and VMs",
            "  uninstall             Stop helmroomd and remove Helmroom binaries",
            "  inbox                 Read, post, and answer filtered human inbox items",
            "  completions           Generate shell completion scripts",
            "  help                  Print the one-screen help, or the help of the command you name",
            "      --json                     Emit machine-readable JSON to stdout",
        ] {
            assert_eq!(page.matches(line).count(), 1, "`{line}` in:\n{page}");
        }
        assert!(!page.contains("Commands:"), "{page}");
        assert!(!page.contains('\x1b'), "plain help has no control codes");

        // why: the page promises every command, so it is checked against the commands clap knows after it has added its own
        let mut cmd = Cli::command();
        cmd.build();
        let mut count = 0;
        for sub in cmd.get_subcommands() {
            let row = format!("\n  {} ", label(sub));
            assert_eq!(page.matches(&row).count(), 1, "`{row}` in:\n{page}");
            count += 1;
        }
        let rows = page
            .lines()
            .take_while(|line| *line != "Options:")
            .filter(|line| line.starts_with("  "))
            .count();
        assert_eq!(rows, count, "a row for each command and no other");
    }

    #[test]
    fn only_help_together_with_all_asks_for_every_command() {
        let asks = |args: &[&str]| {
            asks_for_everything(&args.iter().map(OsString::from).collect::<Vec<_>>())
        };
        for args in [
            &["help", "--all"][..],
            &["--help", "--all"],
            &["--all", "--help"],
            &["-h", "--all"],
        ] {
            assert!(asks(args), "{args:?}");
        }
        for args in [
            &[][..],
            &["help"],
            &["--help"],
            &["--all"],
            &["help", "captain"],
            &["help", "--all", "captain"],
            // why: `--all` is an option of this command, and it must still reach it
            &["sandbox", "list", "--all", "--help"],
            &["sandbox", "help", "--all"],
        ] {
            assert!(!asks(args), "{args:?}");
        }
    }

    #[test]
    fn a_page_printed_before_the_arguments_are_read_names_the_program_as_clap_does() {
        // why: clap is asked for the same page under the same name, so this holds whatever rule clap has for the name
        for started in [
            "helmroom",
            "/home/ada/.local/bin/helmroom",
            "bin/helmroom.exe",
        ] {
            let by_clap = crate::command()
                .try_get_matches_from([started, "-h"])
                .map_or_else(|page| page.render().to_string(), |_| String::new());
            let ours = named_as(crate::command(), Some(OsStr::new(started)))
                .render_help()
                .to_string();
            assert_eq!(ours, by_clap, "started as {started}");
        }
        let every = named_as(full(Cli::command()), Some(OsStr::new("bin/helmroom.exe")))
            .render_help()
            .to_string();
        assert!(
            every.contains("\nUsage: helmroom.exe [OPTIONS] [COMMAND]\n"),
            "{every}"
        );
        let unnamed = named_as(crate::command(), None).render_help().to_string();
        assert!(
            unnamed.starts_with("Usage: helmroom [OPTIONS] [COMMAND]\n"),
            "{unnamed}"
        );
    }
}
