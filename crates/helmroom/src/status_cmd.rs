//! `helmroom status`: whether Helmroom runs, where, and with which AI tools. It changes nothing.

use helmroom_core::error::{CaptainError, ErrorCode};
use serde_json::json;

use crate::config::{config_path, saved_config_path};
use crate::moment::in_home;
use crate::room::{self, Found};
use crate::scan::{self, Readiness, Tool};
use crate::setup_cmd::tool_report;
use crate::tui::{Ink, Line};

pub(crate) const NOT_SET_UP: &str = "Helmroom is not set up yet. Run: helmroom setup";

pub(crate) struct Asked {
    pub url: String,
    pub token: Option<String>,
    pub is_set_up: bool,
    pub is_json: bool,
    pub has_colour: bool,
}

/// `Claude, Codex ready · Grok needs a sign-in`
pub(crate) fn tools_line(tools: &[Tool]) -> String {
    let names = |wanted| {
        let names = tools.iter().filter(|tool| tool.readiness() == wanted);
        let names: Vec<&str> = names.map(|tool| tool.plan.display_name()).collect();
        names.join(", ")
    };
    let ready = names(Readiness::Ready);
    let waiting = names(Readiness::NeedsSignIn);
    match (ready.is_empty(), waiting.is_empty()) {
        (true, true) => "none found yet; helmroom setup shows how to add one".to_string(),
        (true, false) => format!("{waiting}: not signed in yet"),
        (false, true) => format!("{ready} ready"),
        (false, false) => format!("{ready} ready · not signed in yet: {waiting}"),
    }
}

/// The lines of `helmroom status` for a Helmroom that is set up.
fn lines(url: &str, found: &Found, tools: &[Tool]) -> Vec<Line> {
    let mine = env!("CARGO_PKG_VERSION");
    let label = |label: &str| Line::new().dim(format!("  {label:<10}"));
    let mut lines = match found {
        Found::Running(room) => vec![
            Line::new()
                .add(Ink::Good, "✓")
                .bold(" Helmroom is running")
                .plain(format!(" at {url}")),
            label("Version").plain(if room.version == mine {
                mine.to_string()
            } else {
                format!(
                    "{}, and this program is {mine}. Run: helmroom restart",
                    room.version
                )
            }),
            label("Captains").plain(match room.captains {
                Some(0) => "none yet".to_string(),
                Some(count) => count.to_string(),
                None => "it asks for an access token; helmroom setup saves one".to_string(),
            }),
        ],
        Found::Startable => vec![
            Line::new()
                .add(Ink::Warn, "!")
                .bold(" Helmroom is stopped.")
                .plain(" Start it with: helmroom open"),
        ],
        Found::Down(why) => vec![
            Line::new()
                .add(Ink::Warn, "!")
                .bold(" Helmroom cannot be reached")
                .plain(format!(" at {url}: {why}")),
            label("Change").plain("helmroom setup"),
        ],
    };
    lines.push(label("AI tools").plain(tools_line(tools)));
    if let Some(path) = saved_config_path() {
        lines.push(label("Settings").plain(in_home(&path)));
    }
    lines
}

pub(crate) async fn handle_status(asked: &Asked) -> Result<u8, CaptainError> {
    let (found, tools) = tokio::join!(
        room::look(&asked.url, asked.token.as_deref()),
        tokio::task::spawn_blocking(scan::tools_here),
    );
    let tools = tools.unwrap_or_default();
    let running = match &found {
        Found::Running(room) => Some(room),
        Found::Startable | Found::Down(_) => None,
    };
    let is_set_up = asked.is_set_up || running.is_some();
    if asked.is_json {
        let status = match &found {
            _ if !is_set_up => "not_set_up",
            Found::Running(_) => "running",
            Found::Startable => "stopped",
            Found::Down(_) => "unreachable",
        };
        let problem = match &found {
            Found::Down(why) if is_set_up => Some(why),
            _ => None,
        };
        crate::emit_json(&json!({
            "status": status,
            "version": env!("CARGO_PKG_VERSION"),
            // why: an address where nothing was ever set up is not one to connect to
            "url": is_set_up.then_some(&asked.url),
            "daemon_version": running.map(|room| &room.version),
            "captains": running.and_then(|room| room.captains),
            "needs_token": running.is_some_and(room::Room::is_locked),
            "problem": problem,
            "config_path": config_path().display().to_string(),
            "tools": tools.iter().map(tool_report).collect::<Vec<_>>(),
        }))?;
    } else if is_set_up {
        for line in lines(&asked.url, &found, &tools) {
            crate::print_out(&line.paint(asked.has_colour));
        }
    } else {
        crate::print_out(NOT_SET_UP);
    }
    Ok(u8::from(running.is_none()))
}

/// Why `helmroom doctor` got no answer, in words that say what to do next.
pub(crate) async fn why_no_doctor(is_set_up: bool, url: &str, err: CaptainError) -> CaptainError {
    let new = |message: String, hint: &str| {
        CaptainError::new(ErrorCode::ProviderUnavailable, message, hint)
    };
    match room::look(url, None).await {
        Found::Running(_) => err,
        _ if !is_set_up => new(
            NOT_SET_UP.to_string(),
            "There is nothing to check before that.",
        ),
        Found::Startable => new(
            format!("Helmroom is stopped at {url}"),
            "Start it with `helmroom open`, then run `helmroom doctor` again.",
        ),
        Found::Down(why) => new(
            format!("Helmroom cannot be reached at {url}: {why}."),
            "Choose another address with `helmroom setup`.",
        ),
    }
}
