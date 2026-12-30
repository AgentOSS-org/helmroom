// why: the tests that need shell scripts are Unix-only, which leaves their helpers unused on Windows
#![cfg_attr(windows, allow(dead_code, unused_imports))]
mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use helmroom_core::contract::{
    CreateAccountRequest, CreateMissionRequest, ListChatResponse, MissionDetailResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, SendChatRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::security::{MAX_ATTACHMENT_UPLOAD_BYTES, MAX_CHAT_ATTACHMENTS};
use helmroom_core::types::{ChatAttachment, ChatMessage, Mission};
use helmroom_server::supervisor::format_chat_prompt_with_attachments;
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server(mode: RuntimeMode) -> Result<TestServerHandle, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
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
async fn chat_attachments_upload_validation_roundtrip_mcp_and_cli() {
    let (url, _state, tx, tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();

    let mission: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Attach QA".to_string(),
            goal: "Verify chat attachments end to end".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("Nova".to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");
    let mid = mission.id.as_str().to_string();

    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89,
    ];
    let png_upload: ChatAttachment = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=screen%20shot%20(1).png"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "image/png")
        .body(png_bytes.clone())
        .send()
        .await
        .expect("upload png")
        .json()
        .await
        .expect("png attachment json");
    assert!(png_upload.rel_path.starts_with("attachments/"));
    assert_eq!(png_upload.name, "screen_shot__1_.png");
    assert_eq!(png_upload.mime_type, "image/png");
    assert_eq!(
        png_upload.size_bytes,
        u64::try_from(png_bytes.len()).expect("len")
    );
    assert!(std::path::Path::new(&png_upload.abs_path).is_file());

    let raw_png = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path={}",
            png_upload.rel_path
        ))
        .send()
        .await
        .expect("fetch raw png");
    assert_eq!(raw_png.status(), 200);
    assert_eq!(
        raw_png.bytes().await.expect("raw bytes").as_ref(),
        png_bytes.as_slice()
    );

    let txt_bytes = b"line1: ok\nline2: error in auth handler\n".to_vec();
    let txt_upload: ChatAttachment = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=../../evil/path/notes%20v2.txt"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "text/plain")
        .body(txt_bytes.clone())
        .send()
        .await
        .expect("upload txt")
        .json()
        .await
        .expect("txt attachment json");
    assert!(txt_upload.rel_path.starts_with("attachments/"));
    assert!(!txt_upload.rel_path.contains(".."));
    assert_eq!(txt_upload.name, "notes_v2.txt");
    assert_eq!(txt_upload.mime_type, "text/plain");
    assert_eq!(
        txt_upload.size_bytes,
        u64::try_from(txt_bytes.len()).expect("len")
    );

    let dots_upload: ChatAttachment = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=../../.."
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "image/png")
        .body(png_bytes.clone())
        .send()
        .await
        .expect("upload dots name")
        .json()
        .await
        .expect("dots fallback json");
    assert!(dots_upload.rel_path.starts_with("attachments/"));
    assert_eq!(dots_upload.name, "pasted-image.png");

    let long_name = format!("{}.pdf", "a".repeat(180));
    let long_upload: ChatAttachment = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name={long_name}"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "application/pdf")
        .body(b"%PDF-1.4\n".to_vec())
        .send()
        .await
        .expect("upload long name")
        .json()
        .await
        .expect("long name json");
    assert!(long_upload.name.len() <= 120);
    assert!(long_upload.name.ends_with(".pdf"));
    assert_eq!(long_upload.mime_type, "application/pdf");

    let medium_bytes = vec![0x42u8; 3 * 1024 * 1024];
    let medium_resp = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=medium.bin"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "application/octet-stream")
        .body(medium_bytes)
        .send()
        .await
        .expect("upload 3 MiB");
    assert_eq!(
        medium_resp.status(),
        200,
        "upload route must allow payloads above the 2 MiB JSON cap"
    );

    let oversized_upload = vec![0u8; MAX_ATTACHMENT_UPLOAD_BYTES + 1];
    let oversized_resp = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=too-big.bin"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "application/octet-stream")
        .body(oversized_upload)
        .send()
        .await
        .expect("upload >25 MiB");
    assert_eq!(oversized_resp.status(), 413);

    let huge_json = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "application/json")
        .body(format!(
            "{{\"mission_id\":\"{mid}\",\"body\":\"{}\"}}",
            "x".repeat(3 * 1024 * 1024)
        ))
        .send()
        .await
        .expect("huge json post");
    assert_eq!(
        huge_json.status(),
        413,
        "regular JSON routes must retain MAX_BODY_BYTES limit"
    );

    let empty_both = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "   ".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("empty both");
    assert_eq!(empty_both.status(), 400);

    let bad_traversal = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Check this".to_string(),
            attachments: vec!["../secret.txt".to_string()],
        })
        .send()
        .await
        .expect("traversal attachment");
    assert_eq!(bad_traversal.status(), 400);
    let bad_trav_json: Value = bad_traversal.json().await.expect("trav json");
    assert_eq!(bad_trav_json["error"]["code"], "E_WORKTREE_ESCAPE");

    let missing_att = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Check missing".to_string(),
            attachments: vec!["attachments/does-not-exist.png".to_string()],
        })
        .send()
        .await
        .expect("missing attachment");
    assert_eq!(missing_att.status(), 404);

    let too_many_paths: Vec<String> = (0..=MAX_CHAT_ATTACHMENTS)
        .map(|i| format!("attachments/file-{i}.txt"))
        .collect();
    let too_many_resp = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Too many".to_string(),
            attachments: too_many_paths,
        })
        .send()
        .await
        .expect("too many attachments");
    assert_eq!(too_many_resp.status(), 400);

    let msg_with_text: ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Please inspect these two files".to_string(),
            attachments: vec![png_upload.rel_path.clone(), txt_upload.rel_path.clone()],
        })
        .send()
        .await
        .expect("send chat with attachments and text")
        .json()
        .await
        .expect("chat json");
    assert_eq!(msg_with_text.body, "Please inspect these two files");
    assert_eq!(msg_with_text.attachments.len(), 2);
    assert_eq!(msg_with_text.attachments[0].rel_path, png_upload.rel_path);
    assert_eq!(msg_with_text.attachments[0].name, "screen_shot__1_.png");
    assert_eq!(msg_with_text.attachments[1].rel_path, txt_upload.rel_path);
    assert_eq!(msg_with_text.attachments[1].name, "notes_v2.txt");

    let msg_only_att: ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: String::new(),
            attachments: vec![png_upload.rel_path.clone()],
        })
        .send()
        .await
        .expect("send attachment-only chat")
        .json()
        .await
        .expect("attachment-only json");
    assert!(msg_only_att.body.is_empty());
    assert_eq!(msg_only_att.attachments.len(), 1);
    assert_eq!(msg_only_att.attachments[0].rel_path, png_upload.rel_path);

    let listed: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list chat")
        .json()
        .await
        .expect("list chat json");
    let found_text = listed
        .messages
        .iter()
        .find(|m| m.id == msg_with_text.id)
        .expect("text+att message persisted");
    assert_eq!(found_text.attachments.len(), 2);
    assert_eq!(found_text.attachments[0].abs_path, png_upload.abs_path);
    let found_only = listed
        .messages
        .iter()
        .find(|m| m.id == msg_only_att.id)
        .expect("att-only message persisted");
    assert!(found_only.body.is_empty());
    assert_eq!(found_only.attachments.len(), 1);

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("mission detail")
        .json()
        .await
        .expect("detail json");
    let snap_msg = detail
        .chat_messages
        .iter()
        .find(|m| m.id == msg_with_text.id)
        .expect("snapshot contains message");
    assert_eq!(snap_msg.attachments.len(), 2);

    let prompt_block =
        format_chat_prompt_with_attachments("Check layout", &msg_with_text.attachments);
    assert!(prompt_block.contains("Check layout"));
    assert!(prompt_block.contains("[Attached files saved in $HELMROOM_SHARED_DIR"));
    assert!(prompt_block.contains("screen_shot__1_.png (image/png,"));
    assert!(prompt_block.contains(&png_upload.abs_path));
    assert!(prompt_block.contains("notes_v2.txt (text/plain,"));
    assert!(prompt_block.contains(&txt_upload.abs_path));

    let mcp_init = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .send()
        .await
        .expect("mcp init");
    let mcp_sid = mcp_init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .expect("mcp sid")
        .to_string();
    let mcp_send: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "chat_send",
                "arguments": {
                    "mission_id": mid,
                    "attachments": [txt_upload.rel_path]
                }
            }
        }))
        .send()
        .await
        .expect("mcp chat_send")
        .json()
        .await
        .expect("mcp json");
    assert_eq!(mcp_send["result"]["isError"], false);
    assert_eq!(
        mcp_send["result"]["structuredContent"]["attachments"][0]["rel_path"],
        txt_upload.rel_path
    );

    let cli_bin = std::env::current_exe()
        .expect("exe")
        .parent()
        .expect("deps")
        .parent()
        .expect("debug")
        .join("helmroom");
    if cli_bin.is_file() {
        let local_img = tmp.path().join("cli-shot.png");
        std::fs::write(&local_img, &png_bytes).expect("write local png");
        let local_log = tmp.path().join("cli-run.log");
        std::fs::write(&local_log, b"cli attachment payload\n").expect("write local log");

        let cli_out = common::cli_command(&cli_bin)
            .args([
                "--url",
                &url,
                "--json",
                "chat",
                "send",
                "--mission",
                &mid,
                "--attach",
                local_img.to_str().expect("img path"),
                "--attach",
                local_log.to_str().expect("log path"),
            ])
            .output()
            .expect("run captain chat send --attach");
        assert!(
            cli_out.status.success(),
            "captain chat send --attach failed: {}",
            String::from_utf8_lossy(&cli_out.stderr)
        );
        let cli_msg: ChatMessage =
            serde_json::from_slice(&cli_out.stdout).expect("decode cli chat json");
        assert!(cli_msg.body.is_empty());
        assert_eq!(cli_msg.attachments.len(), 2);
        assert_eq!(cli_msg.attachments[0].name, "cli-shot.png");
        assert_eq!(cli_msg.attachments[0].mime_type, "image/png");
        assert_eq!(cli_msg.attachments[1].name, "cli-run.log");
        assert_eq!(cli_msg.attachments[1].mime_type, "text/plain");
    }

    let _ = tx.send(true);
}

#[cfg(unix)]
#[tokio::test]
async fn live_agent_turn_receives_attached_files_block_without_mutating_stored_body() {
    use std::os::unix::fs::PermissionsExt;

    let (url, _state, tx, tmp) = spawn_test_server(RuntimeMode::Live)
        .await
        .expect("spawn live server");
    let client = reqwest::Client::new();

    let capture_path = tmp.path().join("captured_prompt.txt");
    let fake_cli = tmp.path().join("fake-claude.sh");
    let script = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\nprintf '%s\\n' \"$@\" > \"{}\"\nprintf '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"sess-attach-qa\"}}\\n'\nprintf '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Inspected attached image.\"}}]}}}}\\n'\nprintf '{{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"sess-attach-qa\",\"result\":\"Inspected attached image.\",\"usage\":{{\"input_tokens\":50,\"output_tokens\":10}}}}\\n'\n",
        capture_path.display()
    );
    std::fs::write(&fake_cli, script).expect("write fake cli");
    std::fs::set_permissions(&fake_cli, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let acc_resp = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Fake Claude QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: fake_cli.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-fake-qa-token".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create fake account");
    assert_eq!(acc_resp.status(), 200);

    let mission: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Live Attach".to_string(),
            goal: "Inspect screenshot".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("Orion".to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");
    let mid = mission.id.as_str().to_string();

    let uploaded: ChatAttachment = client
        .post(format!(
            "{url}/v1/missions/{mid}/workspace/upload?name=mockup.png"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Content-Type", "image/png")
        .body(vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4,
        ])
        .send()
        .await
        .expect("upload mockup")
        .json()
        .await
        .expect("upload json");

    let sent: ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Review this mockup".to_string(),
            attachments: vec![uploaded.rel_path.clone()],
        })
        .send()
        .await
        .expect("send chat")
        .json()
        .await
        .expect("sent json");
    assert_eq!(sent.body, "Review this mockup");

    let mut captured = String::new();
    for _ in 0..80 {
        if let Ok(text) = std::fs::read_to_string(&capture_path)
            && !text.is_empty()
        {
            captured = text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        captured.contains("[Attached files saved in $HELMROOM_SHARED_DIR"),
        "delivered prompt must include attached files header; got: {captured}"
    );
    assert!(
        captured.contains(&uploaded.abs_path),
        "delivered prompt must include absolute disk path; got: {captured}"
    );
    assert!(
        captured.contains("mockup.png (image/png, 12 B)"),
        "delivered prompt must include filename, mime, and formatted size; got: {captured}"
    );

    let history: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list chat")
        .json()
        .await
        .expect("history json");
    let stored = history
        .messages
        .iter()
        .find(|m| m.id == sent.id)
        .expect("stored message");
    assert_eq!(
        stored.body, "Review this mockup",
        "DB chat_messages.body must stay unmutated without prompt injection block"
    );
    assert_eq!(stored.attachments.len(), 1);

    let _ = tx.send(true);
}
