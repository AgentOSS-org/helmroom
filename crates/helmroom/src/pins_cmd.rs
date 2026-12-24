use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::Subcommand;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::pins::{
    CreatePinRequest, DeletePinResponse, ListPinsResponse, PIN_BODY_MAX_BYTES, PinId, PinItem,
    PinScope, UpdatePinRequest,
};
use helmroom_core::types::{MissionId, ProjectId, WorkerId};
use reqwest::Method;
use url::form_urlencoded;

use crate::client::ApiClient;

#[derive(Debug, Subcommand)]
pub enum PinCmd {
    #[command(about = "List persistent pins filtered by scope, target, tag, or search query")]
    List {
        #[arg(long, help = "Filter by scope (global|project|mission|worker)")]
        scope: Option<String>,
        #[arg(long, help = "Filter by project ID")]
        project: Option<String>,
        #[arg(long, help = "Filter by mission ID")]
        mission: Option<String>,
        #[arg(long = "worker", alias = "crewmate", help = "Filter by crewmate ID")]
        worker: Option<String>,
        #[arg(long, help = "Filter by tag")]
        tag: Option<String>,
        #[arg(
            long = "query",
            alias = "q",
            help = "Substring search across title, body, and tags"
        )]
        query: Option<String>,
        #[arg(
            long = "crewmates-visible",
            value_name = "true|false",
            help = "Filter by crewmate visibility (true|false)"
        )]
        crewmates_visible: Option<bool>,
    },
    #[command(about = "Create a persistent pin from inline text, a file, or a chat message")]
    Add {
        #[arg(long, help = "Short title (1..=200 chars)")]
        title: String,
        #[arg(long, help = "Pin body text (markdown or code snippet)")]
        body: Option<String>,
        #[arg(long = "body-file", help = "Read pin body from a UTF-8 file")]
        body_file: Option<PathBuf>,
        #[arg(
            long = "from-message",
            help = "Source chat message ID (auto-fills body if omitted)"
        )]
        from_message: Option<String>,
        #[arg(long, help = "Pin scope (global|project|mission|worker)")]
        scope: Option<String>,
        #[arg(long, help = "Project ID (for project-scoped pins)")]
        project: Option<String>,
        #[arg(long, help = "Mission ID (for mission- or worker-scoped pins)")]
        mission: Option<String>,
        #[arg(
            long = "worker",
            alias = "crewmate",
            help = "Crewmate ID (for worker-scoped pins)"
        )]
        worker: Option<String>,
        #[arg(long = "tag", help = "Tag token (repeatable)")]
        tags: Vec<String>,
        #[arg(
            long = "agent-context",
            default_value_t = false,
            help = "Include this pin in matching agent system prompts"
        )]
        agent_context: bool,
        #[arg(
            long = "crewmates-visible",
            value_name = "true|false",
            help = "Let crewmates read this pin (true|false, default true)"
        )]
        crewmates_visible: Option<bool>,
        #[arg(
            long = "captain-only",
            conflicts_with = "crewmates_visible",
            help = "Hide this pin from crewmates (same as --crewmates-visible false)"
        )]
        captain_only: bool,
    },
    #[command(about = "Show the full content of a pin")]
    Show {
        #[arg(help = "Pin ID (e.g. pin-1a2b3c4d)")]
        pin_id: String,
    },
    #[command(about = "Edit an existing pin")]
    Edit {
        #[arg(help = "Pin ID (e.g. pin-1a2b3c4d)")]
        pin_id: String,
        #[arg(long, help = "Updated title")]
        title: Option<String>,
        #[arg(long, help = "Updated body text")]
        body: Option<String>,
        #[arg(long = "body-file", help = "Read updated body from a UTF-8 file")]
        body_file: Option<PathBuf>,
        #[arg(long, help = "Updated scope (global|project|mission|worker)")]
        scope: Option<String>,
        #[arg(long, help = "Updated project ID")]
        project: Option<String>,
        #[arg(long, help = "Updated mission ID")]
        mission: Option<String>,
        #[arg(long = "worker", alias = "crewmate", help = "Updated crewmate ID")]
        worker: Option<String>,
        #[arg(long = "tag", help = "Replace tags with these tokens (repeatable)")]
        tags: Vec<String>,
        #[arg(long = "clear-tags", default_value_t = false, help = "Clear all tags")]
        clear_tags: bool,
        #[arg(
            long = "agent-context",
            help = "Share pin in matching agent context (true|false)"
        )]
        agent_context: Option<bool>,
        #[arg(
            long = "crewmates-visible",
            value_name = "true|false",
            help = "Let crewmates read this pin (true|false)"
        )]
        crewmates_visible: Option<bool>,
        #[arg(
            long = "captain-only",
            conflicts_with = "crewmates_visible",
            help = "Hide this pin from crewmates (same as --crewmates-visible false)"
        )]
        captain_only: bool,
    },
    #[command(visible_alias = "rm", about = "Delete a pin permanently")]
    Delete {
        #[arg(help = "Pin ID (e.g. pin-1a2b3c4d)")]
        pin_id: String,
    },
}

fn read_body_file(path: &PathBuf) -> Result<String, CaptainError> {
    let content = fs::read_to_string(path).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Failed reading --body-file '{}': {err}", path.display()),
            "Check that the file exists, is readable, and contains valid UTF-8.",
        )
    })?;
    if content.len() > PIN_BODY_MAX_BYTES {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "--body-file '{}' exceeds {PIN_BODY_MAX_BYTES} byte limit.",
                path.display()
            ),
            format!("Shorten the file to {PIN_BODY_MAX_BYTES} bytes or fewer."),
        ));
    }
    Ok(content)
}

fn emit_json<T: serde::Serialize>(val: &T) -> Result<(), CaptainError> {
    let text = serde_json::to_string_pretty(val).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed encoding JSON output: {err}"),
            "Retry the command.",
        )
    })?;
    print_line(&text);
    Ok(())
}

fn print_line(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
}

const fn visibility_badge(pin: &PinItem) -> &'static str {
    match pin.scope {
        PinScope::Worker => "[crewmate]",
        _ if pin.visible_to_crewmates => "[captain+crewmates]",
        _ => "[captain-only]",
    }
}

const fn visibility_label(pin: &PinItem) -> &'static str {
    match pin.scope {
        PinScope::Worker => "Captain and this crewmate",
        _ if pin.visible_to_crewmates => "Captain & crewmates",
        _ => "Captain only",
    }
}

fn format_scope_label(pin: &PinItem) -> String {
    match pin.scope {
        PinScope::Global => "global".to_string(),
        PinScope::Project => format!(
            "project:{}",
            pin.project_id.as_ref().map_or("?", ProjectId::as_str)
        ),
        PinScope::Mission => format!(
            "mission:{}",
            pin.mission_id.as_ref().map_or("?", MissionId::as_str)
        ),
        PinScope::Worker => format!(
            "worker:{}",
            pin.worker_id.as_ref().map_or("?", WorkerId::as_str)
        ),
    }
}

pub async fn handle_pin_cmd(
    api: &ApiClient,
    json: bool,
    action: PinCmd,
) -> Result<(), CaptainError> {
    match action {
        PinCmd::List {
            scope,
            project,
            mission,
            worker,
            tag,
            query,
            crewmates_visible,
        } => {
            let mut ser = form_urlencoded::Serializer::new(String::new());
            if let Some(s) = scope {
                let parsed = PinScope::parse(&s)?;
                ser.append_pair("scope", parsed.as_str());
            }
            if let Some(p) = project {
                let parsed = ProjectId::parse(&p)?;
                ser.append_pair("project_id", parsed.as_str());
            }
            if let Some(m) = mission {
                let parsed = MissionId::parse(&m)?;
                ser.append_pair("mission_id", parsed.as_str());
            }
            if let Some(w) = worker {
                let parsed = WorkerId::parse(&w)?;
                ser.append_pair("worker_id", parsed.as_str());
            }
            if let Some(t) = tag {
                ser.append_pair("tag", t.trim());
            }
            if let Some(q) = query {
                ser.append_pair("q", q.trim());
            }
            if let Some(v) = crewmates_visible {
                ser.append_pair("visible_to_crewmates", if v { "true" } else { "false" });
            }
            let qs = ser.finish();
            let path = if qs.is_empty() {
                "/v1/pins".to_string()
            } else {
                format!("/v1/pins?{qs}")
            };
            let resp: ListPinsResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json {
                emit_json(&resp)?;
            } else if resp.pins.is_empty() {
                print_line("No pins found.");
            } else {
                for pin in resp.pins {
                    let ctx_badge = if pin.include_in_agent_context {
                        " [agent-ctx]"
                    } else {
                        ""
                    };
                    let tags_str = if pin.tags.is_empty() {
                        String::new()
                    } else {
                        format!("  #{}", pin.tags.join(" #"))
                    };
                    print_line(&format!(
                        "{:<13} {:<20} {:<20} {}{}{}",
                        pin.id.as_str(),
                        format_scope_label(&pin),
                        visibility_badge(&pin),
                        pin.title,
                        ctx_badge,
                        tags_str
                    ));
                }
            }
            Ok(())
        }
        PinCmd::Add {
            title,
            body,
            body_file,
            from_message,
            scope,
            project,
            mission,
            worker,
            tags,
            agent_context,
            crewmates_visible,
            captain_only,
        } => {
            if body.is_some() && body_file.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Pass either --body or --body-file, not both.",
                    "Remove one of --body or --body-file.",
                ));
            }
            let resolved_body = match (body, body_file) {
                (Some(text), None) => Some(text),
                (None, Some(path)) => Some(read_body_file(&path)?),
                (None, None) => None,
                (Some(_), Some(_)) => unreachable!(),
            };
            if resolved_body.is_none() && from_message.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Pin content is required.",
                    "Pass --body \"<text>\", --body-file <path>, or --from-message <msg_id>.",
                ));
            }

            let project_id = project.as_deref().map(ProjectId::parse).transpose()?;
            let mission_id = mission.as_deref().map(MissionId::parse).transpose()?;
            let worker_id = worker.as_deref().map(WorkerId::parse).transpose()?;
            let resolved_scope = match scope.as_deref() {
                Some(raw) => PinScope::parse(raw)?,
                None => {
                    if worker_id.is_some() {
                        PinScope::Worker
                    } else if mission_id.is_some() {
                        PinScope::Mission
                    } else if project_id.is_some() {
                        PinScope::Project
                    } else {
                        PinScope::Global
                    }
                }
            };

            let payload = CreatePinRequest {
                scope: resolved_scope,
                project_id,
                mission_id,
                worker_id,
                source_message_id: from_message,
                title,
                body: resolved_body,
                tags,
                include_in_agent_context: agent_context,
                visible_to_crewmates: !captain_only && crewmates_visible.unwrap_or(true),
            };
            let pin: PinItem = api
                .request_json(Method::POST, "/v1/pins", Some(&payload))
                .await?;
            if json {
                emit_json(&pin)?;
            } else {
                print_line(&format!(
                    "Pinned {} ({}) {} - {}",
                    pin.id.as_str(),
                    format_scope_label(&pin),
                    visibility_badge(&pin),
                    pin.title
                ));
            }
            Ok(())
        }
        PinCmd::Show { pin_id } => {
            let pid = PinId::parse(&pin_id)?;
            let pin: PinItem = api
                .request_json::<(), _>(Method::GET, &format!("/v1/pins/{}", pid.as_str()), None)
                .await?;
            if json {
                emit_json(&pin)?;
            } else {
                print_line(&format!("ID      : {}", pin.id.as_str()));
                print_line(&format!("Title   : {}", pin.title));
                print_line(&format!("Scope   : {}", format_scope_label(&pin)));
                print_line(&format!("Visible : {}", visibility_label(&pin)));
                if !pin.tags.is_empty() {
                    print_line(&format!("Tags    : {}", pin.tags.join(", ")));
                }
                print_line(&format!(
                    "Context : {}",
                    match (pin.include_in_agent_context, pin.is_captain_only()) {
                        (false, _) => "not in prompts",
                        (true, true) => "in the Captain prompt",
                        (true, false) => "in matching agent prompts",
                    }
                ));
                if let Some(ref src) = pin.source_message_id {
                    print_line(&format!("Source  : message {src}"));
                }
                print_line(&format!("PinnedBy: {}", pin.pinned_by));
                print_line("---");
                print_line(&pin.body);
            }
            Ok(())
        }
        PinCmd::Edit {
            pin_id,
            title,
            body,
            body_file,
            scope,
            project,
            mission,
            worker,
            tags,
            clear_tags,
            agent_context,
            crewmates_visible,
            captain_only,
        } => {
            let pid = PinId::parse(&pin_id)?;
            if body.is_some() && body_file.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Pass either --body or --body-file, not both.",
                    "Remove one of --body or --body-file.",
                ));
            }
            let resolved_body = match (body, body_file) {
                (Some(text), None) => Some(text),
                (None, Some(path)) => Some(read_body_file(&path)?),
                (None, None) => None,
                (Some(_), Some(_)) => unreachable!(),
            };
            let resolved_tags = if clear_tags {
                Some(Vec::new())
            } else if !tags.is_empty() {
                Some(tags)
            } else {
                None
            };
            let visible_to_crewmates = if captain_only {
                Some(false)
            } else {
                crewmates_visible
            };
            let parsed_scope = scope.as_deref().map(PinScope::parse).transpose()?;
            let project_id = project.as_deref().map(ProjectId::parse).transpose()?;
            let mission_id = mission.as_deref().map(MissionId::parse).transpose()?;
            let worker_id = worker.as_deref().map(WorkerId::parse).transpose()?;

            if title.is_none()
                && resolved_body.is_none()
                && parsed_scope.is_none()
                && project_id.is_none()
                && mission_id.is_none()
                && worker_id.is_none()
                && resolved_tags.is_none()
                && agent_context.is_none()
                && visible_to_crewmates.is_none()
            {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "No fields specified to update.",
                    "Pass at least one of --title, --body, --body-file, --scope, --tag, --clear-tags, --agent-context, --crewmates-visible, or --captain-only.",
                ));
            }

            let payload = UpdatePinRequest {
                title,
                body: resolved_body,
                scope: parsed_scope,
                project_id,
                mission_id,
                worker_id,
                tags: resolved_tags,
                include_in_agent_context: agent_context,
                visible_to_crewmates,
            };
            let pin: PinItem = api
                .request_json(
                    Method::PATCH,
                    &format!("/v1/pins/{}", pid.as_str()),
                    Some(&payload),
                )
                .await?;
            if json {
                emit_json(&pin)?;
            } else {
                print_line(&format!(
                    "Updated {} ({}) {} - {}",
                    pin.id.as_str(),
                    format_scope_label(&pin),
                    visibility_badge(&pin),
                    pin.title
                ));
            }
            Ok(())
        }
        PinCmd::Delete { pin_id } => {
            let pid = PinId::parse(&pin_id)?;
            let resp: DeletePinResponse = api
                .request_json::<(), _>(Method::DELETE, &format!("/v1/pins/{}", pid.as_str()), None)
                .await?;
            if json {
                emit_json(&resp)?;
            } else {
                print_line(&format!("Deleted pin {}", resp.id.as_str()));
            }
            Ok(())
        }
    }
}
