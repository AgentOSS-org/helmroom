mod common;

use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::contract::{
    CreateMissionRequest, CreateProjectRequest, PROTOCOL_HEADER, PROTOCOL_VERSION,
    SpawnWorkerRequest,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::skills::{
    ApproveSkillProposalResponse, CreateSkillProposalRequest, CreateSkillRequest,
    DeleteSkillFileResponse, DeleteSkillResponse, ImportSkillRequest, ListSkillFilesResponse,
    ListSkillProposalsResponse, ListSkillsResponse, SkillAttachmentRequest,
    SkillAttachmentResponse, SkillAttachmentScope, SkillDetailResponse, SkillFileContent,
    SkillProposalFileChange, SkillProposalKind, SkillProposalStatus, SkillProposalSummary,
    SkillSummary, UpdateSkillRequest, WriteSkillFileRequest,
};
use helmroom_core::types::{Mission, Project, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, NewAgentRun};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server() -> Result<TestServerHandle, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::SimulatedDemo,
        url.clone(),
    ));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .map_err(|e| e.to_string())?,
    );
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut shut_rx = tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });
    Ok((url, state, tx, tmp))
}

#[tokio::test]
async fn skills_http_mcp_cli_parity_auth_events_and_symlink_safety() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn test server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let (_, op_tok) = state
        .store
        .mint_token(
            &op,
            "op-cli",
            ActorType::Operator,
            "dub",
            None,
            None,
            Scope::operator_scopes(),
            Some(3600),
        )
        .expect("mint op token");

    let proj: Project = client
        .post(format!("{url}/v1/projects"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Platform".to_string(),
            description: String::new(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create project")
        .json()
        .await
        .expect("decode project");

    let m1: Mission = client
        .post(format!("{url}/v1/missions"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Alpha".to_string(),
            goal: "Ship skills".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Alpha".to_string()),
            captain_avatar: None,
            project_id: Some(proj.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create m1")
        .json()
        .await
        .expect("decode m1");

    let m2: Mission = client
        .post(format!("{url}/v1/missions"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Beta".to_string(),
            goal: "Other mission".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Codex,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Beta".to_string()),
            captain_avatar: None,
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create m2")
        .json()
        .await
        .expect("decode m2");

    let w1: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: m1.id.clone(),
            parent_worker_id: None,
            name: Some("Runner".to_string()),
            avatar: None,
            title: "Run checks".to_string(),
            role: None,
            prompt: "Run qa".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn w1")
        .json()
        .await
        .expect("decode w1");

    let (_, cap1_tok) = state
        .store
        .mint_token(
            &op,
            "cap-m1",
            ActorType::Captain,
            &format!("captain:{}", m1.id.as_str()),
            Some(&m1.id),
            None,
            Scope::captain_scopes(),
            Some(3600),
        )
        .expect("mint cap1");
    let (_, wrk1_tok) = state
        .store
        .mint_token(
            &op,
            "wrk-w1",
            ActorType::Worker,
            &format!("worker:{}", w1.id.as_str()),
            Some(&m1.id),
            Some(&w1.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint wrk1");

    let created: SkillSummary = client
        .post(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateSkillRequest {
            slug: Some("release-qa".to_string()),
            name: Some("Release QA".to_string()),
            description: Some("Initial release checks".to_string()),
            skill_md: None,
            default_global: false,
            files: vec![],
        })
        .send()
        .await
        .expect("create skill")
        .json()
        .await
        .expect("decode created skill");
    assert_eq!(created.slug, "release-qa");
    assert_eq!(created.file_count, 1);

    let script_written: SkillFileContent = client
        .put(format!(
            "{url}/v1/skills/release-qa/files/scripts/verify.sh"
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "#!/usr/bin/env bash\necho ok\n".to_string(),
            executable: Some(true),
        })
        .send()
        .await
        .expect("write script")
        .json()
        .await
        .expect("decode written script");
    assert_eq!(script_written.path, "scripts/verify.sh");
    #[cfg(unix)]
    assert!(script_written.executable);

    let _md_updated: SkillFileContent = client
        .put(format!("{url}/v1/skills/release-qa/files/SKILL.md"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "---\nname: \"Release Gatekeeper\"\ndescription: >-\n  Validates fmt, clippy,\n  and web bundle before tagging.\n---\n# Gatekeeper\n".to_string(),
            executable: Some(false),
        })
        .send()
        .await
        .expect("update SKILL.md")
        .json()
        .await
        .expect("decode md");

    let detail: SkillDetailResponse = client
        .get(format!("{url}/v1/skills/{}", created.id.as_str()))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get skill")
        .json()
        .await
        .expect("decode detail");
    assert_eq!(detail.skill.name, "Release Gatekeeper");
    assert_eq!(
        detail.skill.description,
        "Validates fmt, clippy, and web bundle before tagging."
    );
    assert_eq!(detail.files.len(), 2);

    let patched: SkillSummary = client
        .patch(format!("{url}/v1/skills/release-qa"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&UpdateSkillRequest {
            name: None,
            description: None,
            default_global: Some(true),
        })
        .send()
        .await
        .expect("patch skill")
        .json()
        .await
        .expect("decode patched");
    assert!(patched.default_global);

    let import_src = tempfile::tempdir().expect("import src");
    let outside = tempfile::tempdir().expect("outside");
    fs::write(outside.path().join("pw.txt"), "secret").expect("secret");

    let clean_dir = import_src.path().join("Docs_Helper");
    fs::create_dir_all(clean_dir.join("references")).expect("mkdir");
    fs::write(
        clean_dir.join("SKILL.md"),
        "---\nname: Docs Helper\ndescription: Generates API docs\n---\n# Docs\n",
    )
    .expect("write md");
    fs::write(clean_dir.join("references/style.md"), "# Style\n").expect("write ref");

    let imported: SkillSummary = client
        .post(format!("{url}/v1/skills/import"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ImportSkillRequest {
            path: clean_dir.display().to_string(),
            slug: None,
            default_global: false,
        })
        .send()
        .await
        .expect("import clean")
        .json()
        .await
        .expect("decode imported");
    assert_eq!(imported.slug, "docs-helper");
    assert_eq!(imported.file_count, 2);

    #[cfg(unix)]
    {
        let bad_dir = import_src.path().join("bad-link");
        fs::create_dir_all(&bad_dir).expect("mkdir");
        fs::write(bad_dir.join("SKILL.md"), "# Bad\n").expect("md");
        std::os::unix::fs::symlink(outside.path().join("pw.txt"), bad_dir.join("leak.txt"))
            .expect("symlink");
        let bad_resp = client
            .post(format!("{url}/v1/skills/import"))
            .bearer_auth(&op_tok)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&ImportSkillRequest {
                path: bad_dir.display().to_string(),
                slug: None,
                default_global: false,
            })
            .send()
            .await
            .expect("import bad");
        assert_eq!(bad_resp.status(), 400);
        let body: Value = bad_resp.json().await.expect("err json");
        assert_eq!(body["error"]["code"], "E_WORKTREE_ESCAPE");
    }

    let trav = client
        .get(format!("{url}/v1/skills/docs-helper/files/%2e%2e%2fsecret"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("traversal req");
    assert_eq!(trav.status(), 400);

    let cap_discover = client
        .get(format!("{url}/v1/skills/discover"))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap discover");
    assert_eq!(cap_discover.status(), 403);

    let cap_import = client
        .post(format!("{url}/v1/skills/import"))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ImportSkillRequest {
            path: clean_dir.display().to_string(),
            slug: Some("other-slug".to_string()),
            default_global: false,
        })
        .send()
        .await
        .expect("cap import");
    assert_eq!(cap_import.status(), 403);

    let cap_del_global = client
        .delete(format!("{url}/v1/skills/release-qa"))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap del global");
    assert_eq!(cap_del_global.status(), 403);

    let wrk_write_global = client
        .put(format!("{url}/v1/skills/release-qa/files/SKILL.md"))
        .bearer_auth(&wrk1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "pwned".to_string(),
            executable: None,
        })
        .send()
        .await
        .expect("wrk write global");
    assert_eq!(wrk_write_global.status(), 403);

    let cap_attach_ok: SkillAttachmentResponse = client
        .post(format!("{url}/v1/skills/docs-helper/attach"))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SkillAttachmentRequest {
            scope: SkillAttachmentScope::Mission,
            target_id: Some(m1.id.as_str().to_string()),
        })
        .send()
        .await
        .expect("cap attach own mission")
        .json()
        .await
        .expect("decode attach");
    assert!(cap_attach_ok.attached);

    let cap_attach_other = client
        .post(format!("{url}/v1/skills/docs-helper/attach"))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SkillAttachmentRequest {
            scope: SkillAttachmentScope::Mission,
            target_id: Some(m2.id.as_str().to_string()),
        })
        .send()
        .await
        .expect("cap attach other mission");
    assert_eq!(cap_attach_other.status(), 403);

    let m1_skills: ListSkillsResponse = client
        .get(format!("{url}/v1/skills?mission_id={}", m1.id.as_str()))
        .bearer_auth(&cap1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list m1 skills")
        .json()
        .await
        .expect("decode m1 skills");
    let m1_slugs: Vec<&str> = m1_skills.skills.iter().map(|s| s.slug.as_str()).collect();
    assert_eq!(m1_slugs, vec!["docs-helper", "release-qa"]);

    let mcp_init = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("mcp init");
    let mcp_sid = mcp_init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .expect("mcp session id")
        .to_string();

    let tools_list: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("mcp tools/list")
        .json()
        .await
        .expect("decode tools/list");
    let tool_names: Vec<&str> = tools_list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "skill_list",
        "skill_get",
        "skill_files",
        "skill_read_file",
        "skill_create",
        "skill_write_file",
        "skill_attach",
        "skill_detach",
    ] {
        assert!(
            tool_names.contains(&expected),
            "MCP tools/list missing {expected}"
        );
    }

    let mcp_create: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "skill_create",
                "arguments": {
                    "slug": "mcp-audit",
                    "name": "MCP Audit",
                    "description": "Created over MCP"
                }
            }
        }))
        .send()
        .await
        .expect("mcp skill_create")
        .json()
        .await
        .expect("decode mcp skill_create");
    assert_eq!(mcp_create["result"]["isError"], false);
    assert_eq!(
        mcp_create["result"]["structuredContent"]["slug"],
        "mcp-audit"
    );

    let mcp_write: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "skill_write_file",
                "arguments": {
                    "skill": "mcp-audit",
                    "path": "scripts/run.sh",
                    "content": "#!/bin/sh\necho audit\n",
                    "executable": true
                }
            }
        }))
        .send()
        .await
        .expect("mcp write")
        .json()
        .await
        .expect("decode mcp write");
    assert_eq!(mcp_write["result"]["isError"], false);

    let mcp_read: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "skill_read_file",
                "arguments": { "skill": "mcp-audit", "path": "scripts/run.sh" }
            }
        }))
        .send()
        .await
        .expect("mcp read")
        .json()
        .await
        .expect("decode mcp read");
    assert_eq!(
        mcp_read["result"]["structuredContent"]["content"],
        "#!/bin/sh\necho audit\n"
    );

    let del_file: DeleteSkillFileResponse = client
        .delete(format!(
            "{url}/v1/skills/docs-helper/files/references/style.md"
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete file")
        .json()
        .await
        .expect("decode delete file");
    assert!(del_file.deleted);
    assert_eq!(del_file.skill.file_count, 1);

    let files_after: ListSkillFilesResponse = client
        .get(format!("{url}/v1/skills/docs-helper/files"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list files")
        .json()
        .await
        .expect("decode files");
    assert_eq!(files_after.files.len(), 1);

    let del_skill: DeleteSkillResponse = client
        .delete(format!("{url}/v1/skills/mcp-audit"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete skill")
        .json()
        .await
        .expect("decode delete skill");
    assert!(del_skill.deleted);

    let events = state
        .store
        .list_events_since(&op, 0, 200)
        .expect("list events");
    let event_kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    for expected_kind in [
        "skill.created",
        "skill.updated",
        "skill.attached",
        "skill.deleted",
    ] {
        assert!(
            event_kinds.contains(&expected_kind),
            "missing SSE event {expected_kind}; got {event_kinds:?}"
        );
    }

    let bin_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/helmroom");
    if bin_path.exists() {
        let run_cli = |args: &[&str]| {
            let bin = bin_path.clone();
            let base = url.clone();
            let tok = op_tok.clone();
            let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
            async move {
                let out = tokio::process::Command::from(common::cli_command(&bin))
                    .args(["--url", &base, "--json"])
                    .args(&owned_args)
                    .env("HELMROOM_TOKEN", &tok)
                    .output()
                    .await
                    .expect("run helmroom cli");
                assert!(
                    out.status.success(),
                    "CLI {:?} failed: {}",
                    owned_args,
                    String::from_utf8_lossy(&out.stderr)
                );
                serde_json::from_slice::<Value>(&out.stdout).expect("decode CLI json")
            }
        };

        let cli_created = run_cli(&[
            "skill",
            "create",
            "--slug",
            "cli-helper",
            "--name",
            "CLI Helper",
            "--description",
            "Created from CLI",
        ])
        .await;
        assert_eq!(cli_created["slug"], "cli-helper");

        let cli_written = run_cli(&[
            "skill",
            "write",
            "cli-helper",
            "scripts/run.sh",
            "--content",
            "#!/bin/sh\necho hi\n",
            "--executable",
        ])
        .await;
        assert_eq!(cli_written["path"], "scripts/run.sh");
        #[cfg(unix)]
        assert_eq!(cli_written["executable"], true);

        let cli_read = run_cli(&["skill", "read", "cli-helper", "scripts/run.sh"]).await;
        assert_eq!(cli_read["content"], "#!/bin/sh\necho hi\n");

        let cli_files = run_cli(&["skill", "files", "cli-helper"]).await;
        assert_eq!(cli_files["files"].as_array().expect("files").len(), 2);

        let cli_show = run_cli(&["skill", "show", "cli-helper"]).await;
        assert_eq!(cli_show["skill"]["slug"], "cli-helper");

        let cli_attach =
            run_cli(&["skill", "attach", "cli-helper", "--mission", m1.id.as_str()]).await;
        assert_eq!(cli_attach["attached"], true);

        let cli_list = run_cli(&["skill", "list", "--mission", m1.id.as_str()]).await;
        let cli_slugs: Vec<&str> = cli_list["skills"]
            .as_array()
            .expect("skills array")
            .iter()
            .filter_map(|s| s["slug"].as_str())
            .collect();
        assert!(cli_slugs.contains(&"cli-helper"));
        assert!(cli_slugs.contains(&"release-qa"));

        let cli_detach =
            run_cli(&["skill", "detach", "cli-helper", "--mission", m1.id.as_str()]).await;
        assert_eq!(cli_detach["attached"], false);

        let cli_del = run_cli(&["skill", "delete", "cli-helper"]).await;
        assert_eq!(cli_del["deleted"], true);

        let post_cli_events = state
            .store
            .list_events_since(&op, 0, 200)
            .expect("list post-cli events");
        assert!(
            post_cli_events.iter().any(|e| e.kind == "skill.detached"),
            "missing SSE event skill.detached"
        );
    }

    let _ = tx.send(true);
}

#[test]
fn dynamic_agent_prompt_injection_and_post_briefing_refresh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(CaptainStore::open(dir.path().join("captain.db")).expect("open store"));
    let sup = Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::SimulatedDemo,
        "http://127.0.0.1:7710".to_string(),
    );
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");

    let mission = store
        .create_mission(&op, "Nova", "Coordinate", "", "main", ProviderPlan::Codex)
        .expect("mission");

    let initial_no_skills = sup.render_node_system_prompt(&mission, None, None, None);
    assert!(
        !initial_no_skills.contains("<helmroom_skills>"),
        "must not bloat prompt when zero skills are attached"
    );
    assert!(initial_no_skills.contains("HELMROOM_SKILLS_DIR"));
    assert!(initial_no_skills.contains("helmroom skill propose"));

    let (sec0, fp0) = sup.resolve_skills_prompt_for_node(&mission, None);
    let resume0 = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec0,
        &fp0,
    );
    assert_eq!(resume0, None);

    let skill = store
        .create_skill(
            &op,
            &CreateSkillRequest {
                slug: Some("perf-profiler".to_string()),
                name: Some("Perf Profiler".to_string()),
                description: Some("Profiles Rust flamegraphs".to_string()),
                skill_md: None,
                default_global: false,
                files: vec![],
            },
        )
        .expect("create skill");
    store
        .attach_skill(
            &op,
            &skill.slug,
            SkillAttachmentScope::Mission,
            Some(mission.id.as_str()),
        )
        .expect("attach");

    let (sec1, fp1) = sup.resolve_skills_prompt_for_node(&mission, None);
    let resume1 = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec1,
        &fp1,
    );
    let injected = resume1.expect("must inject updated skills on resumed turn");
    assert!(injected.contains("<helmroom_skills>"));
    assert!(injected.contains("perf-profiler (Perf Profiler)"));
    assert!(injected.contains("SKILL.md"));

    let resume_same = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec1,
        &fp1,
    );
    assert_eq!(resume_same, None);

    store
        .write_skill_file(
            &op,
            "perf-profiler",
            "SKILL.md",
            "---\nname: Perf Profiler\ndescription: Updated CPU and heap profiling guide\n---\n# Perf\n",
            None,
        )
        .expect("update SKILL.md");
    let (sec2, fp2) = sup.resolve_skills_prompt_for_node(&mission, None);
    let resume_edited = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec2,
        &fp2,
    );
    assert!(
        resume_edited
            .expect("must refresh after SKILL.md edit")
            .contains("Updated CPU and heap profiling guide")
    );

    store
        .detach_skill(
            &op,
            "perf-profiler",
            SkillAttachmentScope::Mission,
            Some(mission.id.as_str()),
        )
        .expect("detach");
    let (sec3, fp3) = sup.resolve_skills_prompt_for_node(&mission, None);
    let resume_detached = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec3,
        &fp3,
    );
    assert!(
        resume_detached
            .expect("must notify detachment")
            .contains("detached")
    );
    let resume_clean = sup.resolve_resume_system_prompt(
        ProviderPlan::Codex,
        &mission.id,
        None,
        true,
        false,
        &initial_no_skills,
        &sec3,
        &fp3,
    );
    assert_eq!(resume_clean, None);
}

#[tokio::test]
async fn skills_auto_slug_and_agent_proposals_http_qa() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn test server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let (_, op_tok) = state
        .store
        .mint_token(
            &op,
            "op-cli",
            ActorType::Operator,
            "dub",
            None,
            None,
            Scope::operator_scopes(),
            Some(3600),
        )
        .expect("mint op token");

    let m1: Mission = client
        .post(format!("{url}/v1/missions"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Proposals QA".to_string(),
            goal: "Verify auto-slug and proposals".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Forge".to_string()),
            captain_avatar: None,
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create m1")
        .json()
        .await
        .expect("decode m1");

    let w1: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: m1.id.clone(),
            parent_worker_id: None,
            name: Some("Smith".to_string()),
            avatar: None,
            title: "Propose skill".to_string(),
            role: None,
            prompt: "Submit proposals".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn w1")
        .json()
        .await
        .expect("decode w1");

    let (_, cap_tok) = state
        .store
        .mint_token(
            &op,
            "cap-m1",
            ActorType::Captain,
            &format!("captain:{}", m1.id.as_str()),
            Some(&m1.id),
            None,
            Scope::captain_scopes(),
            Some(3600),
        )
        .expect("mint cap token");

    let (_, wrk_tok) = state
        .store
        .mint_token(
            &op,
            "wrk-w1",
            ActorType::Worker,
            &format!("worker:{}", w1.id.as_str()),
            Some(&m1.id),
            Some(&w1.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint wrk token");

    let auto_1: SkillSummary = client
        .post(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "name": "Deploy Ops Checklist",
            "description": "First auto-slugged skill"
        }))
        .send()
        .await
        .expect("create auto 1")
        .json()
        .await
        .expect("decode auto 1");
    assert_eq!(auto_1.slug, "deploy-ops-checklist");

    let auto_2: SkillSummary = client
        .post(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "name": "Deploy Ops Checklist!",
            "description": "Second disambiguated skill"
        }))
        .send()
        .await
        .expect("create auto 2")
        .json()
        .await
        .expect("decode auto 2");
    assert_eq!(auto_2.slug, "deploy-ops-checklist-2");

    let created_prop: SkillProposalSummary = client
        .post(format!("{url}/v1/skills/proposals"))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateSkillProposalRequest {
            kind: SkillProposalKind::CreateSkill,
            target_skill_id: None,
            slug: None,
            name: Some("Global Release Guard".to_string()),
            description: Some("Shared release guardrails".to_string()),
            default_global: Some(true),
            files: vec![SkillProposalFileChange {
                path: "scripts/guard.sh".to_string(),
                content: Some("#!/usr/bin/env bash\necho guard-v1\n".to_string()),
                executable: true,
                delete: false,
            }],
            rationale: Some("Prevents unverified tags across all crews".to_string()),
            mission_id: Some(m1.id.clone()),
            worker_id: None,
        })
        .send()
        .await
        .expect("crewmate propose create")
        .json()
        .await
        .expect("decode create proposal");
    assert_eq!(created_prop.slug, "global-release-guard");
    assert_eq!(created_prop.status, SkillProposalStatus::Pending);
    assert!(created_prop.default_global);

    let wrk_approve = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/approve",
            created_prop.id.as_str()
        ))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "note": "self-approve attempt" }))
        .send()
        .await
        .expect("wrk approve attempt");
    assert_eq!(wrk_approve.status(), 403);

    let wrk_reject = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/reject",
            created_prop.id.as_str()
        ))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("wrk reject attempt");
    assert_eq!(wrk_reject.status(), 403);

    let cap_approve = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/approve",
            created_prop.id.as_str()
        ))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap approve attempt");
    assert_eq!(cap_approve.status(), 403);

    let pending_list: ListSkillProposalsResponse = client
        .get(format!("{url}/v1/skills/proposals?status=pending"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list pending proposals")
        .json()
        .await
        .expect("decode pending list");
    assert_eq!(pending_list.proposals.len(), 1);
    assert_eq!(pending_list.proposals[0].id, created_prop.id);

    let approved_resp: ApproveSkillProposalResponse = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/approve",
            created_prop.id.as_str()
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "note": "Approved for all crews" }))
        .send()
        .await
        .expect("op approve create")
        .json()
        .await
        .expect("decode approve response");
    assert_eq!(approved_resp.proposal.status, SkillProposalStatus::Approved);
    assert_eq!(approved_resp.skill.slug, "global-release-guard");
    assert!(approved_resp.skill.default_global);

    let guard_disk = Path::new(&approved_resp.skill.disk_path).join("scripts/guard.sh");
    assert_eq!(
        fs::read_to_string(&guard_disk).expect("read guard.sh on disk"),
        "#!/usr/bin/env bash\necho guard-v1\n"
    );

    let direct_mutate = client
        .put(format!(
            "{url}/v1/skills/global-release-guard/files/scripts/guard.sh"
        ))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "direct overwrite".to_string(),
            executable: Some(true),
        })
        .send()
        .await
        .expect("direct mutate global");
    assert_eq!(direct_mutate.status(), 403);

    let update_prop: SkillProposalSummary = client
        .post(format!("{url}/v1/skills/proposals"))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateSkillProposalRequest {
            kind: SkillProposalKind::UpdateSkill,
            target_skill_id: Some("global-release-guard".to_string()),
            slug: None,
            name: None,
            description: Some("Updated global guardrails v2".to_string()),
            default_global: None,
            files: vec![
                SkillProposalFileChange {
                    path: "scripts/guard.sh".to_string(),
                    content: Some("#!/usr/bin/env bash\necho guard-v2\n".to_string()),
                    executable: true,
                    delete: false,
                },
                SkillProposalFileChange {
                    path: "references/policy.md".to_string(),
                    content: Some("# Policy\nAlways audit before release.\n".to_string()),
                    executable: false,
                    delete: false,
                },
            ],
            rationale: Some("Add release policy doc and upgrade script".to_string()),
            mission_id: Some(m1.id.clone()),
            worker_id: None,
        })
        .send()
        .await
        .expect("crewmate propose update")
        .json()
        .await
        .expect("decode update proposal");
    assert_eq!(update_prop.kind, SkillProposalKind::UpdateSkill);

    let approved_upd: ApproveSkillProposalResponse = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/approve",
            update_prop.id.as_str()
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("op approve update")
        .json()
        .await
        .expect("decode approved update");
    assert!(approved_upd.skill.default_global);
    assert_eq!(
        approved_upd.skill.description,
        "Updated global guardrails v2"
    );
    assert_eq!(
        fs::read_to_string(&guard_disk).expect("read updated guard.sh"),
        "#!/usr/bin/env bash\necho guard-v2\n"
    );
    let policy_disk = Path::new(&approved_upd.skill.disk_path).join("references/policy.md");
    assert!(
        fs::read_to_string(&policy_disk)
            .expect("read policy.md")
            .contains("Always audit before release.")
    );

    let reject_prop: SkillProposalSummary = client
        .post(format!("{url}/v1/skills/proposals"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateSkillProposalRequest {
            kind: SkillProposalKind::CreateSkill,
            target_skill_id: None,
            slug: None,
            name: Some("Temp Scratch Skill".to_string()),
            description: Some("Should be rejected".to_string()),
            default_global: Some(false),
            files: vec![],
            rationale: Some("Test rejection path".to_string()),
            mission_id: None,
            worker_id: None,
        })
        .send()
        .await
        .expect("cap propose rejectable")
        .json()
        .await
        .expect("decode rejectable");

    let rejected: SkillProposalSummary = client
        .post(format!(
            "{url}/v1/skills/proposals/{}/reject",
            reject_prop.id.as_str()
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "note": "Not needed" }))
        .send()
        .await
        .expect("op reject")
        .json()
        .await
        .expect("decode rejected");
    assert_eq!(rejected.status, SkillProposalStatus::Rejected);
    assert_eq!(rejected.review_note, "Not needed");
    assert!(state.store.get_skill(&op, "temp-scratch-skill").is_err());

    let events = state
        .store
        .list_events_since(&op, 0, 200)
        .expect("list proposal events");
    let event_kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    for expected in [
        "skill.proposal.created",
        "skill.proposal.approved",
        "skill.proposal.rejected",
    ] {
        assert!(
            event_kinds.contains(&expected),
            "missing SSE event {expected}; got {event_kinds:?}"
        );
    }

    let bin_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/helmroom");
    if bin_path.exists() {
        let local_script_dir = tempfile::tempdir().expect("local script dir");
        let local_script = local_script_dir.path().join("check.sh");
        fs::write(&local_script, "#!/usr/bin/env bash\necho cli-propose\n")
            .expect("write local script");

        let create_out = tokio::process::Command::from(common::cli_command(&bin_path))
            .args([
                "--url",
                &url,
                "--json",
                "skill",
                "create",
                "--name",
                "Auto Slug CLI Skill",
                "--description",
                "Created without --slug",
            ])
            .env("HELMROOM_TOKEN", &op_tok)
            .output()
            .await
            .expect("cli skill create without slug");
        assert!(
            create_out.status.success(),
            "cli create without slug failed: {}",
            String::from_utf8_lossy(&create_out.stderr)
        );
        let create_json: Value =
            serde_json::from_slice(&create_out.stdout).expect("decode cli auto-slug");
        assert_eq!(create_json["slug"], "auto-slug-cli-skill");

        let file_arg = format!("scripts/check.sh={}", local_script.display());
        let propose_out = tokio::process::Command::from(common::cli_command(&bin_path))
            .args([
                "--url",
                &url,
                "--json",
                "skill",
                "propose",
                "--name",
                "CLI Proposed Skill",
                "--description",
                "Proposed via CLI",
                "--file",
                &file_arg,
                "--global",
                "--rationale",
                "Useful across missions",
            ])
            .env("HELMROOM_TOKEN", &wrk_tok)
            .env("HELMROOM_MISSION_ID", m1.id.as_str())
            .env("HELMROOM_CREWMATE_ID", w1.id.as_str())
            .output()
            .await
            .expect("cli skill propose");
        assert!(
            propose_out.status.success(),
            "cli propose failed: {}",
            String::from_utf8_lossy(&propose_out.stderr)
        );
        let prop_json: Value =
            serde_json::from_slice(&propose_out.stdout).expect("decode cli proposal");
        assert_eq!(prop_json["slug"], "cli-proposed-skill");
        assert_eq!(prop_json["default_global"], true);

        let list_props_out = tokio::process::Command::from(common::cli_command(&bin_path))
            .args([
                "--url",
                &url,
                "--json",
                "skill",
                "proposals",
                "--status",
                "pending",
            ])
            .env("HELMROOM_TOKEN", &op_tok)
            .output()
            .await
            .expect("cli skill proposals");
        assert!(
            list_props_out.status.success(),
            "cli proposals list failed: {}",
            String::from_utf8_lossy(&list_props_out.stderr)
        );
        let list_json: Value =
            serde_json::from_slice(&list_props_out.stdout).expect("decode cli proposals list");
        let props_arr = list_json["proposals"].as_array().expect("proposals array");
        assert!(
            props_arr
                .iter()
                .any(|p| p["slug"].as_str() == Some("cli-proposed-skill")),
            "expected cli-proposed-skill in pending proposals"
        );
    }

    let _ = tx.send(true);
}

#[tokio::test]
async fn skill_pull_tracking_is_deterministic_and_deduplicated_per_run() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn test server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let (_, op_tok) = state
        .store
        .mint_token(
            &op,
            "op-cli",
            ActorType::Operator,
            "dub",
            None,
            None,
            Scope::operator_scopes(),
            Some(3600),
        )
        .expect("mint op token");

    let m1: Mission = client
        .post(format!("{url}/v1/missions"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Alpha".to_string(),
            goal: "Track skill pulls".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Alpha".to_string()),
            captain_avatar: None,
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create m1")
        .json()
        .await
        .expect("decode m1");

    let w1: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: m1.id.clone(),
            parent_worker_id: None,
            name: Some("Scout".to_string()),
            avatar: None,
            title: "Read skills".to_string(),
            role: None,
            prompt: "Inspect skills".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn w1")
        .json()
        .await
        .expect("decode w1");

    let (_, cap_tok) = state
        .store
        .mint_token(
            &op,
            "cap-m1",
            ActorType::Captain,
            &format!("captain:{}", m1.id.as_str()),
            Some(&m1.id),
            None,
            Scope::captain_scopes(),
            Some(3600),
        )
        .expect("mint cap token");

    let (_, wrk_tok) = state
        .store
        .mint_token(
            &op,
            "wrk-w1",
            ActorType::Worker,
            &format!("worker:{}", w1.id.as_str()),
            Some(&m1.id),
            Some(&w1.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint worker token");

    let created: SkillSummary = client
        .post(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateSkillRequest {
            slug: Some("deploy-audit".to_string()),
            name: Some("Deploy Audit".to_string()),
            description: Some("Deterministic deploy checks".to_string()),
            skill_md: None,
            default_global: true,
            files: vec![],
        })
        .send()
        .await
        .expect("create skill")
        .json()
        .await
        .expect("decode skill");
    assert_eq!(created.pull_count, 0);
    assert_eq!(created.last_pulled_at, None);
    assert!(created.pulls.is_empty());

    let _: SkillFileContent = client
        .put(format!("{url}/v1/skills/deploy-audit/files/scripts/run.sh"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "#!/usr/bin/env bash\necho ok\n".to_string(),
            executable: Some(true),
        })
        .send()
        .await
        .expect("write script")
        .json()
        .await
        .expect("decode script");

    let op_detail: SkillDetailResponse = client
        .get(format!("{url}/v1/skills/{}", created.id.as_str()))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("op get skill")
        .json()
        .await
        .expect("decode op detail");
    assert_eq!(op_detail.skill.pull_count, 0);

    let _: ListSkillFilesResponse = client
        .get(format!("{url}/v1/skills/deploy-audit/files"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("op list files")
        .json()
        .await
        .expect("decode op files");

    let _: SkillFileContent = client
        .get(format!("{url}/v1/skills/deploy-audit/files/SKILL.md"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("op read SKILL.md")
        .json()
        .await
        .expect("decode op SKILL.md");

    let op_mcp_init = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("op mcp init");
    let op_mcp_sid = op_mcp_init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .expect("op mcp sid")
        .to_string();
    let _: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &op_mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "skill_read_file",
                "arguments": { "skill": "deploy-audit", "path": "SKILL.md" }
            }
        }))
        .send()
        .await
        .expect("op mcp read")
        .json()
        .await
        .expect("decode op mcp read");

    let after_op = state
        .store
        .get_skill(&op, "deploy-audit")
        .expect("get after op");
    assert_eq!(
        after_op.pull_count, 0,
        "operator UI/CLI/MCP reads must never increment pull_count"
    );
    assert!(after_op.pulls.is_empty());

    let run1 = state
        .store
        .create_agent_run(&NewAgentRun {
            workspace_id: ws.clone(),
            mission_id: m1.id.clone(),
            worker_id: None,
            actor_name: "Alpha".to_string(),
            provider: ProviderPlan::Claude,
            model: "claude-sonnet-4-6".to_string(),
            program: "claude".to_string(),
            workdir: "/tmp".to_string(),
            reply_dest_json: "{}".to_string(),
            had_session: false,
            steer_message: None,
        })
        .expect("create run1");
    state
        .store
        .mark_agent_run_running(&run1.id, 12345, "", "", "")
        .expect("mark run1 running");

    let cap_detail: SkillDetailResponse = client
        .get(format!("{url}/v1/skills/deploy-audit"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap get")
        .json()
        .await
        .expect("decode cap detail");
    assert_eq!(cap_detail.skill.pull_count, 1);

    let _: SkillFileContent = client
        .get(format!("{url}/v1/skills/deploy-audit/files/SKILL.md"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap read SKILL.md")
        .json()
        .await
        .expect("decode cap SKILL.md");

    let _: SkillFileContent = client
        .get(format!("{url}/v1/skills/deploy-audit/files/scripts/run.sh"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cap read script")
        .json()
        .await
        .expect("decode cap script");

    let dup_harness = state
        .store
        .record_skill_pull(
            &ws,
            "deploy-audit",
            &m1.id,
            None,
            Some(&run1.id),
            "harness_tool",
        )
        .expect("dup harness pull");
    assert!(
        !dup_harness,
        "harness tool detection inside the same run_id must deduplicate"
    );

    let cap_mcp_init = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("cap mcp init");
    let cap_mcp_sid = cap_mcp_init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .expect("cap mcp sid")
        .to_string();

    let _: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &cap_mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "skill_read_file",
                "arguments": { "skill": "deploy-audit", "path": "SKILL.md" }
            }
        }))
        .send()
        .await
        .expect("cap mcp read in run1")
        .json()
        .await
        .expect("decode cap mcp read");

    let after_run1 = state
        .store
        .get_skill(&op, "deploy-audit")
        .expect("get after run1");
    assert_eq!(
        after_run1.pull_count, 1,
        "multiple reads across HTTP/MCP/harness inside one run_id must count as 1 pull"
    );
    assert!(after_run1.last_pulled_at.is_some());
    assert_eq!(after_run1.pulls.len(), 1);
    assert_eq!(after_run1.pulls[0].mission_id, m1.id);
    assert_eq!(after_run1.pulls[0].worker_id, None);
    assert_eq!(after_run1.pulls[0].pull_count, 1);

    state
        .store
        .finish_agent_run(&run1.id, "completed")
        .expect("finish run1");
    let run2 = state
        .store
        .create_agent_run(&NewAgentRun {
            workspace_id: ws.clone(),
            mission_id: m1.id.clone(),
            worker_id: None,
            actor_name: "Alpha".to_string(),
            provider: ProviderPlan::Claude,
            model: "claude-sonnet-4-6".to_string(),
            program: "claude".to_string(),
            workdir: "/tmp".to_string(),
            reply_dest_json: "{}".to_string(),
            had_session: true,
            steer_message: None,
        })
        .expect("create run2");
    state
        .store
        .mark_agent_run_running(&run2.id, 12346, "", "", "")
        .expect("mark run2 running");

    let _: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &cap_mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "skill_get",
                "arguments": { "skill": "deploy-audit" }
            }
        }))
        .send()
        .await
        .expect("cap mcp skill_get in run2")
        .json()
        .await
        .expect("decode cap mcp skill_get");

    let after_run2 = state
        .store
        .get_skill(&op, "deploy-audit")
        .expect("get after run2");
    assert_eq!(after_run2.pull_count, 2);
    assert_eq!(after_run2.pulls.len(), 1);
    assert_eq!(after_run2.pulls[0].pull_count, 2);

    let wrk_run = state
        .store
        .create_agent_run(&NewAgentRun {
            workspace_id: ws.clone(),
            mission_id: m1.id.clone(),
            worker_id: Some(w1.id.clone()),
            actor_name: "Scout".to_string(),
            provider: ProviderPlan::Claude,
            model: "claude-sonnet-4-6".to_string(),
            program: "claude".to_string(),
            workdir: "/tmp".to_string(),
            reply_dest_json: "{}".to_string(),
            had_session: false,
            steer_message: None,
        })
        .expect("create wrk_run");
    state
        .store
        .mark_agent_run_running(&wrk_run.id, 12347, "", "", "")
        .expect("mark wrk_run running");

    let _: SkillFileContent = client
        .get(format!("{url}/v1/skills/deploy-audit/files/SKILL.md"))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("wrk read SKILL.md")
        .json()
        .await
        .expect("decode wrk SKILL.md");

    let _: ListSkillFilesResponse = client
        .get(format!("{url}/v1/skills/deploy-audit/files"))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("wrk list files")
        .json()
        .await
        .expect("decode wrk files");

    let listed: ListSkillsResponse = client
        .get(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list skills")
        .json()
        .await
        .expect("decode list skills");
    let listed_skill = listed
        .skills
        .iter()
        .find(|s| s.slug == "deploy-audit")
        .expect("deploy-audit in list");
    assert_eq!(listed_skill.pull_count, 3);
    assert_eq!(listed_skill.pulls.len(), 2);
    assert!(
        listed_skill
            .pulls
            .iter()
            .any(|p| p.mission_id == m1.id && p.worker_id.is_none() && p.pull_count == 2)
    );
    assert!(listed_skill.pulls.iter().any(|p| p.mission_id == m1.id
        && p.worker_id.as_ref() == Some(&w1.id)
        && p.pull_count == 1));

    let events = state
        .store
        .list_events_since(&op, 0, 200)
        .expect("list events");
    let pull_events: Vec<&helmroom_core::types::Event> =
        events.iter().filter(|e| e.kind == "skill.pulled").collect();
    assert_eq!(pull_events.len(), 3);
    let parsed_ev: Value =
        serde_json::from_str(&pull_events[0].summary).expect("event payload json");
    assert_eq!(parsed_ev["slug"], "deploy-audit");
    assert_eq!(parsed_ev["mission_id"], m1.id.as_str());

    let _ = tx.send(true);
}

async fn mcp_tool_call(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    session: &str,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    client
        .post(format!("{url}/mcp"))
        .bearer_auth(token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", session)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .send()
        .await
        .map_err(|e| format!("mcp tools/call {name}: {e}"))?
        .json()
        .await
        .map_err(|e| format!("decode mcp tools/call {name}: {e}"))
}

async fn mcp_session(client: &reqwest::Client, url: &str, token: &str) -> Result<String, String> {
    client
        .post(format!("{url}/mcp"))
        .bearer_auth(token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .map_err(|e| format!("mcp initialize: {e}"))?
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| "mcp initialize returned no session id".to_string())
}

fn update_proposal_body(target: &str, files: &[(&str, &str)]) -> Value {
    json!({
        "kind": "update_skill",
        "target_skill_id": target,
        "rationale": "Keep the skill current",
        "files": files
            .iter()
            .map(|(path, content)| json!({ "path": path, "content": content }))
            .collect::<Vec<_>>()
    })
}

#[tokio::test]
async fn skill_proposal_conflict_guard_http_mcp_cli_parity() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn test server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let (_, op_tok) = state
        .store
        .mint_token(
            &op,
            "op-cli",
            ActorType::Operator,
            "dub",
            None,
            None,
            Scope::operator_scopes(),
            Some(3600),
        )
        .expect("mint op token");
    let mission = state
        .store
        .create_mission(&op, "Forge", "Guard QA", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    let mut agent_tokens = Vec::new();
    for title in ["Agent A", "Agent B"] {
        let worker = state
            .store
            .spawn_worker(&op, &mission.id, title, "Propose", ProviderPlan::Claude)
            .expect("spawn crewmate");
        let (_, token) = state
            .store
            .mint_token(
                &op,
                &format!("tok-{}", worker.id.as_str()),
                ActorType::Worker,
                &format!("worker:{}", worker.id.as_str()),
                Some(&mission.id),
                Some(&worker.id),
                Scope::worker_scopes(),
                Some(3600),
            )
            .expect("mint crewmate token");
        agent_tokens.push(token);
    }
    let (tok_a, tok_b) = (agent_tokens[0].clone(), agent_tokens[1].clone());
    let op_mcp = mcp_session(&client, &url, &op_tok)
        .await
        .expect("operator mcp session");
    let b_mcp = mcp_session(&client, &url, &tok_b)
        .await
        .expect("agent mcp session");

    let skill: SkillSummary = client
        .post(format!("{url}/v1/skills"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "slug": "website-hook",
            "name": "Website Hook",
            "description": "Site architecture",
            "skill_md": "# Website Hook\nv1\n",
            "default_global": true,
            "files": [{ "path": "principles-log.md", "content": "- principle one\n" }]
        }))
        .send()
        .await
        .expect("create skill")
        .json()
        .await
        .expect("decode skill");
    let skill_dir = Path::new(&skill.disk_path).to_path_buf();
    let propose_http = |token: String, body: Value| {
        let client = client.clone();
        let url = url.clone();
        async move {
            let resp = client
                .post(format!("{url}/v1/skills/proposals"))
                .bearer_auth(token)
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&body)
                .send()
                .await
                .expect("propose over http");
            assert_eq!(resp.status(), 200);
            resp.json::<SkillProposalSummary>()
                .await
                .expect("decode proposal")
        }
    };
    let approve_http = |id: String, body: Value| {
        let client = client.clone();
        let url = url.clone();
        let op_tok = op_tok.clone();
        async move {
            client
                .post(format!("{url}/v1/skills/proposals/{id}/approve"))
                .bearer_auth(op_tok)
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&body)
                .send()
                .await
                .expect("approve over http")
        }
    };
    let list_http = |query: String| {
        let client = client.clone();
        let url = url.clone();
        let op_tok = op_tok.clone();
        async move {
            client
                .get(format!("{url}/v1/skills/proposals{query}"))
                .bearer_auth(op_tok)
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .send()
                .await
                .expect("list proposals")
                .json::<ListSkillProposalsResponse>()
                .await
                .expect("decode proposals")
                .proposals
        }
    };

    let a_first = propose_http(
        tok_a.clone(),
        update_proposal_body("website-hook", &[("principles-log.md", "- A first\n")]),
    )
    .await;
    assert!(a_first.base_fingerprint.is_some());
    let a_older = propose_http(
        tok_a.clone(),
        update_proposal_body(
            "website-hook",
            &[
                ("SKILL.md", "# Website Hook\nolder edit\n"),
                ("principles-log.md", "- principle one\n- principle two\n"),
            ],
        ),
    )
    .await;

    let superseded = list_http("?status=superseded".to_string()).await;
    assert_eq!(superseded.len(), 1);
    assert_eq!(superseded[0].id, a_first.id);
    assert_eq!(superseded[0].status, SkillProposalStatus::Superseded);
    assert_eq!(
        superseded[0].superseded_by_proposal_id,
        Some(a_older.id.clone())
    );

    let newer_md = "# Website Hook\nolder edit\nplus the newer superset\n";
    let newer_log = "- principle one\n- principle two\n- principle three\n";
    let b_newer_mcp = mcp_tool_call(
        &client,
        &url,
        &tok_b,
        &b_mcp,
        "skill_propose",
        update_proposal_body(
            "website-hook",
            &[("SKILL.md", newer_md), ("principles-log.md", newer_log)],
        ),
    )
    .await
    .expect("mcp tool call");
    assert_eq!(b_newer_mcp["result"]["isError"], false, "{b_newer_mcp}");
    let b_newer_id = b_newer_mcp["result"]["structuredContent"]["id"]
        .as_str()
        .expect("mcp proposal id")
        .to_string();
    assert_eq!(
        b_newer_mcp["result"]["structuredContent"]["competing_pending_count"],
        1
    );

    let pending = list_http("?status=pending".to_string()).await;
    assert_eq!(pending.len(), 2);
    for p in &pending {
        assert_eq!(p.competing_pending_count, 1, "{}", p.id.as_str());
        assert!(!p.is_stale, "{}", p.id.as_str());
    }

    let approve_newer = approve_http(b_newer_id.clone(), json!({})).await;
    assert_eq!(approve_newer.status(), 200);

    let stale_http = approve_http(a_older.id.as_str().to_string(), json!({ "note": "late" })).await;
    assert_eq!(stale_http.status(), 409);
    let stale_http_body: Value = stale_http.json().await.expect("decode 409 body");
    assert_eq!(stale_http_body["error"]["code"], "E_CONFLICT");
    let http_message = stale_http_body["error"]["message"]
        .as_str()
        .expect("409 message");
    assert!(http_message.contains(&b_newer_id), "{http_message}");
    assert!(
        http_message.contains("SKILL.md, principles-log.md"),
        "{http_message}"
    );
    assert!(
        stale_http_body["error"]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("force=true") && hint.contains("Overwrite anyway")),
        "{stale_http_body}"
    );

    let explicit_false =
        approve_http(a_older.id.as_str().to_string(), json!({ "force": false })).await;
    assert_eq!(explicit_false.status(), 409);

    let stale_mcp = mcp_tool_call(
        &client,
        &url,
        &op_tok,
        &op_mcp,
        "skill_proposal_approve",
        json!({ "proposal_id": a_older.id.as_str() }),
    )
    .await
    .expect("mcp tool call");
    assert_eq!(stale_mcp["result"]["isError"], true, "{stale_mcp}");
    assert_eq!(
        stale_mcp["result"]["structuredContent"]["error"]["code"],
        "E_CONFLICT"
    );
    assert_eq!(
        stale_mcp["result"]["structuredContent"]["error"]["message"],
        stale_http_body["error"]["message"],
        "HTTP and MCP report the same conflict"
    );

    assert_eq!(
        fs::read_to_string(skill_dir.join("SKILL.md")).expect("SKILL.md"),
        newer_md,
        "refused approvals leave the newer files byte for byte"
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("principles-log.md")).expect("principles-log.md"),
        newer_log
    );

    let one_http = list_http(format!("?id={}", a_older.id.as_str())).await;
    assert_eq!(one_http.len(), 1);
    assert!(one_http[0].is_stale);
    let expected_reason =
        format!("Skill was updated by {b_newer_id} after this proposal was created.");
    assert_eq!(
        one_http[0].stale_reason.as_deref(),
        Some(expected_reason.as_str())
    );
    assert_eq!(one_http[0].status, SkillProposalStatus::Pending);
    assert!(
        list_http(format!("?id={}&status=approved", a_older.id.as_str()))
            .await
            .is_empty(),
        "the id filter still honours the status filter"
    );
    let missing = client
        .get(format!("{url}/v1/skills/proposals?id=sp-missing0"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list unknown id");
    assert_eq!(missing.status(), 404);

    let listed_mcp = mcp_tool_call(
        &client,
        &url,
        &tok_b,
        &b_mcp,
        "skill_proposals",
        json!({ "status": "pending" }),
    )
    .await
    .expect("mcp tool call");
    let mcp_pending = listed_mcp["result"]["structuredContent"]["proposals"]
        .as_array()
        .expect("mcp proposals");
    assert_eq!(mcp_pending.len(), 1);
    assert_eq!(mcp_pending[0]["id"], a_older.id.as_str());
    assert_eq!(mcp_pending[0]["is_stale"], true);
    assert_eq!(mcp_pending[0]["stale_reason"], expected_reason.as_str());
    assert_eq!(mcp_pending[0]["competing_pending_count"], 0);

    let agent_force = mcp_tool_call(
        &client,
        &url,
        &tok_b,
        &b_mcp,
        "skill_proposal_approve",
        json!({ "proposal_id": a_older.id.as_str(), "force": true }),
    )
    .await
    .expect("mcp tool call");
    assert_eq!(agent_force["result"]["isError"], true);
    assert_eq!(
        agent_force["result"]["structuredContent"]["error"]["code"], "E_FORBIDDEN",
        "an agent cannot approve, forced or not"
    );
    let agent_reject = mcp_tool_call(
        &client,
        &url,
        &tok_b,
        &b_mcp,
        "skill_proposal_reject",
        json!({ "proposal_id": a_older.id.as_str() }),
    )
    .await
    .expect("mcp tool call");
    assert_eq!(
        agent_reject["result"]["structuredContent"]["error"]["code"],
        "E_FORBIDDEN"
    );

    let forced_mcp = mcp_tool_call(
        &client,
        &url,
        &op_tok,
        &op_mcp,
        "skill_proposal_approve",
        json!({ "proposal_id": a_older.id.as_str(), "force": true, "note": "replace on purpose" }),
    )
    .await
    .expect("mcp tool call");
    assert_eq!(forced_mcp["result"]["isError"], false, "{forced_mcp}");
    assert_eq!(
        forced_mcp["result"]["structuredContent"]["proposal"]["status"],
        "approved"
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("SKILL.md")).expect("SKILL.md"),
        "# Website Hook\nolder edit\n"
    );

    let b_second = propose_http(
        tok_b.clone(),
        update_proposal_body("website-hook", &[("principles-log.md", "- B second\n")]),
    )
    .await;
    let direct_edit = client
        .put(format!(
            "{url}/v1/skills/website-hook/files/principles-log.md"
        ))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&WriteSkillFileRequest {
            content: "- operator hand edit\n".to_string(),
            executable: None,
        })
        .send()
        .await
        .expect("operator edits the skill directly");
    assert_eq!(direct_edit.status(), 200);
    let after_edit = approve_http(b_second.id.as_str().to_string(), json!({})).await;
    assert_eq!(after_edit.status(), 409);
    let after_edit_body: Value = after_edit.json().await.expect("decode 409 body");
    assert!(
        after_edit_body["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("Skill was edited after this proposal was created.")),
        "{after_edit_body}"
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("principles-log.md")).expect("principles-log.md"),
        "- operator hand edit\n"
    );
    let forced_http =
        approve_http(b_second.id.as_str().to_string(), json!({ "force": true })).await;
    assert_eq!(forced_http.status(), 200);
    let forced_http_body: ApproveSkillProposalResponse =
        forced_http.json().await.expect("decode forced approve");
    assert_eq!(
        forced_http_body.proposal.status,
        SkillProposalStatus::Approved
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("principles-log.md")).expect("principles-log.md"),
        "- B second\n"
    );

    let events = state
        .store
        .list_events_since(&op, 0, 500)
        .expect("list events");
    assert!(
        events
            .iter()
            .any(|e| e.kind == "skill.updated" && e.summary.contains("superseded")),
        "superseding publishes skill.updated"
    );
    let audit = state.store.list_audit(&op, 500).expect("list audit");
    assert_eq!(
        audit
            .iter()
            .filter(|a| a.action == "skill.proposal.approved"
                && a.summary.contains("(forced overwrite over changed base)"))
            .count(),
        2,
        "both forced approvals are recorded as overwrites"
    );

    let tools: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&op_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &op_mcp)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("mcp tools/list")
        .json()
        .await
        .expect("decode tools/list");
    let approve_tool = tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|t| t["name"] == "skill_proposal_approve")
        .expect("skill_proposal_approve is listed");
    assert_eq!(
        approve_tool["inputSchema"]["properties"]["force"]["type"],
        "boolean"
    );

    let bin_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/helmroom");
    if bin_path.exists() {
        let cli_prop = propose_http(
            tok_a.clone(),
            update_proposal_body(
                "website-hook",
                &[("principles-log.md", "- A via cli review\n")],
            ),
        )
        .await;
        let competing = propose_http(
            tok_b.clone(),
            update_proposal_body("website-hook", &[("principles-log.md", "- B competing\n")]),
        )
        .await;
        let approve_competing = approve_http(competing.id.as_str().to_string(), json!({})).await;
        assert_eq!(approve_competing.status(), 200);

        let run_cli = |args: Vec<String>| {
            let bin_path = bin_path.clone();
            let url = url.clone();
            let op_tok = op_tok.clone();
            async move {
                tokio::process::Command::from(common::cli_command(&bin_path))
                    .args(["--url", &url, "--json", "skill"])
                    .args(args)
                    .env("HELMROOM_TOKEN", &op_tok)
                    .output()
                    .await
                    .expect("run helmroom skill")
            }
        };
        let id = cli_prop.id.as_str().to_string();

        let show = run_cli(vec!["proposal".into(), "show".into(), id.clone()]).await;
        assert!(
            show.status.success(),
            "cli proposal show failed: {}",
            String::from_utf8_lossy(&show.stderr)
        );
        let shown: Value = serde_json::from_slice(&show.stdout).expect("decode cli show");
        assert_eq!(shown["id"], id.as_str());
        assert_eq!(shown["is_stale"], true);

        let refused = run_cli(vec!["proposal".into(), "approve".into(), id.clone()]).await;
        assert!(!refused.status.success(), "an outdated approve must fail");
        let refused_text = format!(
            "{}{}",
            String::from_utf8_lossy(&refused.stdout),
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(refused_text.contains("E_CONFLICT"), "{refused_text}");
        assert!(refused_text.contains("force=true"), "{refused_text}");
        assert_eq!(
            fs::read_to_string(skill_dir.join("principles-log.md")).expect("principles-log.md"),
            "- B competing\n"
        );

        let forced = run_cli(vec![
            "proposal".into(),
            "approve".into(),
            id.clone(),
            "--force".into(),
            "--note".into(),
            "cli overwrite".into(),
        ])
        .await;
        assert!(
            forced.status.success(),
            "cli forced approve failed: {}",
            String::from_utf8_lossy(&forced.stderr)
        );
        let forced_json: Value =
            serde_json::from_slice(&forced.stdout).expect("decode cli approve");
        assert_eq!(forced_json["proposal"]["status"], "approved");
        assert_eq!(forced_json["proposal"]["review_note"], "cli overwrite");
        assert_eq!(
            fs::read_to_string(skill_dir.join("principles-log.md")).expect("principles-log.md"),
            "- A via cli review\n"
        );

        let to_reject = propose_http(
            tok_a.clone(),
            update_proposal_body("website-hook", &[("principles-log.md", "- reject me\n")]),
        )
        .await;
        let rejected = run_cli(vec![
            "proposal".into(),
            "reject".into(),
            to_reject.id.as_str().to_string(),
            "--note".into(),
            "not needed".into(),
        ])
        .await;
        assert!(
            rejected.status.success(),
            "cli reject failed: {}",
            String::from_utf8_lossy(&rejected.stderr)
        );
        let rejected_json: Value =
            serde_json::from_slice(&rejected.stdout).expect("decode cli reject");
        assert_eq!(rejected_json["status"], "rejected");
    }

    let _ = tx.send(true);
}
