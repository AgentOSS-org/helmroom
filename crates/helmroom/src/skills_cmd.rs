use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::skills::{
    ApproveSkillProposalRequest, ApproveSkillProposalResponse, CreateSkillProposalRequest,
    CreateSkillRequest, DeleteSkillResponse, DiscoverSkillsResponse, ImportSkillRequest,
    ListSkillFilesResponse, ListSkillProposalsResponse, ListSkillsResponse,
    ReviewSkillProposalRequest, SkillAttachmentRequest, SkillAttachmentResponse,
    SkillAttachmentScope, SkillDetailResponse, SkillFileContent, SkillProposalFileChange,
    SkillProposalId, SkillProposalKind, SkillProposalStatus, SkillProposalSummary, SkillSummary,
    WriteSkillFileRequest, resolve_create_skill_slug, validate_skill_rel_path,
};
use helmroom_core::types::{MissionId, WorkerId};
use reqwest::Method;

use crate::client::ApiClient;

#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    #[command(about = "List skills in Helmroom's Skills Library")]
    List {
        #[arg(long, help = "Filter to effective skills attached to a project ID")]
        project: Option<String>,
        #[arg(
            long,
            help = "Filter to effective skills attached to a Captain mission ID"
        )]
        mission: Option<String>,
        #[arg(
            long,
            alias = "crewmate",
            help = "Filter to effective skills attached to a crewmate ID"
        )]
        worker: Option<String>,
        #[arg(
            long,
            short = 'q',
            help = "Substring filter across slug, name, and description"
        )]
        query: Option<String>,
    },
    #[command(about = "Show details, attachments, disk path, and files for a skill")]
    Show {
        #[arg(help = "Skill slug or ID (e.g. rust-qa or skl-1a2b3c4d)")]
        slug_or_id: String,
    },
    #[command(about = "Create a new folder-based skill in Helmroom's Skills Library")]
    Create {
        #[arg(
            long,
            help = "Optional lowercase kebab-case skill slug (auto-derived from --name when omitted)"
        )]
        slug: Option<String>,
        #[arg(long, help = "Display name for the skill")]
        name: Option<String>,
        #[arg(long, help = "Concise one-line description for progressive disclosure")]
        description: Option<String>,
        #[arg(long, help = "Optional local path to an initial SKILL.md file")]
        skill_md_file: Option<PathBuf>,
        #[arg(
            long,
            default_value_t = false,
            help = "Attach globally to all Captains and crewmates (operator only)"
        )]
        global: bool,
    },
    #[command(about = "Discover local skill folders in ~/.agents/skills and ~/.claude/skills")]
    Discover,
    #[command(about = "Import an existing local skill folder into Helmroom's Skills Library")]
    Import {
        #[arg(help = "Local directory path containing a skill folder")]
        local_dir: String,
        #[arg(long, help = "Override target skill slug")]
        slug: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Attach imported skill globally to all Captains"
        )]
        global: bool,
    },
    #[command(about = "List files inside a skill folder")]
    Files {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
    },
    #[command(about = "Read a file inside a skill folder")]
    Read {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
        #[arg(help = "Relative path inside the skill folder (e.g. SKILL.md or scripts/run.sh)")]
        rel_path: String,
    },
    #[command(about = "Create or update a file inside a skill folder")]
    Write {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
        #[arg(help = "Relative path inside the skill folder (e.g. scripts/check.sh)")]
        rel_path: String,
        #[arg(
            long,
            conflicts_with = "file",
            help = "Inline UTF-8 content to write to the file"
        )]
        content: Option<String>,
        #[arg(
            long,
            conflicts_with = "content",
            help = "Local file path whose UTF-8 content will be copied into the skill"
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            default_value_t = false,
            help = "Mark the written file executable (chmod 0755 on Unix)"
        )]
        executable: bool,
    },
    #[command(about = "Attach a skill to global, project, mission, or crewmate scope")]
    Attach {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
        #[arg(
            long,
            default_value_t = false,
            help = "Attach globally to all Captains"
        )]
        global: bool,
        #[arg(long, help = "Attach to a project ID")]
        project: Option<String>,
        #[arg(long, help = "Attach to a Captain mission ID")]
        mission: Option<String>,
        #[arg(
            long,
            alias = "crewmate",
            help = "Attach to a specific crewmate ID (may be combined with --mission)"
        )]
        worker: Option<String>,
    },
    #[command(about = "Detach a skill from global, project, mission, or crewmate scope")]
    Detach {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
        #[arg(long, default_value_t = false, help = "Detach from global scope")]
        global: bool,
        #[arg(long, help = "Detach from a project ID")]
        project: Option<String>,
        #[arg(long, help = "Detach from a Captain mission ID")]
        mission: Option<String>,
        #[arg(
            long,
            alias = "crewmate",
            help = "Detach from a specific crewmate ID (may be combined with --mission)"
        )]
        worker: Option<String>,
    },
    #[command(about = "Delete a skill and its canonical disk folder")]
    Delete {
        #[arg(help = "Skill slug or ID")]
        slug_or_id: String,
    },
    #[command(about = "Propose a new skill or update to an existing skill for human approval")]
    Propose {
        #[arg(
            long,
            help = "Existing skill ID or slug to update (omit to propose a new skill)"
        )]
        update: Option<String>,
        #[arg(long, help = "Display name for the skill")]
        name: Option<String>,
        #[arg(
            long,
            help = "Optional lowercase kebab-case slug (auto-derived from --name for new skills)"
        )]
        slug: Option<String>,
        #[arg(long, help = "Concise one-line description for progressive disclosure")]
        description: Option<String>,
        #[arg(
            long = "skill-md",
            help = "SKILL.md content or local file path (reads file when the path exists)"
        )]
        skill_md: Option<String>,
        #[arg(
            long = "file",
            value_name = "REL=LOCAL_PATH",
            help = "Add or update a file inside the skill (repeatable, format: relative/path=./local/file)"
        )]
        files: Vec<String>,
        #[arg(
            long = "delete-file",
            value_name = "REL_PATH",
            help = "Mark an existing skill file for deletion on --update (repeatable)"
        )]
        delete_files: Vec<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Request attaching this skill globally to all Captains and crewmates"
        )]
        global: bool,
        #[arg(long, help = "Why this skill or update should be approved")]
        rationale: Option<String>,
        #[arg(
            long,
            help = "Associated mission ID (defaults to $HELMROOM_MISSION_ID)"
        )]
        mission: Option<String>,
    },
    #[command(about = "List skill proposals pending or reviewed by a human operator")]
    Proposals {
        #[arg(
            long,
            help = "Filter by status: pending, approved, rejected, or superseded"
        )]
        status: Option<String>,
    },
    #[command(about = "Inspect, approve, or reject one skill proposal")]
    Proposal {
        #[command(subcommand)]
        cmd: SkillProposalCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillProposalCmd {
    #[command(about = "Show one proposal, including whether its skill changed since it was filed")]
    Show {
        #[arg(help = "Skill proposal ID (e.g. sp-1a2b3c4d)")]
        id: String,
    },
    #[command(about = "Approve and apply a pending skill proposal (human operator only)")]
    Approve {
        #[arg(help = "Skill proposal ID (e.g. sp-1a2b3c4d)")]
        id: String,
        #[arg(long, help = "Optional review note")]
        note: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Apply an outdated update anyway, replacing changes made to the skill after it was proposed"
        )]
        force: bool,
    },
    #[command(about = "Reject a pending skill proposal (human operator only)")]
    Reject {
        #[arg(help = "Skill proposal ID (e.g. sp-1a2b3c4d)")]
        id: String,
        #[arg(long, help = "Optional review note")]
        note: Option<String>,
    },
}

/// The warnings a reviewer should see before acting on a pending proposal.
fn proposal_review_notes(p: &SkillProposalSummary) -> Vec<String> {
    let mut notes = Vec::new();
    if p.is_stale {
        notes.push(format!(
            "OUTDATED: {}",
            p.stale_reason
                .as_deref()
                .unwrap_or("The skill changed after this proposal was created.")
        ));
    }
    if p.competing_pending_count > 0 {
        notes.push(format!(
            "{} other pending proposal(s) target '{}'; approving one marks the others outdated.",
            p.competing_pending_count, p.slug
        ));
    }
    if let Some(ref newer) = p.superseded_by_proposal_id {
        notes.push(format!("Superseded by {}.", newer.as_str()));
    }
    notes
}

fn print_line(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn emit_json_out<T: serde::Serialize>(val: &T) -> Result<(), CaptainError> {
    let rendered = serde_json::to_string_pretty(val).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("JSON serialization failed: {err}"),
            "Retry command.",
        )
    })?;
    print_line(&rendered);
    Ok(())
}

fn encode_path_segment(seg: &str) -> String {
    url::form_urlencoded::byte_serialize(seg.as_bytes()).collect()
}

fn encode_rel_path(rel_path: &str) -> String {
    rel_path
        .split('/')
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn resolve_scope_flags(
    global: bool,
    project: Option<String>,
    mission: Option<String>,
    worker: Option<String>,
) -> Result<(SkillAttachmentScope, Option<String>), CaptainError> {
    let mut chosen: Option<(SkillAttachmentScope, Option<String>)> = None;
    let mut count = 0usize;

    if global {
        count += 1;
        chosen = Some((SkillAttachmentScope::Global, None));
    }
    if let Some(pid) = project {
        count += 1;
        chosen = Some((SkillAttachmentScope::Project, Some(pid)));
    }
    if let Some(wid) = worker {
        count += 1;
        chosen = Some((SkillAttachmentScope::Worker, Some(wid)));
    } else if let Some(mid) = mission {
        count += 1;
        chosen = Some((SkillAttachmentScope::Mission, Some(mid)));
    }

    if count == 0 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Specify an attachment target scope.",
            "Pass one of: --global, --project <id>, --mission <id>, or --worker <id>.",
        ));
    }
    if count > 1 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Conflicting attachment scope flags.",
            "Pass only one target scope (--global, --project <id>, or --mission <id> [--worker <id>]).",
        ));
    }
    chosen.ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            "Specify an attachment target scope.",
            "Pass one of: --global, --project <id>, --mission <id>, or --worker <id>.",
        )
    })
}

pub async fn handle_skill_cmd(
    api: &ApiClient,
    action: SkillCmd,
    json_mode: bool,
) -> Result<(), CaptainError> {
    match action {
        SkillCmd::List {
            project,
            mission,
            worker,
            query,
        } => {
            let mut qs = url::form_urlencoded::Serializer::new(String::new());
            if let Some(p) = project {
                qs.append_pair("project_id", &p);
            }
            if let Some(m) = mission {
                qs.append_pair("mission_id", &m);
            }
            if let Some(w) = worker {
                qs.append_pair("worker_id", &w);
            }
            if let Some(q) = query {
                qs.append_pair("q", &q);
            }
            let encoded = qs.finish();
            let path = if encoded.is_empty() {
                "/v1/skills".to_string()
            } else {
                format!("/v1/skills?{encoded}")
            };
            let resp: ListSkillsResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else if resp.skills.is_empty() {
                print_line("No skills found.");
            } else {
                for s in resp.skills {
                    let badge = if s.default_global { " [global]" } else { "" };
                    print_line(&format!(
                        "{:<24} {:<24} {:>2} files{}  {}",
                        s.slug, s.name, s.file_count, badge, s.description
                    ));
                }
            }
            Ok(())
        }
        SkillCmd::Show { slug_or_id } => {
            let path = format!("/v1/skills/{}", encode_path_segment(slug_or_id.trim()));
            let detail: SkillDetailResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json_out(&detail)?;
            } else {
                let s = &detail.skill;
                print_line(&format!("{} ({}) [{}]", s.name, s.slug, s.id.as_str()));
                if !s.description.is_empty() {
                    print_line(&format!("description : {}", s.description));
                }
                print_line(&format!("disk_path   : {}", s.disk_path));
                print_line(&format!(
                    "global      : {}",
                    if s.default_global { "yes" } else { "no" }
                ));
                print_line(&format!(
                    "files       : {} ({} bytes)",
                    s.file_count, s.total_bytes
                ));
                if !s.attachments.is_empty() {
                    let labels: Vec<String> = s
                        .attachments
                        .iter()
                        .map(|a| {
                            if a.target_id.is_empty() {
                                a.scope.as_str().to_string()
                            } else {
                                format!("{}:{}", a.scope.as_str(), a.target_id)
                            }
                        })
                        .collect();
                    print_line(&format!("attachments : {}", labels.join(", ")));
                }
                for f in &detail.files {
                    let exec = if f.executable { " +x" } else { "" };
                    print_line(&format!("  - {:<32} {:>7} B{}", f.path, f.size_bytes, exec));
                }
            }
            Ok(())
        }
        SkillCmd::Create {
            slug,
            name,
            description,
            skill_md_file,
            global,
        } => {
            let (validated_slug, auto_derived) =
                resolve_create_skill_slug(slug.as_deref(), name.as_deref())?;
            let request_slug = if auto_derived {
                None
            } else {
                Some(validated_slug)
            };
            let skill_md = match skill_md_file {
                Some(path) => {
                    let content = std::fs::read_to_string(&path).map_err(|err| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Failed reading SKILL.md file '{}': {err}", path.display()),
                            "Check the path passed to --skill-md-file.",
                        )
                    })?;
                    Some(content)
                }
                None => None,
            };
            let req = CreateSkillRequest {
                slug: request_slug,
                name,
                description,
                skill_md,
                default_global: global,
                files: Vec::new(),
            };
            let created: SkillSummary = api
                .request_json(Method::POST, "/v1/skills", Some(&req))
                .await?;
            if json_mode {
                emit_json_out(&created)?;
            } else {
                print_line(&format!(
                    "Created skill '{}' ({}) at {}",
                    created.slug,
                    created.id.as_str(),
                    created.disk_path
                ));
            }
            Ok(())
        }
        SkillCmd::Discover => {
            let resp: DiscoverSkillsResponse = api
                .request_json::<(), _>(Method::GET, "/v1/skills/discover", None)
                .await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else if resp.skills.is_empty() {
                print_line("No local skill folders found in ~/.agents/skills or ~/.claude/skills.");
            } else {
                for s in resp.skills {
                    let status = if s.already_imported {
                        "[imported]"
                    } else {
                        "[available]"
                    };
                    print_line(&format!(
                        "{:<24} {:<11} {}  ({})",
                        s.slug, status, s.name, s.path
                    ));
                }
            }
            Ok(())
        }
        SkillCmd::Import {
            local_dir,
            slug,
            global,
        } => {
            let req = ImportSkillRequest {
                path: local_dir,
                slug,
                default_global: global,
            };
            let imported: SkillSummary = api
                .request_json(Method::POST, "/v1/skills/import", Some(&req))
                .await?;
            if json_mode {
                emit_json_out(&imported)?;
            } else {
                print_line(&format!(
                    "Imported skill '{}' ({}, {} files) into {}",
                    imported.slug,
                    imported.id.as_str(),
                    imported.file_count,
                    imported.disk_path
                ));
            }
            Ok(())
        }
        SkillCmd::Files { slug_or_id } => {
            let path = format!(
                "/v1/skills/{}/files",
                encode_path_segment(slug_or_id.trim())
            );
            let resp: ListSkillFilesResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else if resp.files.is_empty() {
                print_line("Skill folder has no files.");
            } else {
                for f in resp.files {
                    let exec = if f.executable { " +x" } else { "" };
                    print_line(&format!("{:<36} {:>7} B{}", f.path, f.size_bytes, exec));
                }
            }
            Ok(())
        }
        SkillCmd::Read {
            slug_or_id,
            rel_path,
        } => {
            let clean_rel = validate_skill_rel_path(&rel_path)?;
            let path = format!(
                "/v1/skills/{}/files/{}",
                encode_path_segment(slug_or_id.trim()),
                encode_rel_path(&clean_rel)
            );
            let file: SkillFileContent =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json_out(&file)?;
            } else if file.is_binary {
                print_line(&format!(
                    "[binary file: {} ({} bytes)]",
                    file.path, file.size_bytes
                ));
            } else {
                print_line(&file.content);
            }
            Ok(())
        }
        SkillCmd::Write {
            slug_or_id,
            rel_path,
            content,
            file,
            executable,
        } => {
            let clean_rel = validate_skill_rel_path(&rel_path)?;
            let body_text = match (content, file) {
                (Some(c), None) => c,
                (None, Some(path)) => std::fs::read_to_string(&path).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Failed reading input file '{}': {err}", path.display()),
                        "Pass a readable UTF-8 file to --file or inline text to --content.",
                    )
                })?,
                _ => {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Provide either --content \"<text>\" or --file <local_path>.",
                        "Example: `helmroom skill write my-skill scripts/run.sh --file ./run.sh --executable`.",
                    ));
                }
            };
            let path = format!(
                "/v1/skills/{}/files/{}",
                encode_path_segment(slug_or_id.trim()),
                encode_rel_path(&clean_rel)
            );
            let req = WriteSkillFileRequest {
                content: body_text,
                executable: if executable { Some(true) } else { None },
            };
            let written: SkillFileContent =
                api.request_json(Method::PUT, &path, Some(&req)).await?;
            if json_mode {
                emit_json_out(&written)?;
            } else {
                let exec = if written.executable { " (+x)" } else { "" };
                print_line(&format!(
                    "Wrote {}/{} ({} bytes){}",
                    written.slug, written.path, written.size_bytes, exec
                ));
            }
            Ok(())
        }
        SkillCmd::Attach {
            slug_or_id,
            global,
            project,
            mission,
            worker,
        } => {
            let (scope, target_id) = resolve_scope_flags(global, project, mission, worker)?;
            let path = format!(
                "/v1/skills/{}/attach",
                encode_path_segment(slug_or_id.trim())
            );
            let req = SkillAttachmentRequest { scope, target_id };
            let resp: SkillAttachmentResponse =
                api.request_json(Method::POST, &path, Some(&req)).await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else {
                print_line(&format!(
                    "Attached skill '{}' to {}",
                    resp.skill.slug,
                    scope.as_str()
                ));
            }
            Ok(())
        }
        SkillCmd::Detach {
            slug_or_id,
            global,
            project,
            mission,
            worker,
        } => {
            let (scope, target_id) = resolve_scope_flags(global, project, mission, worker)?;
            let path = format!(
                "/v1/skills/{}/attach",
                encode_path_segment(slug_or_id.trim())
            );
            let req = SkillAttachmentRequest { scope, target_id };
            let resp: SkillAttachmentResponse =
                api.request_json(Method::DELETE, &path, Some(&req)).await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else {
                print_line(&format!(
                    "Detached skill '{}' from {}",
                    resp.skill.slug,
                    scope.as_str()
                ));
            }
            Ok(())
        }
        SkillCmd::Delete { slug_or_id } => {
            let path = format!("/v1/skills/{}", encode_path_segment(slug_or_id.trim()));
            let resp: DeleteSkillResponse = api
                .request_json::<(), _>(Method::DELETE, &path, None)
                .await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else {
                print_line(&format!(
                    "Deleted skill '{}' ({})",
                    resp.slug,
                    resp.id.as_str()
                ));
            }
            Ok(())
        }
        SkillCmd::Propose {
            update,
            name,
            slug,
            description,
            skill_md,
            files,
            delete_files,
            global,
            rationale,
            mission,
        } => {
            let mut file_changes = Vec::new();
            if let Some(raw_md) = skill_md {
                let md_path = Path::new(&raw_md);
                let md_content = if md_path.is_file() {
                    std::fs::read_to_string(md_path).map_err(|err| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Failed reading SKILL.md file '{}': {err}",
                                md_path.display()
                            ),
                            "Pass a readable UTF-8 path or inline Markdown to --skill-md.",
                        )
                    })?
                } else {
                    raw_md
                };
                file_changes.push(SkillProposalFileChange {
                    path: "SKILL.md".to_string(),
                    content: Some(md_content),
                    executable: false,
                    delete: false,
                });
            }

            for spec in files {
                let Some((raw_rel, raw_local)) = spec.split_once('=') else {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid --file spec '{spec}'."),
                        "Use `--file <rel_path>=<local_path>`, e.g. `--file scripts/run.sh=./run.sh`.",
                    ));
                };
                let rel_path = validate_skill_rel_path(raw_rel)?;
                let local_path = Path::new(raw_local.trim());
                let content = std::fs::read_to_string(local_path).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "Failed reading local file '{}' for '{rel_path}': {err}",
                            local_path.display()
                        ),
                        "Pass a readable UTF-8 local file path after '='.",
                    )
                })?;
                let executable = is_local_file_executable(local_path) || rel_path.ends_with(".sh");
                file_changes.push(SkillProposalFileChange {
                    path: rel_path,
                    content: Some(content),
                    executable,
                    delete: false,
                });
            }

            for del_rel in delete_files {
                let rel_path = validate_skill_rel_path(&del_rel)?;
                file_changes.push(SkillProposalFileChange {
                    path: rel_path,
                    content: None,
                    executable: false,
                    delete: true,
                });
            }

            let mission_raw = mission
                .or_else(|| std::env::var("HELMROOM_MISSION_ID").ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let mission_id = mission_raw.as_deref().map(MissionId::parse).transpose()?;
            let worker_raw = std::env::var("HELMROOM_CREWMATE_ID")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let worker_id = worker_raw.as_deref().map(WorkerId::parse).transpose()?;

            let kind = if update.is_some() {
                SkillProposalKind::UpdateSkill
            } else {
                SkillProposalKind::CreateSkill
            };
            let default_global = match kind {
                SkillProposalKind::CreateSkill => Some(global),
                SkillProposalKind::UpdateSkill => {
                    if global {
                        Some(true)
                    } else {
                        None
                    }
                }
            };
            let req = CreateSkillProposalRequest {
                kind,
                target_skill_id: update,
                slug,
                name,
                description,
                default_global,
                files: file_changes,
                rationale,
                mission_id,
                worker_id,
            };
            let created: SkillProposalSummary = api
                .request_json(Method::POST, "/v1/skills/proposals", Some(&req))
                .await?;
            if json_mode {
                emit_json_out(&created)?;
            } else {
                print_line(&format!(
                    "Submitted skill proposal {} ({}) for '{}' [{}]",
                    created.id.as_str(),
                    created.kind.as_str(),
                    created.slug,
                    created.status.as_str(),
                ));
                for note in proposal_review_notes(&created) {
                    print_line(&note);
                }
            }
            Ok(())
        }
        SkillCmd::Proposals { status } => {
            let path = if let Some(ref raw_status) = status {
                let parsed = SkillProposalStatus::parse(raw_status)?;
                format!("/v1/skills/proposals?status={}", parsed.as_str())
            } else {
                "/v1/skills/proposals".to_string()
            };
            let resp: ListSkillProposalsResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json_out(&resp)?;
            } else if resp.proposals.is_empty() {
                print_line("No skill proposals found.");
            } else {
                for p in resp.proposals {
                    let global_tag = if p.default_global { " [global]" } else { "" };
                    let stale_tag = if p.is_stale { " [outdated]" } else { "" };
                    let competing_tag = if p.competing_pending_count > 0 {
                        format!(" [{} competing]", p.competing_pending_count)
                    } else {
                        String::new()
                    };
                    print_line(&format!(
                        "{:<14} {:<10} {:<12} {:<24} {:>2} files{}{}{}  by {}",
                        p.id.as_str(),
                        p.status.as_str(),
                        p.kind.as_str(),
                        p.slug,
                        p.files.len(),
                        global_tag,
                        stale_tag,
                        competing_tag,
                        p.proposed_by
                    ));
                }
            }
            Ok(())
        }
        SkillCmd::Proposal { cmd } => match cmd {
            SkillProposalCmd::Show { id } => {
                let pid = SkillProposalId::parse(&id)?;
                let path = format!(
                    "/v1/skills/proposals?id={}",
                    encode_path_segment(pid.as_str())
                );
                let resp: ListSkillProposalsResponse =
                    api.request_json::<(), _>(Method::GET, &path, None).await?;
                let Some(p) = resp.proposals.into_iter().next() else {
                    return Err(CaptainError::new(
                        ErrorCode::NotFound,
                        format!("Skill proposal '{}' not found.", pid.as_str()),
                        "Run `helmroom skill proposals` to inspect available proposals.",
                    ));
                };
                if json_mode {
                    emit_json_out(&p)?;
                } else {
                    print_line(&format!(
                        "{}  {}  {} '{}' ({})  by {}",
                        p.id.as_str(),
                        p.status.as_str(),
                        p.kind.as_str(),
                        p.name,
                        p.slug,
                        p.proposed_by
                    ));
                    if !p.rationale.is_empty() {
                        print_line(&format!("Rationale: {}", p.rationale));
                    }
                    for note in proposal_review_notes(&p) {
                        print_line(&note);
                    }
                    for change in &p.files {
                        let action = if change.delete { "delete" } else { "write " };
                        print_line(&format!("  {action}  {}", change.path));
                    }
                }
                Ok(())
            }
            SkillProposalCmd::Approve { id, note, force } => {
                let pid = SkillProposalId::parse(&id)?;
                let path = format!(
                    "/v1/skills/proposals/{}/approve",
                    encode_path_segment(pid.as_str())
                );
                let resp: ApproveSkillProposalResponse = api
                    .request_json(
                        Method::POST,
                        &path,
                        Some(&ApproveSkillProposalRequest { note, force }),
                    )
                    .await?;
                if json_mode {
                    emit_json_out(&resp)?;
                } else {
                    print_line(&format!(
                        "Approved skill proposal {} and applied it to '{}'.",
                        resp.proposal.id.as_str(),
                        resp.skill.slug
                    ));
                }
                Ok(())
            }
            SkillProposalCmd::Reject { id, note } => {
                let pid = SkillProposalId::parse(&id)?;
                let path = format!(
                    "/v1/skills/proposals/{}/reject",
                    encode_path_segment(pid.as_str())
                );
                let rejected: SkillProposalSummary = api
                    .request_json(
                        Method::POST,
                        &path,
                        Some(&ReviewSkillProposalRequest { note }),
                    )
                    .await?;
                if json_mode {
                    emit_json_out(&rejected)?;
                } else {
                    print_line(&format!(
                        "Rejected skill proposal {} for '{}'.",
                        rejected.id.as_str(),
                        rejected.slug
                    ));
                }
                Ok(())
            }
        },
    }
}

#[cfg(unix)]
fn is_local_file_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_local_file_executable(_path: &Path) -> bool {
    false
}
