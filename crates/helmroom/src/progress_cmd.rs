use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;

use clap::Subcommand;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::progress::{
    CardId, CardStatus, ChatCard, DefaultRoleRoutingResponse, EnableHillclimbRequest,
    ListChatCardsResponse, MAX_PROGRESS_JSON_BYTES, MissionProgress, MissionProgressResponse,
    MissionRoleRoutingResponse, ModelSelector, PauseMissionProgressRequest, PostChatCardRequest,
    RespondChatCardRequest, RespondChatCardResponse, RoleRoutingConfig, RoleRoutingSource,
    UpdateChatCardRequest, UpsertMissionProgressRequest,
};
use helmroom_core::types::{Mission, MissionId, WorkerId};
use reqwest::Method;
use serde_json::Value;
use url::form_urlencoded;

use crate::client::ApiClient;

#[derive(Debug, Subcommand)]
pub enum ProgressCmd {
    #[command(about = "Show the active mission progress banner and pop-down sheet state")]
    Show {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
    },
    #[command(about = "Publish or update mission progress from a JSON file, inline JSON, or stdin")]
    Set {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
        #[arg(
            long,
            conflicts_with = "json_data",
            help = "Path to a JSON file containing UpsertMissionProgressRequest"
        )]
        file: Option<PathBuf>,
        #[arg(
            long = "json-data",
            alias = "data",
            conflicts_with = "file",
            help = "Inline JSON string containing UpsertMissionProgressRequest"
        )]
        json_data: Option<String>,
    },
    #[command(about = "Remove the mission progress banner so the room returns to standard chat")]
    Clear {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
    },
    #[command(about = "Pause agent fleet spawning for this mission")]
    Pause {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
    },
    #[command(about = "Resume agent fleet spawning for this mission (human operator only)")]
    Resume {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
    },
    #[command(
        about = "Permanently enable one-way Hillclimb mode for this mission (human operator only)"
    )]
    EnableHillclimb {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
    },
    #[command(about = "Show which specialist models a Captain uses and where they were set")]
    Roles {
        #[arg(
            long,
            global = true,
            conflicts_with = "global",
            help = "Mission ID (defaults to $HELMROOM_MISSION_ID)"
        )]
        mission: Option<String>,
        #[arg(long, global = true, help = "Use workspace defaults (operator only)")]
        global: bool,
        #[command(subcommand)]
        action: Option<RoleAction>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RoleAction {
    #[command(
        about = "Set specialist models from a JSON file, inline JSON or stdin (operator only)"
    )]
    Set {
        #[arg(
            long,
            conflicts_with = "json_data",
            help = "Path to a JSON role routing configuration"
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            alias = "data",
            help = "JSON object containing roles and optional free model settings"
        )]
        json_data: Option<String>,
    },
    #[command(
        about = "Restore workspace defaults for a Captain, or clear them with --global (operator only)"
    )]
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum CardCmd {
    #[command(about = "Publish an interactive chat card inline in the room stream")]
    Post {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
        #[arg(
            long = "crewmate",
            alias = "worker",
            help = "Optional crewmate room ID (omit for Captain root room)"
        )]
        worker: Option<String>,
        #[arg(
            long,
            conflicts_with = "json_data",
            help = "Path to a JSON file containing PostChatCardRequest"
        )]
        file: Option<PathBuf>,
        #[arg(
            long = "json-data",
            alias = "data",
            conflicts_with = "file",
            help = "Inline JSON string containing PostChatCardRequest"
        )]
        json_data: Option<String>,
    },
    #[command(about = "List interactive chat cards in a mission")]
    List {
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
        #[arg(
            long = "crewmate",
            alias = "worker",
            help = "Filter by crewmate room ID"
        )]
        worker: Option<String>,
        #[arg(long, help = "Filter by status (open|resolved|dismissed)")]
        status: Option<String>,
    },
    #[command(about = "Update an existing interactive card's status or payload in place")]
    Update {
        #[arg(help = "Card ID (e.g. card-1a2b3c4d5e)")]
        card_id: String,
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
        #[arg(long, help = "Updated status (open|resolved|dismissed)")]
        status: Option<String>,
        #[arg(
            long,
            conflicts_with = "json_data",
            help = "Path to a JSON file containing replacement card payload"
        )]
        file: Option<PathBuf>,
        #[arg(
            long = "json-data",
            alias = "data",
            conflicts_with = "file",
            help = "Inline JSON string containing replacement card payload"
        )]
        json_data: Option<String>,
    },
    #[command(about = "Respond to an interactive card as the human operator")]
    Respond {
        #[arg(help = "Card ID (e.g. card-1a2b3c4d5e)")]
        card_id: String,
        #[arg(long, help = "Mission ID (defaults to $HELMROOM_MISSION_ID)")]
        mission: Option<String>,
        #[arg(long, help = "Declared action ID to trigger")]
        action: Option<String>,
        #[arg(long, help = "Declared A/B option ID to select or flag")]
        option: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Mark the chosen A/B option as flagged"
        )]
        flagged: bool,
        #[arg(long, help = "Optional note attached to the response")]
        note: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Resolve without posting a human chat reply message"
        )]
        silent: bool,
    },
}

fn resolve_mission_id(raw: Option<String>) -> Result<MissionId, CaptainError> {
    if let Some(m) = raw.filter(|s| !s.trim().is_empty()) {
        return MissionId::parse(&m);
    }
    if let Ok(env_m) = std::env::var("HELMROOM_MISSION_ID")
        && !env_m.trim().is_empty()
    {
        return MissionId::parse(&env_m);
    }
    Err(CaptainError::new(
        ErrorCode::InvalidInput,
        "Mission ID is required.",
        "Pass --mission <mission_id> or set HELMROOM_MISSION_ID.",
    ))
}

fn role_routing_path(mission: Option<String>, global: bool) -> Result<String, CaptainError> {
    // Clap checks conflicts at each level, so also catch flags split across a subcommand.
    if global && mission.is_some() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Choose one scope for specialist models.",
            "Pass either --mission <id> or --global.",
        ));
    }
    if global {
        return Ok("/v1/settings/role-routing".to_string());
    }
    let mid = resolve_mission_id(mission)?;
    Ok(format!("/v1/missions/{}/role-routing", mid.as_str()))
}

fn parse_role_config(raw: &str) -> Result<RoleRoutingConfig, CaptainError> {
    let invalid = |err: serde_json::Error| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid role routing JSON: {err}"),
            "Provide a role routing configuration or the output of 'helmroom progress roles --json'.",
        )
    };
    // Accept a saved CLI response as well as the PUT body. Ignoring a response
    // wrapper would otherwise silently replace every rule with an empty list.
    let value: Value = serde_json::from_str(raw).map_err(invalid)?;
    let config = value.get("config").unwrap_or(&value);
    if !["roles", "allow_any_free_models", "approved_free_models"]
        .iter()
        .any(|key| config.get(*key).is_some())
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "The JSON contains no role settings.",
            "Provide a roles array or use 'helmroom progress roles reset'.",
        ));
    }
    let config: RoleRoutingConfig = serde::Deserialize::deserialize(config).map_err(invalid)?;
    config.validate()
}

fn read_json_input(
    file: Option<PathBuf>,
    json_data: Option<String>,
    max_bytes: usize,
) -> Result<String, CaptainError> {
    let raw = match (file, json_data) {
        (Some(path), None) => fs::read_to_string(&path).map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed reading JSON file '{}': {err}", path.display()),
                "Check that the file exists and contains valid UTF-8 JSON.",
            )
        })?,
        (None, Some(text)) => text,
        (None, None) => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|err| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Failed reading JSON from stdin: {err}"),
                    "Pass --file <path>, --json-data '<json>', or pipe JSON into stdin.",
                )
            })?;
            buf
        }
        (Some(_), Some(_)) => unreachable!(),
    };
    if raw.trim().is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "JSON payload is empty.",
            "Pass --file <path>, --json-data '<json>', or pipe JSON into stdin.",
        ));
    }
    if raw.len() > max_bytes {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("JSON payload exceeds {max_bytes} byte limit."),
            "Trim long fields and retry.",
        ));
    }
    Ok(raw)
}

fn print_line(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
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

pub async fn handle_progress_cmd(
    api: &ApiClient,
    json: bool,
    action: ProgressCmd,
) -> Result<(), CaptainError> {
    match action {
        ProgressCmd::Show { mission } => {
            let mid = resolve_mission_id(mission)?;
            let resp: MissionProgressResponse = api
                .request_json::<(), _>(
                    Method::GET,
                    &format!("/v1/missions/{}/progress", mid.as_str()),
                    None,
                )
                .await?;
            if json {
                emit_json(&resp)?;
            } else if let Some(prog) = resp.progress {
                let title = prog.payload.title.as_deref().unwrap_or("Mission progress");
                let paused_tag = if prog.paused { " [PAUSED]" } else { "" };
                print_line(&format!(
                    "{title}{paused_tag} (updated by {})",
                    prog.updated_by
                ));
                for slot in &prog.payload.slots {
                    let delta = slot
                        .delta
                        .as_deref()
                        .map_or(String::new(), |d| format!("  {d}"));
                    let lock = if slot.locked { " [locked]" } else { "" };
                    print_line(&format!(
                        "  {:<18} {}{}{}",
                        slot.label, slot.value, delta, lock
                    ));
                }
                let sealed = prog.payload.splits.iter().filter(|s| s.sealed).count();
                print_line(&format!(
                    "  ideas={} learnings={} splits={} (sealed={})",
                    prog.payload.ideas.len(),
                    prog.payload.learnings.len(),
                    prog.payload.splits.len(),
                    sealed
                ));
            } else {
                print_line("No progress banner set for this mission.");
            }
            Ok(())
        }
        ProgressCmd::Set {
            mission,
            file,
            json_data,
        } => {
            let mid = resolve_mission_id(mission)?;
            let raw = read_json_input(file, json_data, MAX_PROGRESS_JSON_BYTES * 2)?;
            let req: UpsertMissionProgressRequest = serde_json::from_str(&raw).map_err(|err| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid progress JSON: {err}"),
                    "Provide a JSON object matching MissionProgressPayload (slots, sparkline, chart, ideas, learnings, splits).",
                )
            })?;
            let prog: MissionProgress = api
                .request_json(
                    Method::PUT,
                    &format!("/v1/missions/{}/progress", mid.as_str()),
                    Some(&req),
                )
                .await?;
            if json {
                emit_json(&prog)?;
            } else {
                let sealed = prog.payload.splits.iter().filter(|s| s.sealed).count();
                print_line(&format!(
                    "Updated progress for {} ({} slots, {} ideas, {} sealed vaults).",
                    prog.mission_id.as_str(),
                    prog.payload.slots.len(),
                    prog.payload.ideas.len(),
                    sealed
                ));
            }
            Ok(())
        }
        ProgressCmd::Clear { mission } => {
            let mid = resolve_mission_id(mission)?;
            let resp: Value = api
                .request_json::<(), _>(
                    Method::DELETE,
                    &format!("/v1/missions/{}/progress", mid.as_str()),
                    None,
                )
                .await?;
            if json {
                emit_json(&resp)?;
            } else {
                print_line(&format!("Cleared mission progress for {}.", mid.as_str()));
            }
            Ok(())
        }
        ProgressCmd::Pause { mission } => {
            let mid = resolve_mission_id(mission)?;
            let body = PauseMissionProgressRequest { paused: true };
            let prog: MissionProgress = api
                .request_json(
                    Method::POST,
                    &format!("/v1/missions/{}/progress/pause", mid.as_str()),
                    Some(&body),
                )
                .await?;
            if json {
                emit_json(&prog)?;
            } else {
                print_line(&format!("Paused fleet dispatch for {}.", mid.as_str()));
            }
            Ok(())
        }
        ProgressCmd::Resume { mission } => {
            let mid = resolve_mission_id(mission)?;
            let body = PauseMissionProgressRequest { paused: false };
            let prog: MissionProgress = api
                .request_json(
                    Method::POST,
                    &format!("/v1/missions/{}/progress/pause", mid.as_str()),
                    Some(&body),
                )
                .await?;
            if json {
                emit_json(&prog)?;
            } else {
                print_line(&format!("Resumed fleet dispatch for {}.", mid.as_str()));
            }
            Ok(())
        }
        ProgressCmd::EnableHillclimb { mission } => {
            let mid = resolve_mission_id(mission)?;
            let body = EnableHillclimbRequest { enabled: true };
            let updated: Mission = api
                .request_json(
                    Method::POST,
                    &format!("/v1/missions/{}/hillclimb", mid.as_str()),
                    Some(&body),
                )
                .await?;
            if json {
                emit_json(&updated)?;
            } else {
                print_line(&format!(
                    "Enabled Hillclimb mode (permanent) for {} ({}).",
                    updated.captain_name,
                    updated.id.as_str()
                ));
            }
            Ok(())
        }
        ProgressCmd::Roles {
            mission,
            global,
            action,
        } => {
            let path = role_routing_path(mission, global)?;
            let (method, config) = match action {
                None => (Method::GET, None),
                Some(RoleAction::Reset) if global => {
                    (Method::PUT, Some(RoleRoutingConfig::default()))
                }
                Some(RoleAction::Reset) => (Method::DELETE, None),
                Some(RoleAction::Set { file, json_data }) => {
                    if file.is_none() && json_data.is_none() && io::stdin().is_terminal() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "A role routing configuration is required.",
                            "Pass --file <path>, --json-data '<json>', or pipe JSON into stdin.",
                        ));
                    }
                    let raw = read_json_input(file, json_data, MAX_PROGRESS_JSON_BYTES)?;
                    (Method::PUT, Some(parse_role_config(&raw)?))
                }
            };
            let (config, source) = if global {
                let resp: DefaultRoleRoutingResponse =
                    api.request_json(method, &path, config.as_ref()).await?;
                if json {
                    return emit_json(&resp);
                }
                (resp.config, RoleRoutingSource::Global)
            } else {
                let resp: MissionRoleRoutingResponse =
                    api.request_json(method, &path, config.as_ref()).await?;
                if json {
                    return emit_json(&resp);
                }
                (resp.config, resp.source)
            };
            print_line(match source {
                RoleRoutingSource::Global => "Hillclimb specialist models from global defaults",
                RoleRoutingSource::Captain => {
                    "Hillclimb specialist models from this Captain’s override"
                }
            });
            if config.roles.iter().all(|rule| rule.entries.is_empty()) {
                print_line("All roles use the Crew default.");
            }
            for rule in &config.roles {
                if rule.entries.is_empty() {
                    continue;
                }
                let items: Vec<String> = rule
                    .entries
                    .iter()
                    .map(|e| match &e.selector {
                        ModelSelector::Exact { provider, model } => {
                            format!("{} / {} ({})", provider.id(), model, e.effort.as_str())
                        }
                        ModelSelector::Match {
                            providers,
                            max_cost,
                        } => {
                            let p = if providers.is_empty() {
                                "any plan".to_string()
                            } else {
                                providers
                                    .iter()
                                    .map(|x| x.id())
                                    .collect::<Vec<_>>()
                                    .join("|")
                            };
                            let c = match max_cost {
                                Some(tier) => format!("any {}", tier.label()),
                                None => "any connected".to_string(),
                            };
                            format!("{c} [{p}] ({})", e.effort.as_str())
                        }
                    })
                    .collect();
                print_line(&format!("{:<12} {}", rule.role.as_str(), items.join(", ")));
            }
            Ok(())
        }
    }
}

pub async fn handle_card_cmd(
    api: &ApiClient,
    json: bool,
    action: CardCmd,
) -> Result<(), CaptainError> {
    match action {
        CardCmd::Post {
            mission,
            worker,
            file,
            json_data,
        } => {
            let mid = resolve_mission_id(mission)?;
            let raw = read_json_input(file, json_data, MAX_PROGRESS_JSON_BYTES)?;
            let mut req: PostChatCardRequest = serde_json::from_str(&raw).map_err(|err| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid chat card JSON: {err}"),
                    "Provide a JSON object with kind (decision|notice|media_compare|ab_pick), title, and card fields.",
                )
            })?;
            if let Some(w) = worker {
                req.room_worker_id = Some(WorkerId::parse(&w)?);
            }
            let card: ChatCard = api
                .request_json(
                    Method::POST,
                    &format!("/v1/missions/{}/cards", mid.as_str()),
                    Some(&req),
                )
                .await?;
            if json {
                emit_json(&card)?;
            } else {
                print_line(&format!(
                    "Posted {} card {} ({})",
                    card.kind.as_str(),
                    card.id.as_str(),
                    card.payload.title
                ));
            }
            Ok(())
        }
        CardCmd::List {
            mission,
            worker,
            status,
        } => {
            let mid = resolve_mission_id(mission)?;
            let mut ser = form_urlencoded::Serializer::new(String::new());
            if let Some(w) = worker {
                let parsed = WorkerId::parse(&w)?;
                ser.append_pair("worker_id", parsed.as_str());
            }
            if let Some(s) = status {
                let parsed = CardStatus::parse(&s)?;
                ser.append_pair("status", parsed.as_str());
            }
            let qs = ser.finish();
            let path = if qs.is_empty() {
                format!("/v1/missions/{}/cards", mid.as_str())
            } else {
                format!("/v1/missions/{}/cards?{qs}", mid.as_str())
            };
            let resp: ListChatCardsResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json {
                emit_json(&resp)?;
            } else if resp.cards.is_empty() {
                print_line("No interactive cards found.");
            } else {
                for card in resp.cards {
                    print_line(&format!(
                        "{:<16} {:<13} {:<9} {}",
                        card.id.as_str(),
                        card.kind.as_str(),
                        card.status.as_str(),
                        card.payload.title
                    ));
                }
            }
            Ok(())
        }
        CardCmd::Update {
            card_id,
            mission,
            status,
            file,
            json_data,
        } => {
            let mid = resolve_mission_id(mission)?;
            let cid = CardId::parse(&card_id)?;
            let parsed_status = status.as_deref().map(CardStatus::parse).transpose()?;
            let payload = if file.is_some() || json_data.is_some() {
                let raw = read_json_input(file, json_data, MAX_PROGRESS_JSON_BYTES)?;
                let p = serde_json::from_str(&raw).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid card payload JSON: {err}"),
                        "Pass a valid ChatCardPayload JSON object.",
                    )
                })?;
                Some(p)
            } else {
                None
            };
            let req = UpdateChatCardRequest {
                status: parsed_status,
                payload,
            };
            let card: ChatCard = api
                .request_json(
                    Method::PATCH,
                    &format!("/v1/missions/{}/cards/{}", mid.as_str(), cid.as_str()),
                    Some(&req),
                )
                .await?;
            if json {
                emit_json(&card)?;
            } else {
                print_line(&format!(
                    "Updated card {} -> {}",
                    card.id.as_str(),
                    card.status.as_str()
                ));
            }
            Ok(())
        }
        CardCmd::Respond {
            card_id,
            mission,
            action,
            option,
            flagged,
            note,
            silent,
        } => {
            let mid = resolve_mission_id(mission)?;
            let cid = CardId::parse(&card_id)?;
            let req = RespondChatCardRequest {
                action_id: action,
                option_id: option,
                flagged,
                note,
                silent,
            };
            let resp: RespondChatCardResponse = api
                .request_json(
                    Method::POST,
                    &format!(
                        "/v1/missions/{}/cards/{}/respond",
                        mid.as_str(),
                        cid.as_str()
                    ),
                    Some(&req),
                )
                .await?;
            if json {
                emit_json(&resp)?;
            } else {
                let chosen = resp
                    .card
                    .response
                    .as_ref()
                    .map_or("recorded", |r| r.label.as_str());
                print_line(&format!(
                    "Card {} resolved: {chosen}",
                    resp.card.id.as_str()
                ));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn role_settings_accept_saved_responses_and_reject_unrelated_json() -> Result<(), CaptainError>
    {
        let raw = parse_role_config(r#"{"roles":[],"allow_any_free_models":true}"#)?;
        let saved =
            parse_role_config(r#"{"config":{"allow_any_free_models":true},"source":"global"}"#)?;
        assert_eq!(raw, saved);
        assert!(saved.allow_any_free_models);
        assert!(parse_role_config(r#"{"rules":[]}"#).is_err());
        Ok(())
    }

    #[test]
    fn role_routing_scopes_and_actions_are_unambiguous() -> Result<(), clap::Error> {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["helmroom", "progress", "roles"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        for args in [&[][..], &["--mission", "m-1", "--json"]] {
            assert!(matches!(
                parse(args)?.command,
                Some(Commands::Progress {
                    action: ProgressCmd::Roles {
                        global: false,
                        action: None,
                        ..
                    }
                })
            ));
        }
        assert!(matches!(
            parse(&["--global", "--json"])?.command,
            Some(Commands::Progress {
                action: ProgressCmd::Roles {
                    global: true,
                    mission: None,
                    action: None
                }
            })
        ));
        parse(&["set", "--global", "--json-data", "{\"roles\":[]}", "--json"])?;
        parse(&["--mission", "m-1", "set", "--file", "roles.json"])?;
        parse(&["reset", "--mission", "m-1"])?;
        parse(&["reset", "--global"])?;
        assert!(parse(&["--mission", "m-1", "--global"]).is_err());
        if let Ok(parsed) = parse(&["--global", "reset", "--mission", "m-1"]) {
            let Some(Commands::Progress {
                action:
                    ProgressCmd::Roles {
                        mission, global, ..
                    },
            }) = parsed.command
            else {
                panic!("expected a role routing command");
            };
            assert!(role_routing_path(mission, global).is_err());
        }
        assert!(parse(&["set", "--file", "a.json", "--data", "{}"]).is_err());
        assert!(parse(&["typo"]).is_err());
        Ok(())
    }
}
