//! The top of `helmroom --help`, with the commands in groups by what they are for, and the few lines a bare `helmroom` prints before it opens the command room.

use std::fmt::Write as _;

use clap::Command;

/// The groups of `helmroom --help`, in reading order.
// why: clap lists subcommands in one flat block. Every command that is not hidden stands in exactly one group here, and a test keeps it so
pub(crate) const GROUPS: &[(&str, &[&str])] = &[
    (
        "Get Started",
        &["open", "setup", "hello", "demo", "doctor", "update"],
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
    ("Plans & Models", &["providers", "models", "usage"]),
    ("System", &["restart", "config", "mcp", "uninstall"]),
];

/// A command as the help names it: `crewmate (crew)`.
fn label(sub: &Command) -> String {
    let aliases: Vec<&str> = sub.get_visible_aliases().collect();
    if aliases.is_empty() {
        sub.get_name().to_string()
    } else {
        format!("{} ({})", sub.get_name(), aliases.join(", "))
    }
}

/// The commands that work but are left out of the groups.
fn hidden(cmd: &Command) -> Vec<&str> {
    cmd.get_subcommands()
        .filter(|sub| sub.is_hide_set())
        .map(Command::get_name)
        .collect()
}

/// Gives `cmd` a help page that lists its subcommands under the headings of `groups`.
// why: the names, aliases and one-line descriptions are read from the command itself, so the page cannot drift from what clap parses
pub(crate) fn grouped(cmd: Command, groups: &[(&str, &[&str])]) -> Command {
    let styles = cmd.get_styles().clone();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let listed = || {
        groups
            .iter()
            .flat_map(|(_, names)| names.iter())
            .filter_map(|name| cmd.find_subcommand(name))
    };
    let wide = listed().map(|sub| label(sub).chars().count()).max();
    let wide = wide.unwrap_or(0);

    let mut page = String::from("{before-help}{about-with-newline}\n{usage-heading} {usage}\n\n");
    for (title, names) in groups {
        let _ = writeln!(page, "{header}{title}:{header:#}");
        for sub in names.iter().filter_map(|name| cmd.find_subcommand(name)) {
            let label = label(sub);
            let gap = " ".repeat(wide.saturating_sub(label.chars().count()));
            let about = sub.get_about().map(ToString::to_string).unwrap_or_default();
            let _ = writeln!(page, "  {literal}{label}{literal:#}{gap}  {about}");
        }
        page.push('\n');
    }
    let _ = writeln!(page, "{header}Options:{header:#}\n{{options}}\n");
    let name = cmd.get_name().to_string();
    let _ = write!(
        page,
        "Run '{literal}{name} <cmd> --help{literal:#}' for details."
    );
    let more = hidden(&cmd);
    if !more.is_empty() {
        let _ = write!(page, " More commands: {}.", more.join(", "));
    }
    page.push_str("{after-help}");
    cmd.help_template(page)
}

/// What a bare `helmroom` prints in a terminal before it opens the command room.
pub(crate) fn welcome(is_colored: bool) -> String {
    let (wheel, bold, dim, plain) = if is_colored {
        ("\x1b[1;38;5;202m", "\x1b[1m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };
    let version = env!("CARGO_PKG_VERSION");
    let mut text = format!(
        "{wheel}☸ helmroom{plain} {dim}{version} · your local multi-agent command room{plain}\n\n"
    );
    for (command, what) in [
        (
            "helmroom open",
            "start helmroomd and open the app (starting now)",
        ),
        ("helmroom setup", "guided setup, ready check and quickstart"),
        (
            "helmroom --help",
            "every command, grouped by what it is for",
        ),
    ] {
        let _ = writeln!(text, "  {bold}{command:<16}{plain} {dim}{what}{plain}");
    }
    text
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;
    use crate::Cli;

    fn page() -> String {
        crate::command().render_help().to_string()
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
        assert_eq!(hidden(&cmd), ["inbox", "feedback", "completions"]);
    }

    #[test]
    fn help_lists_the_groups_in_order_and_names_each_command_once() {
        let page = page();
        let mut from = 0;
        for heading in [
            "Usage: helmroom [OPTIONS] [COMMAND]",
            "Get Started:",
            "Command Room:",
            "Knowledge, Timers & Sandboxes:",
            "Plans & Models:",
            "System:",
            "Options:",
            "Run 'helmroom <cmd> --help' for details. More commands: inbox, feedback, completions.",
            "Examples:",
        ] {
            let at = page[from..].find(heading);
            assert!(
                at.is_some(),
                "`{heading}` is missing or out of order:\n{page}"
            );
            from += at.unwrap_or(0) + heading.len();
        }
        for line in [
            "  open (up)             Start helmroomd and open the Helmroom desktop app or console",
            "  setup                 Interactive guided setup, provider check, and quickstart TUI",
            "  hello                 Interactive first-install crew card (saveable PNG)",
            "  captain (mission)     Create and manage Captains and Captain-to-Captain messaging",
            "  crewmate (crew)       Spawn, list, steer, or stop nested crewmates",
            "  project (projects)    Organize Captains into sidebar projects",
            "  schedule (schedules)  Manage daemon-owned scheduled timers",
            "  sandbox (sandboxes)   Manage MicroVM sandbox profiles and VMs",
            "  uninstall             Stop helmroomd and remove Helmroom binaries",
            "      --json                     Emit machine-readable JSON to stdout",
        ] {
            assert_eq!(page.matches(line).count(), 1, "`{line}` in:\n{page}");
        }
        for pruned in ["  inbox ", "  feedback ", "  completions ", "Commands:"] {
            assert!(!page.contains(pruned), "`{pruned}` in:\n{page}");
        }
        assert!(!page.contains('\x1b'), "plain help has no control codes");
    }

    #[test]
    fn the_welcome_names_the_three_ways_in_and_is_plain_without_colour() {
        let plain = welcome(false);
        assert!(!plain.contains('\x1b'), "{plain:?}");
        for text in [
            concat!("☸ helmroom ", env!("CARGO_PKG_VERSION")),
            "helmroom open",
            "helmroom setup",
            "helmroom --help",
        ] {
            assert!(plain.contains(text), "{text} in {plain}");
        }
        assert!(plain.lines().all(|line| line.chars().count() <= 76));
        assert!(welcome(true).contains("\x1b[1;38;5;202m☸ helmroom\x1b[0m"));
    }
}
