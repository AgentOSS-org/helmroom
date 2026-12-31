#![cfg(unix)]

mod common;

use std::fs;
use std::net::TcpListener as StdTcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::contract::{
    AdminInterjectRequest, AdminInterjectResponse, CreateAccountRequest, CreateMissionRequest,
    DestroyWorkerResponse, ListChatResponse, ListMissionsResponse, MintTokenRequest,
    MintTokenResponse, MissionDetailResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, ProvidersResponse,
    ReassignWorkerRequest, ReassignWorkerResponse, SendChatRequest, SpawnWorkerRequest,
    SpindownWorkerRequest, SpindownWorkerResponse, TopologyResponse, UpdateNodeProfileRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::state::WorkerState;
use helmroom_core::types::{ChatMessage, ChatRelation, Mission, Worker, WorkspaceId};
use helmroom_server::live_probe::{LiveProbeEndpoints, refresh_accounts_live_api_with_endpoints};
use helmroom_store::CaptainStore;
use serde_json::json;
use tokio::net::TcpListener;

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn write_executable(path: &Path, script: &str) -> Result<(), String> {
    fs::write(path, script).map_err(|e| e.to_string())?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

fn free_loopback_port() -> Result<u16, String> {
    static CLAIMED: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<u16>>> =
        std::sync::OnceLock::new();
    let set = CLAIMED.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeSet::new()));
    for _ in 0..64 {
        let listener = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        if set.lock().map_err(|e| e.to_string())?.insert(port) {
            return Ok(port);
        }
    }
    Err("could not claim unique loopback port".to_string())
}

async fn wait_for_health(client: &reqwest::Client, url: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(resp) = client.get(format!("{url}/healthz")).send().await
            && resp.status().is_success()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("timed out waiting for captaind at {url}"))
}

async fn wait_for_captain_reply(
    client: &reqwest::Client,
    url: &str,
    mission_id: &str,
    after_count: usize,
) -> Result<ListChatResponse, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let resp: ListChatResponse = client
            .get(format!("{url}/v1/chat?mission_id={mission_id}"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if resp.messages.len() > after_count
            && resp
                .messages
                .iter()
                .skip(after_count)
                .any(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        {
            return Ok(resp);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    Err(format!(
        "timed out waiting for captain reply after {after_count} messages in mission {mission_id}"
    ))
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_subprocess_harness_matrix_and_stale_session_self_heal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let claude_shim = shims_dir.join("fake-claude.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
if [ -n "${ANTHROPIC_API_KEY:-}" ]; then
  echo "host ANTHROPIC_API_KEY leaked" >&2
  exit 2
fi
if [ -n "${CLAUDECODE:-}" ] || [ -n "${CLAUDE_CODE_ENTRYPOINT:-}" ]; then
  echo "host CLAUDECODE leaked" >&2
  exit 2
fi
if [ "${CLAUDE_CODE_OAUTH_TOKEN:-}" != "sk-ant-oat01-qa-token-1234567890" ]; then
  echo "unexpected CLAUDE_CODE_OAUTH_TOKEN: ${CLAUDE_CODE_OAUTH_TOKEN:-unset}" >&2
  exit 2
fi
if [ -z "${CLAUDE_CONFIG_DIR:-}" ] || ! grep -q '"hasCompletedOnboarding":true' "$CLAUDE_CONFIG_DIR/.claude.json"; then
  echo "missing isolated CLAUDE_CONFIG_DIR/.claude.json" >&2
  exit 2
fi
resume_id=""
sys_prompt=""
saw_ddash=0
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --resume)
      resume_id="$2"
      shift 2
      ;;
    --append-system-prompt)
      sys_prompt="$2"
      shift 2
      ;;
    --)
      saw_ddash=1
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done
if [ "$saw_ddash" -ne 1 ]; then
  echo "claude args missing -- delimiter before prompt" >&2
  exit 2
fi
current_msg="$prompt"
case "$prompt" in
  *"<current_message>"*)
    current_msg="${prompt##*<current_message>}"
    ;;
esac
if [ -z "$resume_id" ]; then
  case "$sys_prompt" in
    *"Crewmate: An independent specialist AI sub-agent"*"helmroom crewmate spawn"*) ;;
    *)
      echo "fresh claude turn missing Captain/Crewmate definition or CLI command: $sys_prompt" >&2
      exit 2
      ;;
  esac
elif [ "$resume_id" = "sess-legacy-unbriefed" ]; then
  case "$current_msg" in
    *LEGACY_FIRST*)
      case "$sys_prompt" in
        *"Crewmate: An independent specialist AI sub-agent"*) ;;
        *)
          echo "unbriefed legacy resumed session must receive Captain briefing once: $sys_prompt" >&2
          exit 2
          ;;
      esac
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-legacy-unbriefed"}'
      printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Legacy session briefed cleanly"}]}}'
      printf '%s\n' '{"type":"result","is_error":false,"result":"Legacy session briefed cleanly","usage":{"input_tokens":60,"output_tokens":20}}'
      exit 0
      ;;
    *LEGACY_SECOND*)
      if [ -n "$sys_prompt" ]; then
        echo "already-briefed resumed session must not repeat --append-system-prompt" >&2
        exit 2
      fi
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-legacy-unbriefed"}'
      printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Legacy session second turn concise"}]}}'
      printf '%s\n' '{"type":"result","is_error":false,"result":"Legacy session second turn concise","usage":{"input_tokens":30,"output_tokens":15,"cache_read_input_tokens":400}}'
      exit 0
      ;;
  esac
else
  if [ -n "$sys_prompt" ]; then
    echo "resumed claude turn must not repeat --append-system-prompt" >&2
    exit 2
  fi
fi
case "$current_msg" in
  *FAIL_NO_SESSION*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-poison-never-save"}'
    printf '%s\n' '{"type":"result","is_error":true,"errors":["Model claude-sonnet-5-5 is not available on this plan"]}'
    exit 1
    ;;
esac
if [ "$resume_id" = "sess-stale-1" ]; then
  echo "[personal] claude (host user: qa)" >&2
  printf '%s\n' '{"type":"result","is_error":true,"errors":["No conversation found with session ID: sess-stale-1"]}'
  exit 1
fi
case "$current_msg" in
  *HEAL_ME*)
    case "$prompt" in
      *"<conversation_history>"*"Hello from isolated Claude"*) ;;
      *)
        echo "healed fresh claude turn missing conversation handoff: $prompt" >&2
        exit 2
        ;;
    esac
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-healed-2"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"captain usage --json"}}],"usage":{"input_tokens":40,"output_tokens":20,"cache_read_input_tokens":180}}}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Healed Claude reply after stale session reset"}],"usage":{"input_tokens":60,"output_tokens":30,"cache_read_input_tokens":220}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Healed Claude reply after stale session reset","usage":{"input_tokens":120,"output_tokens":45,"cache_read_input_tokens":480}}'
    exit 0
    ;;
esac
printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-stale-1"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Hello from isolated Claude"}]}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Hello from isolated Claude","usage":{"input_tokens":100,"output_tokens":30,"cache_read_input_tokens":300}}'
"#,
    )
    .expect("write claude shim");

    let codex_shim = shims_dir.join("fake-codex.sh");
    write_executable(
        &codex_shim,
        r#"#!/bin/sh
set -eu
if [ -n "${OPENAI_API_KEY:-}" ]; then
  echo "host OPENAI_API_KEY leaked" >&2
  exit 2
fi
if [ -z "${CODEX_HOME:-}" ] || [ ! -f "$CODEX_HOME/auth.json" ]; then
  echo "missing isolated CODEX_HOME/auth.json" >&2
  exit 2
fi
saw_skip=0
last_arg=""
for arg in "$@"; do
  if [ "$arg" = "--skip-git-repo-check" ]; then
    saw_skip=1
  fi
  last_arg="$arg"
done
if [ "$saw_skip" -ne 1 ]; then
  echo "codex missing --skip-git-repo-check" >&2
  exit 2
fi
case "$last_arg" in
  *"<helmroom_system>"*"helmroom crewmate spawn"*"<conversation_history>"*"Hello from isolated Claude"*) ;;
  *)
    echo "codex missing Captain system prompt or cross-provider handoff: $last_arg" >&2
    exit 2
    ;;
esac
printf '%s\n' '{"type":"thread.started","thread_id":"codex-thread-1"}'
printf '%s\n' '{"type":"item.started","item":{"id":"i0","type":"command_execution"}}'
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"Hello from isolated Codex"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":80,"output_tokens":25,"cached_input_tokens":320}}'
"#,
    )
    .expect("write codex shim");

    let agy_shim = shims_dir.join("fake-agy.sh");
    write_executable(
        &agy_shim,
        r#"#!/bin/sh
set -eu
if [ -n "${GEMINI_API_KEY:-}" ] || [ -n "${GOOGLE_API_KEY:-}" ]; then
  echo "host GEMINI/GOOGLE_API_KEY leaked" >&2
  exit 2
fi
if [ "${1:-}" = "login" ]; then
  exit 0
fi
if [ "${1:-}" = "models" ]; then
  printf '%s\n' 'gemini-4-neon' 'gemini-4-carbon' 'gemini-helium'
  exit 0
fi
if [ "${1:-}" = "usage" ]; then
  printf '%s\n' '{"quotas":[{"group":"Gemini","five_hour":{"remaining_percent":86,"reset_at":4070908800},"weekly":{"remaining_percent":91,"reset_at":4070995200}}]}'
  exit 0
fi
saw_fmt=0
saw_p=0
saw_skip=0
prev=""
prompt_val=""
for arg in "$@"; do
  if [ "$prev" = "--output-format" ] && [ "$arg" = "stream-json" ]; then
    saw_fmt=1
  fi
  if [ "$prev" = "-p" ]; then
    prompt_val="$arg"
  fi
  if [ "$arg" = "-p" ]; then
    saw_p=1
  fi
  if [ "$arg" = "--dangerously-skip-permissions" ]; then
    saw_skip=1
  fi
  prev="$arg"
done
if [ "$saw_fmt" -ne 1 ] || [ "$saw_p" -ne 1 ] || [ "$saw_skip" -ne 1 ]; then
  echo "agy args malformed: $*" >&2
  exit 2
fi
case "$prompt_val" in
  *"<helmroom_system>"*"helmroom crewmate spawn"*"<conversation_history>"*"Hello from isolated Codex"*) ;;
  *)
    echo "agy missing Captain system prompt or cross-provider handoff: $prompt_val" >&2
    exit 2
    ;;
esac
printf '%s\n' '{"event":"init","conversation_id":"agy-conv-1","init":{"cwd":"/tmp"}}'
printf '%s\n' '{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":0,"state":"ACTIVE","step_type":"tool","tool_name":"read_file"}}'
printf '%s\n' '{"event":"step_update","step_update":{"conversation_id":"agy-conv-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Hello from Antigravity Neon","usage":{"input_tokens":200,"output_tokens":35,"thinking_tokens":90,"cache_read_tokens":420}}}'
printf '%s\n' '{"event":"result","result":{"conversation_id":"agy-conv-1","status":"SUCCESS","response":"Hello from Antigravity Neon","usage":{"input_tokens":200,"output_tokens":35,"thinking_tokens":90,"cache_read_tokens":420}}}'
"#,
    )
    .expect("write agy shim");

    let opencode_shim = shims_dir.join("fake-opencode.sh");
    write_executable(
        &opencode_shim,
        r#"#!/bin/sh
set -eu
if [ "${OPENCODE_API_KEY:-}" = "oc-TOXIC-HOST-LEAK" ] || [ -z "${OPENCODE_API_KEY:-}" ]; then
  echo "host OPENCODE_API_KEY leaked or missing: ${OPENCODE_API_KEY:-unset}" >&2
  exit 2
fi
printf '%s\n' '{"type":"text","part":{"text":"Hello from isolated OpenCode"}}'
"#,
    )
    .expect("write opencode shim");

    let pi_shim = shims_dir.join("fake-pi.sh");
    write_executable(
        &pi_shim,
        r#"#!/bin/sh
set -eu
if [ "${OPENROUTER_API_KEY:-}" != "sk-or-v1-qa-seat-key" ]; then
  echo "unexpected OPENROUTER_API_KEY: ${OPENROUTER_API_KEY:-unset}" >&2
  exit 2
fi
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Hello from isolated Pi OpenRouter"}]}}'
"#,
    )
    .expect("write pi shim");

    let grok_shim = shims_dir.join("fake-grok.sh");
    write_executable(
        &grok_shim,
        r#"#!/bin/sh
set -eu
if [ "${1:-}" = "--version" ]; then
  echo "grok 2.0.21 [unified]"
  exit 0
fi
if [ "${1:-}" = "whoami" ]; then
  printf '%s\n' '{"status":"authenticated","isAuthenticated":true,"userInfo":{"email":"qa@x.ai","firstName":"QA"}}'
  exit 0
fi
if [ "${1:-}" = "usage" ]; then
  printf '%s\n' '{"status":"ok","plan":"Premium","period":"weekly","usedPercent":4.0,"resetsAt":"2026-12-27T15:42:20Z"}'
  exit 0
fi
printf '%s\n' '{"type":"system","subtype":"init","session_id":"grok-qa-sess-1","model":"grok-4.7"}'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"Hello from isolated Grok Build","session_id":"grok-qa-sess-1","usage":{"inputTokens":120,"outputTokens":18,"cacheReadTokens":60,"cacheWriteTokens":0,"reasoningTokens":5}}'
"#,
    )
    .expect("write grok shim");

    let codex_home = data_dir.join("profiles/codex/seat-qa");
    fs::create_dir_all(&codex_home).expect("mkdir codex home");
    fs::write(
        codex_home.join("auth.json"),
        json!({ "tokens": { "access_token": "codex-qa-access", "refresh_token": "codex-qa-refresh" } })
            .to_string(),
    )
    .expect("write codex auth.json");

    {
        let store = CaptainStore::open(data_dir.join("helmroom.db")).expect("open store");
        let op = Principal::operator(WorkspaceId::default_workspace(), "qa");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::Claude,
                    label: "QA Claude".to_string(),
                    auth_method: "setup_token".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                    secret_value: "sk-ant-oat01-qa-token-1234567890".to_string(),
                    is_default: true,
                },
            )
            .expect("seed claude account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::Codex,
                    label: "QA Codex".to_string(),
                    auth_method: "device_oauth".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: codex_home.display().to_string(),
                    env_var_name: "CODEX_HOME".to_string(),
                    secret_value: String::new(),
                    is_default: true,
                },
            )
            .expect("seed codex account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::Gemini,
                    label: "Antigravity".to_string(),
                    auth_method: "agy_cli".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: String::new(),
                    secret_value: String::new(),
                    is_default: true,
                },
            )
            .expect("seed gemini agy account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::Grok,
                    label: "QA Grok".to_string(),
                    auth_method: "grok_cli".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: "GROK_HOME".to_string(),
                    secret_value: String::new(),
                    is_default: true,
                },
            )
            .expect("seed grok account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::OpenCode,
                    label: "QA OpenCode".to_string(),
                    auth_method: "api_key".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: "OPENCODE_API_KEY".to_string(),
                    secret_value: "oc-qa-seat-key".to_string(),
                    is_default: true,
                },
            )
            .expect("seed opencode account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::OpenCodeGo,
                    label: "QA Go".to_string(),
                    auth_method: "workspace_key".to_string(),
                    workspace_ref: "wrk_qa_01".to_string(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: "OPENCODE_API_KEY".to_string(),
                    secret_value: "oc-go-qa-seat-key".to_string(),
                    is_default: true,
                },
            )
            .expect("seed opencode-go account");
        store
            .create_provider_account(
                &op,
                &CreateAccountRequest {
                    provider: ProviderPlan::OpenRouter,
                    label: "QA OpenRouter".to_string(),
                    auth_method: "api_key".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: String::new(),
                    env_var_name: "OPENROUTER_API_KEY".to_string(),
                    secret_value: "sk-or-v1-qa-seat-key".to_string(),
                    is_default: true,
                },
            )
            .expect("seed openrouter account");
    }

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let child = Command::new(env!("CARGO_BIN_EXE_helmroomd"))
        .args(["serve", "--listen", &listen, "--data-dir"])
        .arg(&data_dir)
        .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
        .env("CAPTAIN_CODEX_BIN", &codex_shim)
        .env("CAPTAIN_GEMINI_BIN", &agy_shim)
        .env("CAPTAIN_GROK_BIN", &grok_shim)
        .env("CAPTAIN_OPENCODE_BIN", &opencode_shim)
        .env("CAPTAIN_PI_BIN", &pi_shim)
        .env("ANTHROPIC_API_KEY", "sk-ant-api03-TOXIC-HOST-LEAK")
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_ENTRYPOINT", "cli")
        .env("OPENAI_API_KEY", "sk-TOXIC-HOST-LEAK")
        .env("GEMINI_API_KEY", "AIzaTOXICHOSTLEAK")
        .env("GOOGLE_API_KEY", "AIzaTOXICHOSTLEAK")
        .env("OPENCODE_API_KEY", "oc-TOXIC-HOST-LEAK")
        .env("OPENROUTER_API_KEY", "sk-or-TOXIC-HOST-LEAK")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind serve");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::new();
    wait_for_health(&client, &url)
        .await
        .expect("captaind health");

    let provs: ProvidersResponse = client
        .get(format!("{url}/v1/providers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list providers")
        .json()
        .await
        .expect("providers json");
    assert_eq!(provs.mode, "live");
    assert!(
        provs.providers.iter().all(|p| p.available),
        "all 7 providers must resolve via CAPTAIN_*_BIN shims"
    );

    let second_gemini = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Gemini,
            label: "Second Agy".to_string(),
            auth_method: "agy_cli".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: String::new(),
            secret_value: String::new(),
            is_default: false,
        })
        .send()
        .await
        .expect("reject second gemini account");
    assert_eq!(
        second_gemini.status(),
        409,
        "single-account Antigravity CLI must reject a second Gemini seat"
    );

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create captain")
        .json()
        .await
        .expect("captain json");
    let mid = captain.id.as_str().to_string();

    let init_chat: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("init chat")
        .json()
        .await
        .expect("init chat json");
    let mut prev_count = init_chat.messages.len();

    let send_fail = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "FAIL_NO_SESSION".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send fail msg");
    assert_eq!(send_fail.status(), 200);
    let chat1 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("chat 1");
    prev_count = chat1.messages.len();
    let last1 = &chat1.messages.last().expect("reply 1").body;
    assert!(
        last1.contains("Model claude-sonnet-5-5 is not available on this plan"),
        "real Claude error must be surfaced, got: {last1}"
    );
    let detail1: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission 1")
        .json()
        .await
        .expect("detail 1");
    assert_eq!(
        detail1.mission.captain_session_id, None,
        "failed Claude turn must NEVER persist a poisoned session id"
    );

    let send_ok = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Hey".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send ok msg");
    assert_eq!(send_ok.status(), 200);
    let chat2 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("chat 2");
    prev_count = chat2.messages.len();
    assert_eq!(
        chat2.messages.last().expect("reply 2").body,
        "Hello from isolated Claude"
    );
    let detail2: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission 2")
        .json()
        .await
        .expect("detail 2");
    assert_eq!(
        detail2.mission.captain_session_id.as_deref(),
        Some("sess-stale-1")
    );

    let send_heal = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "HEAL_ME".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send heal msg");
    assert_eq!(send_heal.status(), 200);
    let chat3 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("chat 3");
    prev_count = chat3.messages.len();
    assert_eq!(
        chat3.messages.last().expect("reply 3").body,
        "Healed Claude reply after stale session reset",
        "stale --resume session must auto-clear and retry fresh transparently"
    );
    let detail3: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission 3")
        .json()
        .await
        .expect("detail 3");
    assert_eq!(
        detail3.mission.captain_session_id.as_deref(),
        Some("sess-healed-2")
    );
    let run_state3 = detail3
        .captain_run_state
        .as_ref()
        .expect("captain_run_state present");
    assert_eq!(run_state3.phase, "idle");
    assert!(run_state3.session_active);
    assert!(
        detail3.mission.usage.cache_read_tokens >= 780,
        "expected accumulated cache_read_tokens across turns, got {}",
        detail3.mission.usage.cache_read_tokens
    );
    assert_eq!(
        detail3.mission.usage.context_tokens, 310,
        "context_tokens must reflect the final single-step API call footprint (60 + 220 + 30), not multi-step or lifetime totals"
    );

    let provider_cases = [
        (
            ProviderPlan::Codex,
            "gpt-5.4",
            "Hi Codex",
            "Hello from isolated Codex",
        ),
        (
            ProviderPlan::Gemini,
            "gemini-4-neon",
            "Hi Gemini",
            "Hello from Antigravity Neon",
        ),
        (
            ProviderPlan::OpenCode,
            "anthropic/claude-sonnet-4-6",
            "Hi OpenCode",
            "Hello from isolated OpenCode",
        ),
        (
            ProviderPlan::OpenCodeGo,
            "opencode-go/balanced",
            "Hi OpenCode Go",
            "Hello from isolated OpenCode",
        ),
        (
            ProviderPlan::OpenRouter,
            "anthropic/claude-sonnet-4-6",
            "Hi OpenRouter",
            "Hello from isolated Pi OpenRouter",
        ),
    ];

    for (prov, model, prompt, expected_reply) in provider_cases {
        let patched: Mission = client
            .patch(format!("{url}/v1/missions/{mid}/profile"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&UpdateNodeProfileRequest {
                provider: prov,
                model: model.to_string(),
                reasoning_effort: ReasoningEffort::Medium,
                account_id: None,
            })
            .send()
            .await
            .expect("patch profile")
            .json()
            .await
            .expect("patched mission json");
        assert_eq!(
            patched.captain_session_id, None,
            "switching provider to {prov:?} must clear stale session id"
        );
        assert_eq!(
            patched.usage.context_tokens, 0,
            "switching provider to {prov:?} must reset active context_tokens"
        );
        assert_eq!(
            patched.usage.input_tokens, 0,
            "switching provider to {prov:?} must reset session input_tokens"
        );
        assert_eq!(
            patched.usage.cache_read_tokens, 0,
            "switching provider to {prov:?} must reset session cache_read_tokens"
        );
        let pre_detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{mid}"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("pre switch detail")
            .json()
            .await
            .expect("pre switch detail json");
        let pre_state = pre_detail
            .captain_run_state
            .as_ref()
            .expect("pre switch run state");
        assert_eq!(pre_state.provider, prov);
        assert!(
            !pre_state.session_active,
            "provider switch must expose handoff-ready session_active=false state"
        );

        let sent = client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: prompt.to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send provider msg");
        assert_eq!(sent.status(), 200);
        let chat = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
            .await
            .expect("provider chat");
        prev_count = chat.messages.len();
        assert_eq!(
            chat.messages.last().expect("provider reply").body,
            expected_reply,
            "unexpected reply from provider {prov:?}"
        );
    }

    let legacy_captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("Legacy".to_string()),
            captain_avatar: Some("atlas".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create legacy captain")
        .json()
        .await
        .expect("legacy captain json");
    let legacy_mid = legacy_captain.id.as_str().to_string();
    {
        let direct_store = CaptainStore::open(data_dir.join("helmroom.db")).expect("open db");
        direct_store
            .set_captain_session(
                &WorkspaceId::default_workspace(),
                &legacy_captain.id,
                "sess-legacy-unbriefed",
            )
            .expect("seed pre-upgrade session id with briefing_version=0");
    }
    let leg_init: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={legacy_mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("legacy init chat")
        .json()
        .await
        .expect("legacy init chat json");
    let leg_count = leg_init.messages.len();
    let leg_send1 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: legacy_captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "LEGACY_FIRST".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send legacy first");
    assert_eq!(leg_send1.status(), 200);
    let leg_chat1 = wait_for_captain_reply(&client, &url, &legacy_mid, leg_count + 1)
        .await
        .expect("legacy reply 1");
    assert_eq!(
        leg_chat1.messages.last().expect("leg1").body,
        "Legacy session briefed cleanly"
    );
    let leg_send2 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: legacy_captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "LEGACY_SECOND".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send legacy second");
    assert_eq!(leg_send2.status(), 200);
    let leg_chat2 =
        wait_for_captain_reply(&client, &url, &legacy_mid, leg_chat1.messages.len() + 1)
            .await
            .expect("legacy reply 2");
    assert_eq!(
        leg_chat2.messages.last().expect("leg2").body,
        "Legacy session second turn concise"
    );

    let missions_list: ListMissionsResponse = client
        .get(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list missions")
        .json()
        .await
        .expect("list missions json");
    assert!(
        missions_list.run_states.contains_key(&mid)
            && missions_list.run_states.contains_key(&legacy_mid),
        "GET /v1/missions must return live run_states for every Captain"
    );
}

#[derive(Default)]
struct MockQuotaState {
    codex_usage_calls: AtomicUsize,
    codex_refresh_calls: AtomicUsize,
}

async fn mock_anthropic_usage() -> StatusCode {
    StatusCode::FORBIDDEN
}

async fn mock_anthropic_messages(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers.get("authorization").and_then(|v| v.to_str().ok()),
        Some("Bearer sk-ant-oat01-mock-claude-token")
    );
    let mut resp = (StatusCode::OK, Json(json!({ "id": "msg_1" }))).into_response();
    let h = resp.headers_mut();
    h.insert(
        "anthropic-ratelimit-unified-5h-utilization",
        HeaderValue::from_static("0.25"),
    );
    h.insert(
        "anthropic-ratelimit-unified-5h-reset",
        HeaderValue::from_static("4070908800"),
    );
    h.insert(
        "anthropic-ratelimit-unified-7d-utilization",
        HeaderValue::from_static("0.17"),
    );
    h.insert(
        "anthropic-ratelimit-unified-7d-reset",
        HeaderValue::from_static("4070995200"),
    );
    resp
}

async fn mock_codex_usage(
    State(st): State<Arc<MockQuotaState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let call = st.codex_usage_calls.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if call == 0 {
        assert_eq!(auth, "Bearer codex-expired-access");
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "expired" })),
        )
            .into_response();
    }
    assert_eq!(auth, "Bearer codex-refreshed-access");
    (
        StatusCode::OK,
        Json(json!({
            "rate_limit": {
                "primary_window": { "used_percent": 20.0, "reset_at": 4070908800i64 },
                "secondary_window": { "used_percent": 12.0, "reset_at": 4070995200i64 }
            }
        })),
    )
        .into_response()
}

async fn mock_codex_token(
    State(st): State<Arc<MockQuotaState>>,
    body: String,
) -> impl IntoResponse {
    assert!(body.contains("grant_type=refresh_token"));
    assert!(body.contains("refresh_token=codex-initial-refresh"));
    st.codex_refresh_calls.fetch_add(1, Ordering::SeqCst);
    Json(json!({
        "access_token": "codex-refreshed-access",
        "refresh_token": "codex-refreshed-refresh",
        "expires_in": 3600
    }))
}

async fn mock_opencode_models() -> impl IntoResponse {
    Json(json!({
        "data": [
            { "id": "anthropic/claude-sonnet-4-6" },
            { "id": "openai/gpt-5.4" },
            { "id": "deepseek/deepseek-r1" }
        ]
    }))
}

async fn mock_opencode_go_usage() -> impl IntoResponse {
    Json(json!({
        "usage": {
            "rolling": {
                "status": "ok",
                "percent": 18.0,
                "usageDollars": 2.16,
                "limitDollars": 12.0,
                "resetInSec": 7200
            },
            "weekly": {
                "status": "ok",
                "percent": 32.0,
                "usageDollars": 9.60,
                "limitDollars": 30.0,
                "resetInSec": 259200
            },
            "monthly": {
                "status": "ok",
                "percent": 25.0,
                "usageDollars": 15.0,
                "limitDollars": 60.0,
                "resetInSec": 1209600
            }
        }
    }))
}

async fn mock_openrouter_key() -> impl IntoResponse {
    Json(json!({
        "data": {
            "limit": 50.0,
            "limit_remaining": 22.5,
            "usage": 27.5
        }
    }))
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_quota_probes_and_token_refresh_wire_protocol() {
    let mock_state = Arc::new(MockQuotaState::default());
    let app = Router::new()
        .route("/anthropic/api/oauth/usage", get(mock_anthropic_usage))
        .route("/anthropic/v1/messages", post(mock_anthropic_messages))
        .route("/codex/wham/usage", get(mock_codex_usage))
        .route("/codex/oauth/token", post(mock_codex_token))
        .route("/opencode/v1/models", get(mock_opencode_models))
        .route("/opencode-go/v1/models", get(mock_opencode_models))
        .route("/opencode-go/v1/usage", get(mock_opencode_go_usage))
        .route("/openrouter/api/v1/key", get(mock_openrouter_key))
        .with_state(Arc::clone(&mock_state));

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock quota server");
    let addr = listener.local_addr().expect("mock addr");
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "qa");

    let codex_dir = tmp.path().join("profiles/codex/seat-1");
    fs::create_dir_all(&codex_dir).expect("mkdir codex");
    fs::write(
        codex_dir.join("auth.json"),
        json!({
            "tokens": {
                "access_token": "codex-expired-access",
                "refresh_token": "codex-initial-refresh",
                "account_id": "acct-qa-1"
            }
        })
        .to_string(),
    )
    .expect("write codex auth");

    let agy_usage_shim = tmp.path().join("fake-agy-usage.sh");
    write_executable(
        &agy_usage_shim,
        r#"#!/bin/sh
set -eu
if [ "${1:-}" = "usage" ]; then
  echo "Usage of agy:" >&2
  exit 1
fi
if [ "${1:-}" = "-p" ] && [ "${2:-}" = "/usage" ]; then
  printf '%s\n' '{"conversation_id":"","status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini Neon, Gemini Carbon","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.8977,"reset_time":"2026-12-26T21:51:21Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.976,"reset_time":"2026-12-21T17:37:35Z"}]},{"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},{"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}'
  exit 0
fi
exit 1
"#,
    )
    .expect("write agy usage shim");

    let grok_usage_shim = tmp.path().join("fake-grok-usage.sh");
    write_executable(
        &grok_usage_shim,
        r#"#!/bin/sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  printf '%s\n' '{"status":"ok","plan":"Premium","period":"weekly","usedPercent":0.021668472372697724,"resetsAt":"2026-12-27T15:42:20Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":null}'
  exit 0
fi
exit 1
"#,
    )
    .expect("write grok usage shim");

    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Claude,
                label: "Claude Max".to_string(),
                auth_method: "setup_token".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                secret_value: "sk-ant-oat01-mock-claude-token".to_string(),
                is_default: true,
            },
        )
        .expect("add claude");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Codex,
                label: "Codex Plus".to_string(),
                auth_method: "device_oauth".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: codex_dir.display().to_string(),
                env_var_name: "CODEX_HOME".to_string(),
                secret_value: String::new(),
                is_default: true,
            },
        )
        .expect("add codex");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Gemini,
                label: "Antigravity".to_string(),
                auth_method: "agy_cli".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: String::new(),
                secret_value: String::new(),
                is_default: true,
            },
        )
        .expect("add gemini");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Grok,
                label: "Grok Build".to_string(),
                auth_method: "grok_cli".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "GROK_HOME".to_string(),
                secret_value: String::new(),
                is_default: true,
            },
        )
        .expect("add grok");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::OpenCode,
                label: "OpenCode Plan".to_string(),
                auth_method: "api_key".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "OPENCODE_API_KEY".to_string(),
                secret_value: "oc-mock-key".to_string(),
                is_default: true,
            },
        )
        .expect("add opencode");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::OpenCodeGo,
                label: "Go Workspace".to_string(),
                auth_method: "workspace_key".to_string(),
                workspace_ref: "wrk_mock_1".to_string(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "OPENCODE_API_KEY".to_string(),
                secret_value: "oc-go-mock-key".to_string(),
                is_default: true,
            },
        )
        .expect("add opencode-go");
    store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::OpenRouter,
                label: "OpenRouter".to_string(),
                auth_method: "api_key".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "OPENROUTER_API_KEY".to_string(),
                secret_value: "sk-or-v1-mock-key".to_string(),
                is_default: true,
            },
        )
        .expect("add openrouter");

    let endpoints = LiveProbeEndpoints {
        anthropic_usage_url: format!("{base}/anthropic/api/oauth/usage"),
        anthropic_messages_url: format!("{base}/anthropic/v1/messages"),
        codex_usage_url: format!("{base}/codex/wham/usage"),
        codex_token_url: format!("{base}/codex/oauth/token"),
        agy_binary_override: Some(agy_usage_shim),
        grok_binary_override: Some(grok_usage_shim),
        opencode_models_url: format!("{base}/opencode/v1/models"),
        opencode_go_models_url: format!("{base}/opencode-go/v1/models"),
        opencode_go_usage_url: format!("{base}/opencode-go/v1/usage"),
        openrouter_key_url: format!("{base}/openrouter/api/v1/key"),
        openrouter_auth_key_url: format!("{base}/openrouter/api/v1/auth/key"),
        openrouter_credits_url: format!("{base}/openrouter/api/v1/credits"),
    };

    refresh_accounts_live_api_with_endpoints(&store, &ws, &endpoints).await;

    let accounts = store
        .list_provider_accounts(&ws, None)
        .expect("list probed accounts");

    let claude = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::Claude)
        .expect("claude");
    assert_eq!(claude.five_hour_left_pct, Some(75));
    assert_eq!(claude.weekly_left_pct, Some(83));
    assert_eq!(claude.status_note, "Live Claude usage refreshed");

    let codex = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::Codex)
        .expect("codex");
    assert_eq!(mock_state.codex_refresh_calls.load(Ordering::SeqCst), 1);
    assert_eq!(codex.five_hour_left_pct, Some(80));
    assert_eq!(codex.weekly_left_pct, Some(88));
    assert_eq!(codex.status_note, "Live Codex usage refreshed");
    let updated_codex_auth =
        fs::read_to_string(codex_dir.join("auth.json")).expect("read refreshed codex auth");
    assert!(
        updated_codex_auth.contains("codex-refreshed-access"),
        "refreshed Codex access token must be persisted to auth.json"
    );

    let gemini = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::Gemini)
        .expect("gemini");
    assert_eq!(gemini.five_hour_left_pct, Some(98));
    assert_eq!(gemini.weekly_left_pct, Some(90));
    assert_eq!(gemini.status_note, "Live Antigravity (agy) quota refreshed");
    assert_eq!(gemini.usage_buckets.len(), 4);
    assert_eq!(gemini.usage_buckets[0].label, "Gemini · 5-hour");
    assert_eq!(gemini.usage_buckets[0].left_pct, Some(98));
    assert_eq!(gemini.usage_buckets[1].label, "Gemini · Weekly");
    assert_eq!(gemini.usage_buckets[1].left_pct, Some(90));
    assert_eq!(gemini.usage_buckets[2].label, "Claude & GPT · 5-hour");
    assert_eq!(gemini.usage_buckets[2].left_pct, Some(100));
    assert!(
        gemini.usage_buckets[2].resets_at.is_empty(),
        "1970 epoch reset_time must be omitted, got {:?}",
        gemini.usage_buckets[2].resets_at
    );

    let grok = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::Grok)
        .expect("grok");
    assert_eq!(grok.weekly_left_pct, Some(100));
    assert_eq!(grok.status_note, "Live Grok Build quota refreshed");
    assert_eq!(grok.usage_buckets.len(), 1);
    assert_eq!(grok.usage_buckets[0].id, "grok-weekly");
    assert_eq!(grok.usage_buckets[0].label, "7-day weekly");
    assert_eq!(grok.usage_buckets[0].left_pct, Some(100));
    assert_eq!(
        grok.usage_buckets[0].detail,
        "Premium · Pay-as-you-go unlimited"
    );
    assert!(!grok.usage_buckets[0].resets_at.is_empty());

    let opencode = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::OpenCode)
        .expect("opencode");
    assert!(opencode.status_note.contains("verified (3 models)"));
    assert_eq!(opencode.usage_buckets.len(), 1);
    assert_eq!(opencode.usage_buckets[0].label, "Console credits");

    let opencode_go = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::OpenCodeGo)
        .expect("opencode-go");
    assert!(
        opencode_go
            .status_note
            .contains("usage refreshed (3 models)")
    );
    assert_eq!(opencode_go.usage_buckets.len(), 3);
    assert_eq!(opencode_go.usage_buckets[0].label, "5-hour rolling");
    assert_eq!(opencode_go.usage_buckets[0].left_pct, Some(82));
    assert_eq!(opencode_go.usage_buckets[1].label, "Weekly");
    assert_eq!(opencode_go.usage_buckets[1].left_pct, Some(68));
    assert_eq!(opencode_go.usage_buckets[2].label, "Monthly");
    assert_eq!(opencode_go.usage_buckets[2].left_pct, Some(75));

    let openrouter = accounts
        .iter()
        .find(|a| a.provider == ProviderPlan::OpenRouter)
        .expect("openrouter");
    assert_eq!(openrouter.credit_balance_micros, Some(22_500_000));
    assert_eq!(openrouter.weekly_left_pct, Some(45));
    assert_eq!(openrouter.usage_buckets.len(), 1);
    assert_eq!(openrouter.usage_buckets[0].label, "Prepaid credits");
}

#[test]
fn missing_provider_binary_error_includes_install_hint() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db")).expect("open store"));
    let sup = helmroom_server::Supervisor::new(
        store,
        helmroom_server::RuntimeMode::Live,
        "http://127.0.0.1:7710".to_string(),
    );
    let statuses = sup.probe_providers();
    assert_eq!(statuses.len(), 7);
    for s in statuses {
        if !s.available {
            assert!(
                s.detail.contains(s.plan.install_hint()),
                "missing provider {} detail must include install hint: {}",
                s.display_name,
                s.detail
            );
        }
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_compact_and_clear_context_checkpoints_and_handoff_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let claude_shim = shims_dir.join("fake-claude-compact.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
resume_id=""
sys_prompt=""
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --resume)
      resume_id="$2"
      shift 2
      ;;
    --append-system-prompt)
      sys_prompt="$2"
      shift 2
      ;;
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

case "$prompt" in
  *"Compact our conversation so far into a concise handoff summary"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-c-1"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"- Secret token alpha-42 agreed\n- Next: verify billing edge cases"}],"usage":{"input_tokens":50,"output_tokens":20,"cache_read_input_tokens":200}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"- Secret token alpha-42 agreed\n- Next: verify billing edge cases","usage":{"input_tokens":50,"output_tokens":20,"cache_read_input_tokens":200}}'
    exit 0
    ;;
  *"AFTER_COMPACT"*)
    if [ -n "$resume_id" ]; then
      echo "post-compact turn must start a fresh session, got resume=$resume_id" >&2
      exit 2
    fi
    case "$prompt" in
      *"<compacted_context>"*"Secret token alpha-42 agreed"*) ;;
      *)
        echo "post-compact prompt missing <compacted_context>: $prompt" >&2
        exit 2
        ;;
    esac
    case "$prompt" in
      *"PRE_COMPACT_NOISE"*)
        echo "post-compact prompt leaked raw pre-compaction chatter: $prompt" >&2
        exit 2
        ;;
    esac
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-c-2"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Resumed cleanly from compacted summary"}],"usage":{"input_tokens":90,"output_tokens":25,"cache_read_input_tokens":0}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Resumed cleanly from compacted summary","usage":{"input_tokens":90,"output_tokens":25}}'
    exit 0
    ;;
  *"FRESH_SLATE"*)
    if [ -n "$resume_id" ]; then
      echo "post-clear turn must start a fresh session, got resume=$resume_id" >&2
      exit 2
    fi
    case "$prompt" in
      *"<conversation_history>"*|*"<compacted_context>"*|*"alpha-42"*)
        echo "post-clear prompt leaked prior history: $prompt" >&2
        exit 2
        ;;
    esac
    case "$sys_prompt" in
      *"Crewmate: An independent specialist AI sub-agent"*) ;;
      *)
        echo "post-clear turn missing fresh Captain briefing" >&2
        exit 2
        ;;
    esac
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-c-3"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Clean slate acknowledged"}],"usage":{"input_tokens":45,"output_tokens":15}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Clean slate acknowledged","usage":{"input_tokens":45,"output_tokens":15}}'
    exit 0
    ;;
esac

printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-c-1"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Noted initial turn"}],"usage":{"input_tokens":200,"output_tokens":40,"cache_read_input_tokens":600}}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Noted initial turn","usage":{"input_tokens":200,"output_tokens":40,"cache_read_input_tokens":600}}'
"#,
    )
    .expect("write compact shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let add_acc = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Compact QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-compact-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create account");
    assert_eq!(add_acc.status(), 200);

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("Compactor".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");
    let mid = captain.id.as_str().to_string();

    let send1 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "PRE_COMPACT_NOISE remember alpha-42".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send1");
    assert_eq!(send1.status(), 200);
    let chat1 = wait_for_captain_reply(&client, &url, &mid, 1)
        .await
        .expect("reply1");
    assert_eq!(
        chat1.messages.last().expect("msg1").body,
        "Noted initial turn"
    );

    let before_compact: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail before compact")
        .json()
        .await
        .expect("detail json");
    assert_eq!(before_compact.mission.usage.context_tokens, 840);

    let compact_resp = client
        .post(format!("{url}/v1/missions/{mid}/compact"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("compact request");
    assert_eq!(compact_resp.status(), 200);
    let compacted_msg: ChatMessage = compact_resp.json().await.expect("compact json");
    assert_eq!(compacted_msg.relation, ChatRelation::ContextCheckpoint);
    assert_eq!(compacted_msg.sender_name, "Context compacted");
    assert!(compacted_msg.body.contains("Secret token alpha-42 agreed"));

    let after_compact: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail after compact")
        .json()
        .await
        .expect("after compact json");
    assert_eq!(after_compact.mission.captain_session_id, None);
    assert!(
        after_compact.mission.usage.context_tokens > 0
            && after_compact.mission.usage.context_tokens
                < before_compact.mission.usage.context_tokens,
        "compacted context_tokens ({}) must shrink below pre-compaction footprint ({})",
        after_compact.mission.usage.context_tokens,
        before_compact.mission.usage.context_tokens
    );
    assert_eq!(after_compact.mission.usage.input_tokens, 0);
    assert_eq!(after_compact.mission.usage.cache_read_tokens, 0);

    let send2 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "AFTER_COMPACT what is next?".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send2");
    assert_eq!(send2.status(), 200);
    let chat2 = wait_for_captain_reply(&client, &url, &mid, chat1.messages.len() + 2)
        .await
        .expect("reply2");
    assert_eq!(
        chat2.messages.last().expect("msg2").body,
        "Resumed cleanly from compacted summary"
    );

    let clear_resp = client
        .post(format!("{url}/v1/missions/{mid}/clear-context"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("clear request");
    assert_eq!(clear_resp.status(), 200);
    let cleared_msg: ChatMessage = clear_resp.json().await.expect("clear json");
    assert_eq!(cleared_msg.relation, ChatRelation::ContextCheckpoint);
    assert_eq!(cleared_msg.sender_name, "Context cleared");

    let after_clear: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail after clear")
        .json()
        .await
        .expect("after clear json");
    assert_eq!(after_clear.mission.captain_session_id, None);
    assert_eq!(after_clear.mission.usage.context_tokens, 0);
    assert_eq!(after_clear.mission.usage.input_tokens, 0);

    let send3 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "FRESH_SLATE hello".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send3");
    assert_eq!(send3.status(), 200);
    let chat3 = wait_for_captain_reply(&client, &url, &mid, chat2.messages.len() + 2)
        .await
        .expect("reply3");
    assert_eq!(
        chat3.messages.last().expect("msg3").body,
        "Clean slate acknowledged"
    );

    let spawned: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            name: Some("Lookout".to_string()),
            avatar: Some("scout".to_string()),
            title: "Check context reset".to_string(),
            role: None,
            prompt: "Review workspace".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn crewmate")
        .json()
        .await
        .expect("crewmate json");
    let worker_clear = client
        .post(format!(
            "{url}/v1/workers/{}/clear-context",
            spawned.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("clear crewmate context");
    assert_eq!(worker_clear.status(), 200);
    let wc_msg: ChatMessage = worker_clear.json().await.expect("crewmate clear json");
    assert_eq!(wc_msg.relation, ChatRelation::ContextCheckpoint);
    assert_eq!(wc_msg.sender_name, "Context cleared");
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_captain_cli_in_agent_path_spawns_lists_and_chats_with_crewmates() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let claude_shim = shims_dir.join("fake-claude-coord.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

if [ -n "${HELMROOM_CREWMATE_ID:-}" ]; then
  case "$prompt" in
    *"[Message from George]:"*)
      helmroom chat send --mission "$HELMROOM_MISSION_ID" --from-crewmate "$HELMROOM_CREWMATE_ID" "Loud and clear Captain George!" --json >/dev/null
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-crew-reply-2"}'
      printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Private turn log: replied to George, standing by."}],"usage":{"input_tokens":40,"output_tokens":15}}}'
      printf '%s\n' '{"type":"result","is_error":false,"result":"Private turn log: replied to George, standing by.","usage":{"input_tokens":40,"output_tokens":15}}'
      exit 0
      ;;
    *"[Message from Quill]:"*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-crew-silent"}'
      printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"No response requested."}],"usage":{"input_tokens":22,"output_tokens":6}}}'
      printf '%s\n' '{"type":"result","is_error":false,"result":"No response requested.","usage":{"input_tokens":22,"output_tokens":6}}'
      exit 0
      ;;
  esac
  printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-crew-1"}'
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Crewmate internal startup monologue"}],"usage":{"input_tokens":30,"output_tokens":10}}}'
  printf '%s\n' '{"type":"result","is_error":false,"result":"Crewmate internal startup monologue","usage":{"input_tokens":30,"output_tokens":10}}'
  exit 0
fi

command -v helmroom >/dev/null 2>&1 || { echo "helmroom missing from PATH=$PATH" >&2; exit 127; }
case "$prompt" in
  *"[Crewmate fleet update]"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-george-digest"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Consolidated crewmate update: Scout reported loud and clear!"}],"usage":{"input_tokens":50,"output_tokens":18}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Consolidated crewmate update: Scout reported loud and clear!","usage":{"input_tokens":50,"output_tokens":18}}'
    exit 0
    ;;
esac
spawn1_json="$(helmroom crewmate spawn --mission "$HELMROOM_MISSION_ID" --name "Scout" --title "Depth 1 check" --prompt "Report in" --json)"
w1_id="$(printf '%s\n' "$spawn1_json" | sed -n 's/.*"id":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
if [ -z "$w1_id" ]; then
  echo "failed parsing w1_id from: $spawn1_json" >&2
  exit 2
fi
spawn2_json="$(helmroom crewmate spawn --mission "$HELMROOM_MISSION_ID" --parent "$w1_id" --name "Cipher" --title "Depth 2 check" --prompt "Verify nesting" --json)"
w2_id="$(printf '%s\n' "$spawn2_json" | sed -n 's/.*"id":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
if [ -z "$w2_id" ]; then
  echo "failed parsing w2_id from: $spawn2_json" >&2
  exit 2
fi
list_json="$(helmroom crewmate list --mission "$HELMROOM_MISSION_ID" --json)"
case "$list_json" in
  *"$w1_id"*"$w2_id"*) ;;
  *)
    echo "crewmate list missing nested crewmates: $list_json" >&2
    exit 2
    ;;
esac
helmroom chat send --mission "$HELMROOM_MISSION_ID" --crewmate "$w1_id" "Ping from George" --json >/dev/null
printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-george-1"}'
printf '%s\n' "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Spawned $w1_id and $w2_id and messaged Scout\"}],\"usage\":{\"input_tokens\":80,\"output_tokens\":25}}}"
printf '%s\n' "{\"type\":\"result\",\"is_error\":false,\"result\":\"Spawned $w1_id and $w2_id and messaged Scout\",\"usage\":{\"input_tokens\":80,\"output_tokens\":25}}"
"#,
    )
    .expect("write coord shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");
    let cli_bin = std::path::Path::new(daemon_bin)
        .parent()
        .expect("daemon parent")
        .join("helmroom");
    assert!(
        cli_bin.is_file(),
        "helmroom CLI binary must exist next to helmroomd in test target dir"
    );

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("HELMROOM_CLAUDE_BIN", &claude_shim)
        .env("HELMROOM_BIN", &cli_bin)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let add_acc = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Claude Only".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-coord-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create claude account");
    assert_eq!(add_acc.status(), 200);

    let george: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create george")
        .json()
        .await
        .expect("george json");
    let mid = george.id.as_str().to_string();

    let send = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: george.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Spawn a crewmate and chat with it".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send to george");
    assert_eq!(send.status(), 200);

    let greeting_count = 1;
    let george_chat = wait_for_captain_reply(&client, &url, &mid, greeting_count)
        .await
        .expect("george reply");
    // A fast Scout can trigger a follow-up digest within the same poll.
    // Check George's original reply to the human before that digest.
    let first_body = &george_chat
        .messages
        .iter()
        .skip(greeting_count)
        .find(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .expect("george agent_reply")
        .body;
    assert!(
        first_body.contains("Spawned") && first_body.contains("messaged Scout"),
        "expected George to run captain CLI from augmented PATH, got: {first_body}"
    );

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(
        detail.workers.len(),
        2,
        "must contain depth-1 Scout and depth-2 Cipher"
    );
    let scout = detail
        .workers
        .iter()
        .find(|w| w.name == "Scout")
        .expect("scout");
    let cipher = detail
        .workers
        .iter()
        .find(|w| w.name == "Cipher")
        .expect("cipher");
    assert_eq!(scout.depth, 1);
    assert_eq!(scout.provider, ProviderPlan::Claude);
    assert_eq!(cipher.depth, 2);
    assert_eq!(cipher.parent_worker_id.as_ref(), Some(&scout.id));

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_crew_reply = false;
    while Instant::now() < deadline {
        let scout_chat: ListChatResponse = client
            .get(format!(
                "{url}/v1/chat?mission_id={mid}&worker_id={}",
                scout.id.as_str()
            ))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("scout chat")
            .json()
            .await
            .expect("scout chat json");
        if scout_chat
            .messages
            .iter()
            .any(|m| m.body.contains("Loud and clear Captain George!"))
        {
            saw_crew_reply = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_crew_reply,
        "captain chat send --crewmate must wake the target crewmate to respond"
    );

    let scout_chat_final: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={mid}&worker_id={}",
            scout.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("scout final chat")
        .json()
        .await
        .expect("scout final chat json");
    let reply_to_george = scout_chat_final
        .messages
        .iter()
        .find(|m| m.body.contains("Loud and clear Captain George!"))
        .expect("scout reply to George recorded");
    assert_eq!(
        reply_to_george.relation,
        ChatRelation::ParentChild,
        "agent-triggered crewmate reply must be routed as ParentChild (not Human AgentReply)"
    );
    assert_eq!(
        reply_to_george.recipient_name, "George",
        "outbound crewmate reply must carry recipient_name for Go-to-convo routing"
    );
    assert!(
        !scout_chat_final
            .messages
            .iter()
            .any(|m| m.relation == ChatRelation::AgentReply),
        "Captain-spawned crewmate with no human chat must not leak AgentReply bubbles into human 1-on-1 thread"
    );
    assert!(
        !scout_chat_final.messages.iter().any(|m| {
            m.body.contains("Private turn log")
                || m.body.contains("Crewmate internal startup monologue")
        }),
        "private turn stdout must never leak into chatrooms: {:?}",
        scout_chat_final
            .messages
            .iter()
            .map(|m| m.body.as_str())
            .collect::<Vec<_>>()
    );

    let pair_george_scout: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat/pair?mission_a={mid}&mission_b={mid}&worker_b={}",
            scout.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("pair george scout")
        .json()
        .await
        .expect("pair george scout json");
    assert!(
        pair_george_scout
            .messages
            .iter()
            .any(|m| m.body.contains("Ping from George"))
            && pair_george_scout
                .messages
                .iter()
                .any(|m| m.body.contains("Loud and clear Captain George!")),
        "pair DM must contain explicit captain chat send messages"
    );
    assert!(
        !pair_george_scout.messages.iter().any(|m| {
            m.body.contains("Private turn log")
                || m.body.contains("Crewmate internal startup monologue")
        }),
        "pair DM must never contain private turn thoughts"
    );

    let quill: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("Quill".to_string()),
            avatar: Some("quill".to_string()),
            title: "Sibling sender".to_string(),
            role: None,
            prompt: "Stand by".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn quill")
        .json()
        .await
        .expect("quill json");
    let quill_tok: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&MintTokenRequest {
            label: "quill-sibling-test".to_string(),
            role: "worker".to_string(),
            scopes: None,
            mission_id: Some(george.id.clone()),
            worker_id: Some(quill.id.clone()),
        })
        .send()
        .await
        .expect("mint quill tok")
        .json()
        .await
        .expect("quill tok json");
    let sib_send = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&quill_tok.token)
        .json(&SendChatRequest {
            mission_id: george.id.clone(),
            target_worker_id: Some(scout.id.clone()),
            from_worker_id: Some(quill.id.clone()),
            from_mission_id: None,
            body: "Hi Scout, Quill here - no reply needed.".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("sibling send");
    assert_eq!(sib_send.status(), 200);
    tokio::time::sleep(Duration::from_millis(450)).await;
    let pair_quill_scout: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat/pair?mission_a={mid}&worker_a={}&mission_b={mid}&worker_b={}",
            quill.id.as_str(),
            scout.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("pair quill scout")
        .json()
        .await
        .expect("pair quill scout json");
    assert_eq!(
        pair_quill_scout.messages.len(),
        1,
        "sibling DM must contain only explicit messages sent to the agent (no 'No response requested.' turn thoughts): {:?}",
        pair_quill_scout
            .messages
            .iter()
            .map(|m| m.body.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        pair_quill_scout.messages[0]
            .body
            .contains("Hi Scout, Quill here"),
        "expected Quill's explicit greeting"
    );

    let topo: TopologyResponse = client
        .get(format!("{url}/v1/topology"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get topology")
        .json()
        .await
        .expect("topology json");
    assert!(
        topo.missions.iter().any(|m| m.id == george.id),
        "topology must include Captain George"
    );
    assert_eq!(
        topo.workers.len(),
        3,
        "topology must include Scout, Cipher, and Quill"
    );
    assert!(
        topo.workspaces.iter().any(|ws| ws.mission_id == george.id),
        "topology must include mission shared workspace entry"
    );
    assert!(
        topo.recent_signals
            .iter()
            .any(|s| s.sender_name == "Scout" && s.recipient_name == "George"),
        "topology recent_signals must expose Scout -> George signal for 2D plane animation"
    );

    let wake_deadline = Instant::now() + Duration::from_secs(12);
    let mut saw_captain_auto_digest = false;
    while Instant::now() < wake_deadline {
        let cap_chat: ListChatResponse = client
            .get(format!("{url}/v1/chat?mission_id={mid}"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("cap chat after crew finish")
            .json()
            .await
            .expect("cap chat digest json");
        if cap_chat.messages.iter().any(|m| {
            m.relation == ChatRelation::AgentReply
                && m.body.contains("Consolidated crewmate update")
        }) {
            saw_captain_auto_digest = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    assert!(
        saw_captain_auto_digest,
        "Captain must automatically wake once crewmates report/finish and synthesize findings to the user"
    );
}

#[tokio::test]
async fn live_waterfall_spindown_hard_kill_and_destroy_authority() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let claude_shim = shims_dir.join("fake-claude-spindown.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

case "$prompt" in
  *"friendly spin-down"*|*"handoff"*|*"spun down"*)
    tag="${CAPTAIN_CREWMATE_ID:-crewmate}"
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-handoff"}'
    printf '%s\n' "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Handoff note from ${tag}: progress saved cleanly.\"}],\"usage\":{\"input_tokens\":25,\"output_tokens\":14}}}"
    printf '%s\n' "{\"type\":\"result\",\"is_error\":false,\"result\":\"Handoff note from ${tag}: progress saved cleanly.\",\"usage\":{\"input_tokens\":25,\"output_tokens\":14}}"
    exit 0
    ;;
esac

printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-ready"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Crewmate standing by."}],"usage":{"input_tokens":20,"output_tokens":8}}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Crewmate standing by.","usage":{"input_tokens":20,"output_tokens":8}}'
"#,
    )
    .expect("write spindown shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");
    let cli_bin = std::path::Path::new(daemon_bin)
        .parent()
        .expect("daemon parent")
        .join("helmroom");
    assert!(
        cli_bin.is_file(),
        "helmroom CLI binary must exist next to helmroomd in test target dir"
    );

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("HELMROOM_CLAUDE_BIN", &claude_shim)
        .env("HELMROOM_BIN", &cli_bin)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let add_acc = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Claude QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-waterfall-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create claude account");
    assert_eq!(add_acc.status(), 200);

    let george: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create george")
        .json()
        .await
        .expect("george json");

    let other_cap: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("Atlas".to_string()),
            captain_avatar: Some("atlas".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create other captain")
        .json()
        .await
        .expect("other cap json");

    let spawn = |mission_id: helmroom_core::types::MissionId,
                 parent: Option<helmroom_core::types::WorkerId>,
                 name: &str| {
        let client = client.clone();
        let url = url.clone();
        let name = name.to_string();
        async move {
            let resp = client
                .post(format!("{url}/v1/workers"))
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&SpawnWorkerRequest {
                    mission_id,
                    parent_worker_id: parent,
                    account_id: None,
                    name: Some(name.clone()),
                    avatar: Some("scout".to_string()),
                    title: format!("Task for {name}"),
                    role: None,
                    prompt: format!("Hold position {name}"),
                    provider: Some(ProviderPlan::Claude),
                    model: Some("claude-sonnet-4-6".to_string()),
                    reasoning_effort: Some(ReasoningEffort::Low),
                    sandbox_profile_id: None,
                })
                .send()
                .await
                .expect("spawn worker");
            assert_eq!(resp.status(), 200);
            resp.json::<Worker>().await.expect("worker json")
        }
    };

    let scout = spawn(george.id.clone(), None, "Scout").await;
    let cipher = spawn(george.id.clone(), Some(scout.id.clone()), "Cipher").await;
    let echo = spawn(george.id.clone(), Some(cipher.id.clone()), "Echo").await;
    let quill = spawn(george.id.clone(), None, "Quill").await;
    let vanguard = spawn(other_cap.id.clone(), None, "Vanguard").await;

    let mint = |label: &str,
                role: &str,
                mission_id: helmroom_core::types::MissionId,
                worker_id: Option<helmroom_core::types::WorkerId>| {
        let client = client.clone();
        let url = url.clone();
        let label = label.to_string();
        let role = role.to_string();
        async move {
            let resp = client
                .post(format!("{url}/v1/auth/tokens"))
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&MintTokenRequest {
                    label,
                    role,
                    scopes: None,
                    mission_id: Some(mission_id),
                    worker_id,
                })
                .send()
                .await
                .expect("mint token");
            assert_eq!(resp.status(), 200);
            resp.json::<MintTokenResponse>()
                .await
                .expect("mint json")
                .token
        }
    };

    let george_tok = mint("george", "captain", george.id.clone(), None).await;
    let scout_tok = mint("scout", "worker", george.id.clone(), Some(scout.id.clone())).await;
    let cipher_tok = mint(
        "cipher",
        "worker",
        george.id.clone(),
        Some(cipher.id.clone()),
    )
    .await;
    let echo_tok = mint("echo", "worker", george.id.clone(), Some(echo.id.clone())).await;
    let quill_tok = mint("quill", "worker", george.id.clone(), Some(quill.id.clone())).await;

    for (tok, target_id, desc) in [
        (
            &quill_tok,
            scout.id.as_str(),
            "sibling cannot spindown sibling",
        ),
        (
            &quill_tok,
            cipher.id.as_str(),
            "uncle cannot spindown nephew",
        ),
        (
            &quill_tok,
            echo.id.as_str(),
            "uncle cannot spindown deep cousin",
        ),
        (
            &quill_tok,
            quill.id.as_str(),
            "crewmate cannot self-spindown",
        ),
        (
            &cipher_tok,
            scout.id.as_str(),
            "child cannot spindown parent",
        ),
        (
            &cipher_tok,
            quill.id.as_str(),
            "child cannot spindown uncle",
        ),
        (
            &george_tok,
            vanguard.id.as_str(),
            "captain cannot spindown another captain's crewmate",
        ),
    ] {
        let r_sd = client
            .post(format!("{url}/v1/workers/{target_id}/spindown"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(tok)
            .json(&SpindownWorkerRequest { reason: None })
            .send()
            .await
            .expect("forbidden spindown");
        assert_eq!(r_sd.status(), StatusCode::FORBIDDEN, "spindown: {desc}");

        let r_kill = client
            .post(format!("{url}/v1/workers/{target_id}/stop"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(tok)
            .send()
            .await
            .expect("forbidden stop");
        assert_eq!(r_kill.status(), StatusCode::FORBIDDEN, "stop: {desc}");

        let r_del = client
            .delete(format!("{url}/v1/workers/{target_id}"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(tok)
            .send()
            .await
            .expect("forbidden destroy");
        assert_eq!(r_del.status(), StatusCode::FORBIDDEN, "destroy: {desc}");
    }

    let echo_sd_resp = client
        .post(format!("{url}/v1/workers/{}/spindown", echo.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cipher_tok)
        .json(&SpindownWorkerRequest {
            reason: Some("Checks complete".to_string()),
        })
        .send()
        .await
        .expect("cipher spindown echo");
    assert_eq!(echo_sd_resp.status(), StatusCode::OK);
    let echo_sd: SpindownWorkerResponse = echo_sd_resp.json().await.expect("echo spindown json");
    assert_eq!(echo_sd.worker.state, WorkerState::Aborted);
    assert_eq!(echo_sd.stopped_ids, vec![echo.id.clone()]);
    assert_eq!(echo_sd.handoffs.len(), 1);
    assert!(
        echo_sd.handoffs[0].summary.contains("Handoff note from"),
        "expected live handoff summary from Echo, got: {}",
        echo_sd.handoffs[0].summary
    );

    let cipher_chat: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={}&worker_id={}",
            george.id.as_str(),
            cipher.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cipher chat")
        .json()
        .await
        .expect("cipher chat json");
    assert!(
        cipher_chat
            .messages
            .iter()
            .any(|m| m.body.contains("[Spin-down handoff from Echo]")
                && m.body.contains("Handoff note")),
        "parent room Cipher must receive Echo's friendly spin-down handoff"
    );

    let revoked_check = client
        .get(format!(
            "{url}/v1/workers?mission_id={}",
            george.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&echo_tok)
        .send()
        .await
        .expect("revoked echo token check");
    assert_eq!(
        revoked_check.status(),
        StatusCode::UNAUTHORIZED,
        "spun-down crewmate token must be revoked immediately"
    );

    let cli_sd = common::cli_command(&cli_bin)
        .args([
            "crewmate",
            "spindown",
            scout.id.as_str(),
            "--reason",
            "Mission phase complete",
            "--json",
        ])
        .env("CAPTAIN_URL", &url)
        .env("CAPTAIN_TOKEN", &george_tok)
        .output()
        .expect("run captain crewmate spindown");
    assert!(
        cli_sd.status.success(),
        "captain crewmate spindown failed: {}",
        String::from_utf8_lossy(&cli_sd.stderr)
    );
    let cli_sd_parsed: SpindownWorkerResponse =
        serde_json::from_slice(&cli_sd.stdout).expect("parse cli spindown json");
    assert_eq!(cli_sd_parsed.worker.state, WorkerState::Aborted);
    assert!(cli_sd_parsed.stopped_ids.contains(&scout.id));
    assert!(cli_sd_parsed.stopped_ids.contains(&cipher.id));
    assert!(!cli_sd_parsed.stopped_ids.contains(&quill.id));
    assert!(
        cli_sd_parsed
            .handoffs
            .iter()
            .any(|h| h.worker_id == cipher.id)
            && cli_sd_parsed
                .handoffs
                .iter()
                .any(|h| h.worker_id == scout.id),
        "waterfall spindown must collect handoffs for active subtree (Cipher + Scout)"
    );

    let george_chat: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={}", george.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("george chat")
        .json()
        .await
        .expect("george chat json");
    assert!(
        george_chat
            .messages
            .iter()
            .any(|m| m.body.contains("[Spin-down handoff from Scout]")),
        "Captain George's room must receive Scout's spin-down handoff"
    );

    let scout_revoked = client
        .get(format!(
            "{url}/v1/workers?mission_id={}",
            george.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&scout_tok)
        .send()
        .await
        .expect("revoked scout check");
    assert_eq!(scout_revoked.status(), StatusCode::UNAUTHORIZED);

    let rook = spawn(george.id.clone(), None, "Rook").await;
    let spark = spawn(george.id.clone(), Some(rook.id.clone()), "Spark").await;
    let wisp = spawn(george.id.clone(), Some(spark.id.clone()), "Wisp").await;

    let cli_kill = common::cli_command(&cli_bin)
        .args(["crewmate", "kill", rook.id.as_str(), "--json"])
        .env("CAPTAIN_URL", &url)
        .env("CAPTAIN_TOKEN", &george_tok)
        .output()
        .expect("run captain crewmate kill");
    assert!(
        cli_kill.status.success(),
        "captain crewmate kill failed: {}",
        String::from_utf8_lossy(&cli_kill.stderr)
    );
    let killed_rook: Worker = serde_json::from_slice(&cli_kill.stdout).expect("parse kill json");
    assert_eq!(killed_rook.state, WorkerState::Aborted);

    let detail_after_kill: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", george.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail after kill")
        .json()
        .await
        .expect("detail after kill json");
    for wid in [&rook.id, &spark.id, &wisp.id] {
        let w = detail_after_kill
            .workers
            .iter()
            .find(|w| &w.id == wid)
            .expect("killed worker still archived");
        assert_eq!(
            w.state,
            WorkerState::Aborted,
            "hard kill must waterfall-abort {}",
            wid.as_str()
        );
    }
    let quill_after_kill = detail_after_kill
        .workers
        .iter()
        .find(|w| w.id == quill.id)
        .expect("quill preserved");
    assert_ne!(
        quill_after_kill.state,
        WorkerState::Aborted,
        "unrelated sibling Quill must remain active"
    );

    let cli_destroy = common::cli_command(&cli_bin)
        .args(["crewmate", "destroy", rook.id.as_str(), "--json"])
        .env("CAPTAIN_URL", &url)
        .env("CAPTAIN_TOKEN", &george_tok)
        .output()
        .expect("run captain crewmate destroy");
    assert!(
        cli_destroy.status.success(),
        "captain crewmate destroy failed: {}",
        String::from_utf8_lossy(&cli_destroy.stderr)
    );
    let destroyed: DestroyWorkerResponse =
        serde_json::from_slice(&cli_destroy.stdout).expect("parse destroy json");
    assert_eq!(destroyed.count, 3);
    assert!(destroyed.deleted_ids.contains(&rook.id));
    assert!(destroyed.deleted_ids.contains(&spark.id));
    assert!(destroyed.deleted_ids.contains(&wisp.id));

    let detail_after_destroy: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", george.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail after destroy")
        .json()
        .await
        .expect("detail after destroy json");
    assert!(
        !detail_after_destroy
            .workers
            .iter()
            .any(|w| w.id == rook.id || w.id == spark.id || w.id == wisp.id),
        "destroyed subtree must be permanently removed"
    );
    assert!(
        detail_after_destroy
            .workers
            .iter()
            .any(|w| w.id == quill.id),
        "sibling Quill must survive destroy of Rook subtree"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_pre_spawn_model_validation_failure_reporting_and_admin_pair_interject() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let agy_shim = shims_dir.join("fake-agy-models.sh");
    write_executable(
        &agy_shim,
        r#"#!/bin/sh
set -eu
if [ "${1:-}" = "models" ]; then
  cat <<'EOF'
gemini-4-neon-low             Gemini Neon (Low)
gemini-4-neon-medium          Gemini Neon (Medium)
gemini-4-neon-high            Gemini Neon (High)
gemini-4-neon-xhigh           Gemini Neon (XHigh)
gemini-4-carbon-low           Gemini Carbon (Low)
gemini-4-carbon-medium        Gemini Carbon (Medium)
gemini-4-carbon-high          Gemini Carbon (High)
gemini-helium-low             Gemini Helium (Low)
gemini-helium-medium          Gemini Helium (Medium)
gemini-helium-high            Gemini Helium (High)
gemini-helium-xhigh           Gemini Helium (XHigh)
gemini-pro-orchestrator       Orchestrator (Carbon)
EOF
  exit 0
fi
printf '%s\n' '{"type":"init","session_id":"agy-sess-1"}'
printf '%s\n' '{"type":"message","role":"assistant","content":"Helium ready."}'
printf '%s\n' '{"type":"result","status":"success","stats":{"input_tokens":15,"output_tokens":6}}'
"#,
    )
    .expect("write agy shim");

    let claude_shim = shims_dir.join("fake-claude-qa.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
saw_skip=0
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dangerously-skip-permissions)
      saw_skip=1
      shift
      ;;
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

if [ "$saw_skip" -ne 1 ]; then
  echo "missing --dangerously-skip-permissions" >&2
  exit 9
fi

case "$prompt" in
  *"FAIL_NOW"*)
    echo "Simulated crewmate startup error: quota burst exceeded" >&2
    exit 1
    ;;
  *"[Crewmate failure alert]"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-cap-alert"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Heads up: crewmate Doomed failed during execution (Simulated crewmate startup error)."}],"usage":{"input_tokens":40,"output_tokens":18}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Heads up: crewmate Doomed failed during execution (Simulated crewmate startup error).","usage":{"input_tokens":40,"output_tokens":18}}'
    exit 0
    ;;
  *"[Admin interjection"*)
    tag="${CAPTAIN_CREWMATE_ID:-captain}"
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-admin-ack"}'
    printf '%s\n' "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Admin ack from ${tag}: synced on v2 schema.\"}],\"usage\":{\"input_tokens\":30,\"output_tokens\":14}}}"
    printf '%s\n' "{\"type\":\"result\",\"is_error\":false,\"result\":\"Admin ack from ${tag}: synced on v2 schema.\",\"usage\":{\"input_tokens\":30,\"output_tokens\":14}}"
    exit 0
    ;;
esac

printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-ok"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Standing by cleanly."}],"usage":{"input_tokens":20,"output_tokens":8}}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Standing by cleanly.","usage":{"input_tokens":20,"output_tokens":8}}'
"#,
    )
    .expect("write claude shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
        .env("CAPTAIN_GEMINI_BIN", &agy_shim)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    for (prov, label, env_var, secret) in [
        (
            ProviderPlan::Claude,
            "Claude QA",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "sk-ant-oat01-val-qa",
        ),
        (ProviderPlan::Gemini, "Gemini Agy QA", "", ""),
    ] {
        let r = client
            .post(format!("{url}/v1/accounts"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&CreateAccountRequest {
                provider: prov,
                label: label.to_string(),
                auth_method: if prov == ProviderPlan::Gemini {
                    "agy_cli".to_string()
                } else {
                    "setup_token".to_string()
                },
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: env_var.to_string(),
                secret_value: secret.to_string(),
                is_default: true,
            })
            .send()
            .await
            .expect("create account");
        assert_eq!(r.status(), 200);
    }

    let george: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create george")
        .json()
        .await
        .expect("george json");
    let mid = george.id.as_str().to_string();

    let bad_model = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("BadHelium".to_string()),
            avatar: Some("scout".to_string()),
            title: "Should be blocked".to_string(),
            role: None,
            prompt: "Test".to_string(),
            provider: Some(ProviderPlan::Gemini),
            model: Some("gemini-4-helium".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn bad model");
    assert_eq!(
        bad_model.status(),
        StatusCode::BAD_REQUEST,
        "hallucinated gemini-4-helium model must be rejected before spawning"
    );
    let bad_model_txt = bad_model.text().await.expect("bad model body");
    assert!(
        bad_model_txt.contains("gemini-helium"),
        "error must suggest exact valid model 'gemini-helium', got: {bad_model_txt}"
    );

    let bad_effort_carbon = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("BadCarbon".to_string()),
            avatar: Some("scout".to_string()),
            title: "Should be blocked".to_string(),
            role: None,
            prompt: "Test".to_string(),
            provider: Some(ProviderPlan::Gemini),
            model: Some("gemini-4-carbon".to_string()),
            reasoning_effort: Some(ReasoningEffort::Max),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn bad effort carbon");
    assert_eq!(
        bad_effort_carbon.status(),
        StatusCode::BAD_REQUEST,
        "unsupported reasoning effort Max on gemini-4-carbon must be rejected synchronously"
    );

    let bad_effort_orch = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("BadOrch".to_string()),
            avatar: Some("scout".to_string()),
            title: "Should be blocked".to_string(),
            role: None,
            prompt: "Test".to_string(),
            provider: Some(ProviderPlan::Gemini),
            model: Some("gemini-pro-orchestrator".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn bad effort orch");
    assert_eq!(
        bad_effort_orch.status(),
        StatusCode::BAD_REQUEST,
        "unsupported reasoning effort Low on gemini-pro-orchestrator must be rejected synchronously"
    );

    let bad_effort_helium_max = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("BadHeliumMax".to_string()),
            avatar: Some("scout".to_string()),
            title: "Max not exposed by agy helium".to_string(),
            role: None,
            prompt: "Test".to_string(),
            provider: Some(ProviderPlan::Gemini),
            model: Some("gemini-helium".to_string()),
            reasoning_effort: Some(ReasoningEffort::Max),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn bad effort helium max");
    assert_eq!(
        bad_effort_helium_max.status(),
        StatusCode::BAD_REQUEST,
        "agy gemini-helium exposes xhigh (not max), so Max must be rejected synchronously"
    );

    let pre_detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("pre detail")
        .json()
        .await
        .expect("pre detail json");
    assert!(
        pre_detail.workers.is_empty(),
        "rejected spawns must never leave zombie crewmate rows behind"
    );

    let good_helium = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("HeliumOk".to_string()),
            avatar: Some("scout".to_string()),
            title: "Valid Helium XHigh".to_string(),
            role: None,
            prompt: "Verify".to_string(),
            provider: Some(ProviderPlan::Gemini),
            model: Some("gemini-helium".to_string()),
            reasoning_effort: Some(ReasoningEffort::Xhigh),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn valid helium xhigh");
    assert_eq!(good_helium.status(), StatusCode::OK);

    let doomed: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("Doomed".to_string()),
            avatar: Some("cipher".to_string()),
            title: "Async fail test".to_string(),
            role: None,
            prompt: "FAIL_NOW".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn doomed")
        .json()
        .await
        .expect("doomed json");

    let deadline = Instant::now() + Duration::from_secs(12);
    let mut saw_parent_fail_msg = false;
    let mut saw_captain_report = false;
    while Instant::now() < deadline {
        let cap_chat: ListChatResponse = client
            .get(format!("{url}/v1/chat?mission_id={mid}"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("cap chat")
            .json()
            .await
            .expect("cap chat json");
        saw_parent_fail_msg = cap_chat
            .messages
            .iter()
            .any(|m| m.body.contains("[Crewmate failed: Doomed"));
        saw_captain_report = cap_chat.messages.iter().any(|m| {
            m.relation == ChatRelation::AgentReply && m.body.contains("crewmate Doomed failed")
        });
        if saw_parent_fail_msg && saw_captain_report {
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    assert!(
        saw_parent_fail_msg,
        "failing crewmate must post [Crewmate failed: Doomed ...] to parent Captain room"
    );
    assert!(
        saw_captain_report,
        "Captain must wake and report async crewmate failure honestly to user"
    );
    let detail_fail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("detail fail")
        .json()
        .await
        .expect("detail fail json");
    let doomed_after = detail_fail
        .workers
        .iter()
        .find(|w| w.id == doomed.id)
        .expect("doomed found");
    assert_eq!(doomed_after.state, WorkerState::Failed);

    let finch: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("Finch".to_string()),
            avatar: Some("scout".to_string()),
            title: "Sibling A".to_string(),
            role: None,
            prompt: "Stand by".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("sonnet".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn finch")
        .json()
        .await
        .expect("finch json");

    let grove: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: george.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("Grove".to_string()),
            avatar: Some("quill".to_string()),
            title: "Sibling B".to_string(),
            role: None,
            prompt: "Stand by".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("sonnet".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn grove")
        .json()
        .await
        .expect("grove json");

    let interject_resp = client
        .post(format!("{url}/v1/chat/pair/interject"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&AdminInterjectRequest {
            mission_a: george.id.clone(),
            worker_a: Some(finch.id.clone()),
            mission_b: george.id.clone(),
            worker_b: Some(grove.id.clone()),
            body: "Align on v2 schema together".to_string(),
        })
        .send()
        .await
        .expect("admin interject");
    assert_eq!(interject_resp.status(), StatusCode::OK);
    let interjected: AdminInterjectResponse = interject_resp.json().await.expect("interject json");
    assert_eq!(interjected.message.relation, ChatRelation::AdminInterject);
    assert_eq!(interjected.message.sender_role, "admin");
    assert!(
        interjected.delivered_to.contains(&"Finch".to_string())
            && interjected.delivered_to.contains(&"Grove".to_string()),
        "admin interjection must be delivered to both Finch and Grove: {:?}",
        interjected.delivered_to
    );

    let pair_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_both_acks = false;
    while Instant::now() < pair_deadline {
        let pair_chat: ListChatResponse = client
            .get(format!(
                "{url}/v1/chat/pair?mission_a={mid}&worker_a={}&mission_b={mid}&worker_b={}",
                finch.id.as_str(),
                grove.id.as_str()
            ))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("get pair chat")
            .json()
            .await
            .expect("pair chat json");
        let has_admin = pair_chat
            .messages
            .iter()
            .any(|m| m.relation == ChatRelation::AdminInterject);
        let has_finch = pair_chat.messages.iter().any(|m| {
            m.body
                .contains(&format!("Admin ack from {}", finch.id.as_str()))
        });
        let has_grove = pair_chat.messages.iter().any(|m| {
            m.body
                .contains(&format!("Admin ack from {}", grove.id.as_str()))
        });
        if has_admin && has_finch && has_grove {
            saw_both_acks = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    assert!(
        saw_both_acks,
        "GET /v1/chat/pair must show the Admin interjection plus live routed replies from both Finch and Grove"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_bounded_concurrency_pool_and_per_agent_serialization() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let active_dir = tmp.path().join("active-pids");
    let peak_log = tmp.path().join("peak.log");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(&active_dir).expect("mkdir active");

    let claude_shim = shims_dir.join("fake-claude-pool.sh");
    write_executable(
        &claude_shim,
        &format!(
            r#"#!/bin/sh
set -eu
active_dir="{}"
peak_log="{}"
tag="${{CAPTAIN_CREWMATE_ID:-captain}}"
marker="${{active_dir}}/${{tag}}.$$"
: > "$marker"
count="$(ls -1 "$active_dir" | wc -l | tr -d ' ')"
printf '%s %s\n' "$count" "$tag" >> "$peak_log"
sleep 0.18
rm -f "$marker"
printf '%s\n' "{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"sess-${{tag}}\"}}"
printf '%s\n' "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Done ${{tag}}\"}}],\"usage\":{{\"input_tokens\":10,\"output_tokens\":5}}}}}}"
printf '%s\n' "{{\"type\":\"result\",\"is_error\":false,\"result\":\"Done ${{tag}}\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":5}}}}"
"#,
            active_dir.display(),
            peak_log.display()
        ),
    )
    .expect("write pool shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
        .env("CAPTAIN_MIN_FREE_RAM_MB", "1")
        .env("CAPTAIN_OFFLINE", "1")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let add_acc = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Claude Pool QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-pool-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create claude account");
    assert_eq!(add_acc.status(), 200);

    let set_def = client
        .put(format!("{url}/v1/settings/worker-defaults"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Claude,
            default_model: "claude-sonnet-4-6".to_string(),
            default_reasoning: ReasoningEffort::Low,
            allow_agent_override: true,
            max_concurrent_workers: Some(2),
        })
        .send()
        .await
        .expect("set worker defaults");
    assert_eq!(set_def.status(), 200);
    let saved_def: helmroom_core::types::WorkerDefaults =
        set_def.json().await.expect("defaults json");
    assert_eq!(saved_def.max_concurrent_workers, 2);

    let george: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create george")
        .json()
        .await
        .expect("george json");

    let mut spawned = Vec::new();
    for idx in 1..=7 {
        let resp = client
            .post(format!("{url}/v1/workers"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SpawnWorkerRequest {
                mission_id: george.id.clone(),
                parent_worker_id: None,
                account_id: None,
                name: Some(format!("Crew{idx}")),
                avatar: Some("scout".to_string()),
                title: format!("Task {idx}"),
                role: None,
                prompt: format!("Run work {idx}"),
                provider: Some(ProviderPlan::Claude),
                model: Some("claude-sonnet-4-6".to_string()),
                reasoning_effort: Some(ReasoningEffort::Low),
                sandbox_profile_id: None,
            })
            .send()
            .await
            .expect("spawn crewmate");
        assert_eq!(resp.status(), 200);
        spawned.push(resp.json::<Worker>().await.expect("worker json"));
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", george.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail")
            .json()
            .await
            .expect("detail json");
        let finished = detail
            .workers
            .iter()
            .filter(|w| w.state == WorkerState::ReadyForReview)
            .count();
        if finished == spawned.len() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "all 7 queued crewmates must finish via bounded concurrency pool (finished={finished}/7)"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    let raw_log = fs::read_to_string(&peak_log).expect("read peak log");
    let mut peak = 0usize;
    let mut lines_count = 0usize;
    for line in raw_log.lines() {
        if let Some(tok) = line.split_whitespace().next()
            && let Ok(n) = tok.parse::<usize>()
        {
            peak = peak.max(n);
            lines_count += 1;
        }
    }
    assert_eq!(
        lines_count, 7,
        "all 7 crewmates must have executed exactly once"
    );
    assert!(
        peak <= 2,
        "bounded concurrency pool (max_concurrent_workers=2) must never exceed 2 simultaneous subprocesses, observed peak={peak}\n{raw_log}"
    );
}

#[tokio::test]
async fn live_startup_orphan_reconciliation_clears_stuck_running_workers() {
    use helmroom_core::state::WorkerTransition;

    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).expect("mkdir data");

    let (mid, w_with_sess_id, w_no_sess_id, w_queued_id) = {
        let store = CaptainStore::open(data_dir.join("helmroom.db")).expect("open store");
        let principal = Principal::operator(WorkspaceId::default(), "qa:orphan");
        let mission = store
            .create_mission_named(
                &principal,
                Some("George"),
                Some("nova"),
                "Orphan recovery test",
                "Recover stuck crewmates after crash",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("create mission");
        let w_with_sess = store
            .spawn_worker_nested(
                &principal,
                &mission.id,
                None,
                Some("StuckWithSession"),
                Some("scout"),
                "Had active session before crash",
                "Inspect repo",
                ProviderPlan::Claude,
            )
            .expect("spawn w_with_sess");
        store
            .transition_worker(&principal, &w_with_sess.id, WorkerTransition::Start, None)
            .expect("start w_with_sess");
        store
            .update_worker_session_and_log(
                &principal.workspace_id,
                &w_with_sess.id,
                Some("sess-prior-123"),
                None,
                None,
            )
            .expect("set session id");

        let w_no_sess = store
            .spawn_worker_nested(
                &principal,
                &mission.id,
                None,
                Some("StuckNoSession"),
                Some("cipher"),
                "Crashed before init",
                "Inspect repo",
                ProviderPlan::Claude,
            )
            .expect("spawn w_no_sess");
        store
            .transition_worker(&principal, &w_no_sess.id, WorkerTransition::Start, None)
            .expect("start w_no_sess");

        let w_queued = store
            .spawn_worker_nested(
                &principal,
                &mission.id,
                None,
                Some("StuckQueued"),
                Some("quill"),
                "Queued before crash",
                "Inspect repo",
                ProviderPlan::Claude,
            )
            .expect("spawn w_queued");

        (
            mission.id.as_str().to_string(),
            w_with_sess.id,
            w_no_sess.id,
            w_queued.id,
        )
    };

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("CAPTAIN_OFFLINE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission detail")
        .json()
        .await
        .expect("detail json");

    let still_inflight: Vec<_> = detail
        .workers
        .iter()
        .filter(|w| matches!(w.state, WorkerState::Running | WorkerState::Queued))
        .collect();
    assert!(
        still_inflight.is_empty(),
        "startup orphan reconciliation must clear all stuck running/queued workers, found: {still_inflight:?}"
    );

    let w1 = detail
        .workers
        .iter()
        .find(|w| w.id == w_with_sess_id)
        .expect("w1");
    assert_eq!(
        w1.state,
        WorkerState::ReadyForReview,
        "orphaned running worker with prior session_id must recover to ReadyForReview so user can resume"
    );
    assert!(
        w1.last_summary.contains("Recovered after interruption"),
        "expected recovery summary on w1, got: {}",
        w1.last_summary
    );

    let w2 = detail
        .workers
        .iter()
        .find(|w| w.id == w_no_sess_id)
        .expect("w2");
    assert_eq!(
        w2.state,
        WorkerState::Failed,
        "orphaned running worker without session must fail cleanly"
    );
    assert!(
        w2.last_summary.contains("crash or daemon restart"),
        "expected crash summary on w2, got: {}",
        w2.last_summary
    );

    let w3 = detail
        .workers
        .iter()
        .find(|w| w.id == w_queued_id)
        .expect("w3");
    assert_eq!(
        w3.state,
        WorkerState::Failed,
        "orphaned queued worker must fail cleanly on restart"
    );

    let topo: TopologyResponse = client
        .get(format!("{url}/v1/topology"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get topology")
        .json()
        .await
        .expect("topology json");
    let w1_run = topo
        .worker_run_states
        .get(w_with_sess_id.as_str())
        .expect("w1 run state");
    assert_eq!(w1_run.phase, "error");
}

#[tokio::test]
async fn live_shared_workspace_syncs_disk_files_and_chat_pagination() {
    use helmroom_core::contract::ListWorkspaceResponse;
    use helmroom_core::types::SharedFile;

    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).expect("mkdir data");

    let (mid, pulse_id) = {
        let store = CaptainStore::open(data_dir.join("helmroom.db")).expect("open store");
        let principal = Principal::operator(WorkspaceId::default(), "qa:ws-page");
        let mission = store
            .create_mission_named(
                &principal,
                Some("George"),
                Some("nova"),
                "Disk workspace and pagination test",
                "Verify disk sync and chat pages",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("create mission");
        let pulse = store
            .spawn_worker_nested(
                &principal,
                &mission.id,
                None,
                Some("Pulse"),
                Some("scout"),
                "HTML reader",
                "Inspect HTML",
                ProviderPlan::Claude,
            )
            .expect("spawn pulse");
        for i in 1..=55 {
            store
                .send_chat_message(
                    &principal,
                    &mission.id,
                    None,
                    None,
                    None,
                    &format!("Message number {i:02}"),
                )
                .expect("seed chat msg");
        }
        let shared_dir = store.shared_workspace_dir(&mission.id);
        fs::create_dir_all(shared_dir.join("reports")).expect("mkdir reports");
        fs::write(
            shared_dir.join("nova-note.txt"),
            "Nova shared note from disk",
        )
        .expect("write txt");
        fs::write(
            shared_dir.join("pulse-card.html"),
            "<!doctype html><html><body><h1>Pulse Card</h1></body></html>",
        )
        .expect("write html");
        fs::write(
            shared_dir.join("reports/ridge-recs.txt"),
            "Nested recommendation report",
        )
        .expect("write nested");
        fs::write(shared_dir.join(".spawn_25_ids.txt"), "hidden scratch").expect("write hidden");
        (mission.id.as_str().to_string(), pulse.id)
    };

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args([
            "serve",
            "--listen",
            &listen,
            "--data-dir",
            data_dir.to_str().expect("data_dir utf8"),
        ])
        .env("CAPTAIN_OFFLINE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let ws_resp: ListWorkspaceResponse = client
        .get(format!("{url}/v1/missions/{mid}/workspace"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get workspace")
        .json()
        .await
        .expect("workspace json");
    let paths: Vec<&str> = ws_resp.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["nova-note.txt", "pulse-card.html", "reports/ridge-recs.txt"],
        "workspace list must sync disk-created files and hide dotfiles: {paths:?}"
    );
    assert!(
        ws_resp.folders.contains(&"reports".to_string()),
        "workspace folders must include disk folder 'reports': {:?}",
        ws_resp.folders
    );

    let mk_folder: ListWorkspaceResponse = client
        .post(format!("{url}/v1/missions/{mid}/workspace/folder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::CreateWorkspaceFolderRequest {
            path: "ui/cards".to_string(),
        })
        .send()
        .await
        .expect("create folder")
        .json()
        .await
        .expect("folder json");
    assert!(
        mk_folder.folders.contains(&"ui".to_string())
            && mk_folder.folders.contains(&"ui/cards".to_string()),
        "created empty folder must appear in workspace folders: {:?}",
        mk_folder.folders
    );

    let pulse_tok: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&MintTokenRequest {
            label: "pulse-reader".to_string(),
            role: "worker".to_string(),
            scopes: None,
            mission_id: Some(helmroom_core::types::MissionId::parse(&mid).expect("mid")),
            worker_id: Some(pulse_id),
        })
        .send()
        .await
        .expect("mint pulse tok")
        .json()
        .await
        .expect("pulse tok json");

    let html_file: SharedFile = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/file?path=pulse-card.html"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&pulse_tok.token)
        .send()
        .await
        .expect("read html file as Pulse")
        .json()
        .await
        .expect("html file json");
    assert!(html_file.content.contains("<h1>Pulse Card</h1>"));
    assert!(
        html_file.read_by.contains(&"Pulse".to_string()),
        "zero-token read tracking must record Pulse as reader: {:?}",
        html_file.read_by
    );

    let preview_resp = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/preview?path=pulse-card.html"
        ))
        .send()
        .await
        .expect("get html preview");
    assert_eq!(preview_resp.status(), reqwest::StatusCode::OK);
    let preview_ct = preview_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let preview_csp = preview_resp
        .headers()
        .get(reqwest::header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let preview_body = preview_resp.text().await.expect("preview body");
    assert!(
        preview_ct.starts_with("text/html"),
        "preview must return text/html, got {preview_ct}"
    );
    assert!(
        preview_csp.contains("sandbox allow-scripts"),
        "preview must enforce sandbox CSP header, got {preview_csp}"
    );
    assert!(preview_body.contains("<h1>Pulse Card</h1>"));

    let ws_after_read: ListWorkspaceResponse = client
        .get(format!("{url}/v1/missions/{mid}/workspace"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get workspace after read")
        .json()
        .await
        .expect("ws json");
    let pulse_meta = ws_after_read
        .files
        .iter()
        .find(|f| f.path == "pulse-card.html")
        .expect("pulse meta");
    assert_eq!(pulse_meta.read_by, vec!["Pulse".to_string()]);

    let topo: TopologyResponse = client
        .get(format!("{url}/v1/topology"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get topology")
        .json()
        .await
        .expect("topology json");
    let topo_ws = topo
        .workspaces
        .iter()
        .find(|w| w.mission_id.as_str() == mid)
        .expect("topo workspace");
    assert_eq!(topo_ws.files.len(), 3);
    assert!(
        topo_ws.folders.contains(&"reports".to_string())
            && topo_ws.folders.contains(&"ui/cards".to_string()),
        "topology workspace must include synced and created folders: {:?}",
        topo_ws.folders
    );
    let topo_html = topo_ws
        .files
        .iter()
        .find(|f| f.path == "pulse-card.html")
        .expect("topo html file");
    assert_eq!(topo_html.read_by, vec!["Pulse".to_string()]);

    let page1: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={mid}&limit=20"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("page1")
        .json()
        .await
        .expect("page1 json");
    assert_eq!(page1.messages.len(), 20);
    assert!(page1.has_more);
    assert_eq!(page1.messages.first().unwrap().body, "Message number 36");
    assert_eq!(page1.messages.last().unwrap().body, "Message number 55");

    let page2: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={mid}&limit=20&before_id={}",
            page1.messages[0].id
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("page2")
        .json()
        .await
        .expect("page2 json");
    assert_eq!(page2.messages.len(), 20);
    assert!(page2.has_more);
    assert_eq!(page2.messages.first().unwrap().body, "Message number 16");
    assert_eq!(page2.messages.last().unwrap().body, "Message number 35");

    let page3: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={mid}&limit=20&before_id={}",
            page2.messages[0].id
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("page3")
        .json()
        .await
        .expect("page3 json");
    assert_eq!(page3.messages.len(), 15);
    assert!(!page3.has_more);
    assert_eq!(page3.messages.first().unwrap().body, "Message number 01");
    assert_eq!(page3.messages.last().unwrap().body, "Message number 15");
}

#[tokio::test]
async fn live_project_worker_defaults_inherit_global_override_and_reset() {
    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");

    let child = Command::new(daemon_bin)
        .args(["demo", "--listen", &listen])
        .env("CAPTAIN_OFFLINE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn captaind demo");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("http client");
    wait_for_health(&client, &url).await.expect("health");

    let alpha: helmroom_core::types::Project = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::CreateProjectRequest {
            name: "alpha-proj".to_string(),
            description: "Custom defaults project".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create alpha")
        .json()
        .await
        .expect("alpha json");
    let beta: helmroom_core::types::Project = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::CreateProjectRequest {
            name: "beta-proj".to_string(),
            description: "Global inheriting project".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create beta")
        .json()
        .await
        .expect("beta json");
    assert!(alpha.worker_defaults.is_none());
    assert!(beta.worker_defaults.is_none());

    let cap_a: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: String::new(),
            goal: "Alpha project captain".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("CapAlpha".to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: Some(alpha.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create cap_a")
        .json()
        .await
        .expect("cap_a json");
    let cap_b: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: String::new(),
            goal: "Beta project captain".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("CapBeta".to_string()),
            captain_avatar: Some("atlas".to_string()),
            project_id: Some(beta.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create cap_b")
        .json()
        .await
        .expect("cap_b json");

    let _: helmroom_core::types::WorkerDefaults = client
        .put(format!("{url}/v1/settings/worker-defaults"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Claude,
            default_model: "claude-sonnet-4-6".to_string(),
            default_reasoning: ReasoningEffort::High,
            allow_agent_override: false,
            max_concurrent_workers: Some(4),
        })
        .send()
        .await
        .expect("set global defaults")
        .json()
        .await
        .expect("global defaults json");

    let alpha_custom: helmroom_core::types::Project = client
        .put(format!(
            "{url}/v1/projects/{}/worker-defaults",
            alpha.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Gemini,
            default_model: "gemini-4-neon".to_string(),
            default_reasoning: ReasoningEffort::Xhigh,
            allow_agent_override: false,
            max_concurrent_workers: Some(2),
        })
        .send()
        .await
        .expect("set alpha defaults")
        .json()
        .await
        .expect("alpha custom json");
    let custom_def = alpha_custom
        .worker_defaults
        .expect("alpha must now carry project-specific defaults");
    assert_eq!(custom_def.default_provider, ProviderPlan::Gemini);
    assert_eq!(custom_def.default_model, "gemini-4-neon");
    assert_eq!(custom_def.default_reasoning, ReasoningEffort::Xhigh);
    assert_eq!(custom_def.max_concurrent_workers, 2);

    let tok_a: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&MintTokenRequest {
            label: "cap-a-tok".to_string(),
            role: "captain".to_string(),
            scopes: None,
            mission_id: Some(cap_a.id.clone()),
            worker_id: None,
        })
        .send()
        .await
        .expect("mint tok_a")
        .json()
        .await
        .expect("tok_a json");
    let tok_b: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&MintTokenRequest {
            label: "cap-b-tok".to_string(),
            role: "captain".to_string(),
            scopes: None,
            mission_id: Some(cap_b.id.clone()),
            worker_id: None,
        })
        .send()
        .await
        .expect("mint tok_b")
        .json()
        .await
        .expect("tok_b json");

    let w_a: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&tok_a.token)
        .json(&SpawnWorkerRequest {
            mission_id: cap_a.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("AlphaCrew".to_string()),
            avatar: None,
            title: "Alpha crew".to_string(),
            role: None,
            prompt: "Run under project alpha override".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn alpha crew")
        .json()
        .await
        .expect("w_a json");
    assert_eq!(w_a.provider, ProviderPlan::Gemini);
    assert_eq!(w_a.model, "gemini-4-neon");
    assert_eq!(w_a.reasoning_effort, ReasoningEffort::Xhigh);

    let w_b: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&tok_b.token)
        .json(&SpawnWorkerRequest {
            mission_id: cap_b.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("BetaCrew".to_string()),
            avatar: None,
            title: "Beta crew".to_string(),
            role: None,
            prompt: "Run under inherited global defaults".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn beta crew")
        .json()
        .await
        .expect("w_b json");
    assert_eq!(w_b.provider, ProviderPlan::Claude);
    assert_eq!(w_b.model, "claude-sonnet-4-6");
    assert_eq!(w_b.reasoning_effort, ReasoningEffort::High);

    let alpha_reset: helmroom_core::types::Project = client
        .delete(format!(
            "{url}/v1/projects/{}/worker-defaults",
            alpha.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("reset alpha defaults")
        .json()
        .await
        .expect("alpha reset json");
    assert!(alpha_reset.worker_defaults.is_none());

    let w_a2: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&tok_a.token)
        .json(&SpawnWorkerRequest {
            mission_id: cap_a.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("AlphaAfterReset".to_string()),
            avatar: None,
            title: "Alpha reset crew".to_string(),
            role: None,
            prompt: "Should now inherit global defaults".to_string(),
            provider: None,
            model: None,
            reasoning_effort: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn alpha after reset")
        .json()
        .await
        .expect("w_a2 json");
    assert_eq!(w_a2.provider, ProviderPlan::Claude);
    assert_eq!(w_a2.model, "claude-sonnet-4-6");
    assert_eq!(w_a2.reasoning_effort, ReasoningEffort::High);

    let alpha_unlimited: helmroom_core::types::Project = client
        .put(format!(
            "{url}/v1/projects/{}/worker-defaults",
            alpha.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Claude,
            default_model: "claude-sonnet-4-6".to_string(),
            default_reasoning: ReasoningEffort::Medium,
            allow_agent_override: true,
            max_concurrent_workers: Some(0),
        })
        .send()
        .await
        .expect("set alpha unlimited")
        .json()
        .await
        .expect("alpha unlimited json");
    assert_eq!(
        alpha_unlimited
            .worker_defaults
            .expect("unlimited defaults")
            .max_concurrent_workers,
        0,
        "max_concurrent_workers=0 must persist as unlimited without clamping up to 1"
    );
}

/// Fields of `/proc/{pid}/stat` after the command name, starting with the state.
#[cfg(target_os = "linux")]
fn proc_stat_field(pid: u32, index: usize) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(index).map(str::to_string)
}

#[cfg(not(target_os = "linux"))]
fn ps_field(pid: u32, column: &str) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", &format!("{column}="), "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    let state = proc_stat_field(pid, 0);
    #[cfg(not(target_os = "linux"))]
    let state = ps_field(pid, "stat");
    state.is_some_and(|s| !s.starts_with(['Z', 'X', 'x']))
}

fn process_group(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    let group = proc_stat_field(pid, 2);
    #[cfg(not(target_os = "linux"))]
    let group = ps_field(pid, "pgid");
    group?.parse().ok()
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_subagents_survive_captaind_kill_reattach_and_drain_queue() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let marker_dir = tmp.path().join("markers");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(&marker_dir).expect("mkdir markers");

    let claude_shim = shims_dir.join("fake-claude-durable.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

case "$prompt" in
  *"SURVIVOR_JOB"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-survivor-live"}'
    printf '%s\n' "$$" > "$CAPTAIN_TEST_MARKERS/survivor.pid.tmp"
    mv "$CAPTAIN_TEST_MARKERS/survivor.pid.tmp" "$CAPTAIN_TEST_MARKERS/survivor.pid"
    i=0
    while [ ! -f "$CAPTAIN_TEST_MARKERS/release_survivor" ] && [ "$i" -lt 200 ]; do
      sleep 0.05
      i=$((i + 1))
    done
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Survivor completed seamlessly across daemon SIGKILL"}],"usage":{"input_tokens":180,"output_tokens":45}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Survivor completed seamlessly across daemon SIGKILL","usage":{"input_tokens":180,"output_tokens":45}}'
    exit 0
    ;;
  *"FAST_WHILE_DOWN_JOB"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-fast-down"}'
    printf '%s\n' "$$" > "$CAPTAIN_TEST_MARKERS/fast.pid.tmp"
    mv "$CAPTAIN_TEST_MARKERS/fast.pid.tmp" "$CAPTAIN_TEST_MARKERS/fast.pid"
    i=0
    while [ ! -f "$CAPTAIN_TEST_MARKERS/release_fast" ] && [ "$i" -lt 200 ]; do
      sleep 0.05
      i=$((i + 1))
    done
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Finished cleanly while daemon was offline"}],"usage":{"input_tokens":120,"output_tokens":30}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Finished cleanly while daemon was offline","usage":{"input_tokens":120,"output_tokens":30}}'
    touch "$CAPTAIN_TEST_MARKERS/fast.done"
    exit 0
    ;;
  *"QUEUED_JOB"*)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-queued-drained"}'
    printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Queued crewmate drained automatically after daemon restart"}],"usage":{"input_tokens":95,"output_tokens":25}}}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Queued crewmate drained automatically after daemon restart","usage":{"input_tokens":95,"output_tokens":25}}'
    exit 0
    ;;
  *)
    printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-default-durable"}'
    printf '%s\n' '{"type":"result","is_error":false,"result":"Captain acknowledged","usage":{"input_tokens":30,"output_tokens":10}}'
    exit 0
    ;;
esac
"#,
    )
    .expect("write durable claude shim");

    let port = free_loopback_port().expect("free port");
    let url = format!("http://127.0.0.1:{port}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");
    let spawn_daemon = || -> ChildGuard {
        let child = Command::new(daemon_bin)
            .args([
                "serve",
                "--listen",
                &format!("127.0.0.1:{port}"),
                "--data-dir",
                &data_dir.display().to_string(),
            ])
            .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
            .env("CAPTAIN_TEST_MARKERS", &marker_dir)
            .env("CAPTAIN_MIN_FREE_RAM_MB", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn captaind");
        ChildGuard(child)
    };

    let mut daemon1 = spawn_daemon();
    let client = reqwest::Client::new();
    wait_for_health(&client, &url)
        .await
        .expect("daemon1 health");

    let add_acc = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Durable QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-durable-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create account");
    assert_eq!(add_acc.status(), 200);

    let _: helmroom_core::types::WorkerDefaults = client
        .put(format!("{url}/v1/settings/worker-defaults"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Claude,
            default_model: "claude-sonnet-4-6".to_string(),
            default_reasoning: ReasoningEffort::Low,
            allow_agent_override: true,
            max_concurrent_workers: Some(2),
        })
        .send()
        .await
        .expect("set max_concurrent=2")
        .json()
        .await
        .expect("defaults json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("captain".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create captain")
        .json()
        .await
        .expect("captain json");

    let spawn_crew = |name: &str, prompt: &str| {
        let client = client.clone();
        let url = url.clone();
        let mid = captain.id.clone();
        let name = name.to_string();
        let prompt = prompt.to_string();
        async move {
            let resp = client
                .post(format!("{url}/v1/workers"))
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&SpawnWorkerRequest {
                    mission_id: mid,
                    parent_worker_id: None,
                    account_id: None,
                    name: Some(name.clone()),
                    avatar: Some("scout".to_string()),
                    title: name,
                    role: None,
                    prompt,
                    provider: Some(ProviderPlan::Claude),
                    model: Some("claude-sonnet-4-6".to_string()),
                    reasoning_effort: Some(ReasoningEffort::Low),
                    sandbox_profile_id: None,
                })
                .send()
                .await
                .expect("spawn crew");
            assert_eq!(resp.status(), 200);
            resp.json::<Worker>().await.expect("worker json")
        }
    };

    let survivor = spawn_crew("Survivor", "SURVIVOR_JOB keep running across restart").await;
    let fast_down = spawn_crew("FastWhileDown", "FAST_WHILE_DOWN_JOB finish while offline").await;

    let survivor_pid_path = marker_dir.join("survivor.pid");
    let fast_pid_path = marker_dir.join("fast.pid");
    let wait_start = Instant::now();
    while (!survivor_pid_path.exists() || !fast_pid_path.exists())
        && wait_start.elapsed() < Duration::from_secs(8)
    {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        survivor_pid_path.exists() && fast_pid_path.exists(),
        "both active crewmates must start running before spawning queued third crewmate"
    );
    let survivor_pid: u32 = fs::read_to_string(&survivor_pid_path)
        .expect("read survivor pid")
        .trim()
        .parse()
        .expect("parse survivor pid");
    let fast_pid: u32 = fs::read_to_string(&fast_pid_path)
        .expect("read fast pid")
        .trim()
        .parse()
        .expect("parse fast pid");

    let queued_mate = spawn_crew("QueuedMate", "QUEUED_JOB wait for slot then drain").await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // why: SIGKILL captaind #1 directly to simulate an abrupt process kill or crash
    let _ = daemon1.0.kill();
    let _ = daemon1.0.wait();
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(
        pid_alive(survivor_pid),
        "Survivor subagent (pid {survivor_pid}) MUST remain alive after captaind SIGKILL"
    );
    assert!(
        pid_alive(fast_pid),
        "FastWhileDown subagent (pid {fast_pid}) MUST remain alive after captaind SIGKILL"
    );

    fs::write(marker_dir.join("release_fast"), b"go").expect("release fast");
    let fast_done_path = marker_dir.join("fast.done");
    let fast_wait = Instant::now();
    while !fast_done_path.exists() && fast_wait.elapsed() < Duration::from_secs(6) {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        fast_done_path.exists(),
        "FastWhileDown must complete cleanly even while captaind is completely offline"
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        pid_alive(survivor_pid),
        "Survivor subagent must still be running when captaind #2 boots"
    );

    let _daemon2 = spawn_daemon();
    wait_for_health(&client, &url)
        .await
        .expect("daemon2 health");

    let deadline_fast = Instant::now() + Duration::from_secs(8);
    let mut fast_finished = false;
    let mut last_workers: Vec<Worker> = Vec::new();
    while Instant::now() < deadline_fast {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail fast")
            .json()
            .await
            .expect("detail fast json");
        last_workers = detail.workers.clone();
        if let Some(w) = detail.workers.iter().find(|w| w.id == fast_down.id)
            && w.state == WorkerState::ReadyForReview
            && w.last_summary
                .contains("Finished cleanly while daemon was offline")
        {
            fast_finished = true;
            assert_eq!(w.session_id.as_deref(), Some("sess-fast-down"));
            assert_eq!(w.usage.input_tokens, 120);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let runs_listing: Vec<_> = fs::read_dir(data_dir.join("runs"))
        .ok()
        .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(
        fast_finished,
        "FastWhileDown reply, session_id, and usage must be ingested on captaind #2 startup; workers={last_workers:#?}, runs_dir={runs_listing:?}"
    );

    fs::write(marker_dir.join("release_survivor"), b"go").expect("release survivor");

    let deadline_all = Instant::now() + Duration::from_secs(10);
    let mut survivor_ok = false;
    let mut queued_ok = false;
    while Instant::now() < deadline_all {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail all")
            .json()
            .await
            .expect("detail all json");
        if let Some(w) = detail.workers.iter().find(|w| w.id == survivor.id)
            && w.state == WorkerState::ReadyForReview
            && w.last_summary
                .contains("Survivor completed seamlessly across daemon SIGKILL")
        {
            survivor_ok = true;
            assert_eq!(w.session_id.as_deref(), Some("sess-survivor-live"));
            assert_eq!(w.usage.input_tokens, 180);
        }
        if let Some(w) = detail.workers.iter().find(|w| w.id == queued_mate.id)
            && w.state == WorkerState::ReadyForReview
            && w.last_summary
                .contains("Queued crewmate drained automatically after daemon restart")
        {
            queued_ok = true;
            assert_eq!(w.session_id.as_deref(), Some("sess-queued-drained"));
            assert_eq!(w.usage.input_tokens, 95);
        }
        if survivor_ok && queued_ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        survivor_ok,
        "Survivor must reattach live after captaind SIGKILL and finish in ReadyForReview"
    );
    assert!(
        queued_ok,
        "QueuedMate must persist across captaind SIGKILL and automatically drain after restart"
    );

    let survivor_chat: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={}&worker_id={}",
            captain.id.as_str(),
            survivor.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("survivor chat")
        .json()
        .await
        .expect("survivor chat json");
    assert!(
        survivor_chat.messages.iter().any(|m| m
            .body
            .contains("Survivor completed seamlessly across daemon SIGKILL")),
        "Survivor chat reply must be saved to chat history"
    );

    let runs_dir = data_dir.join("runs");
    if runs_dir.is_dir() {
        let leftovers: Vec<_> = fs::read_dir(&runs_dir)
            .expect("read runs dir")
            .flatten()
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary detached run files must be cleaned up after completion; found {leftovers:?}"
        );
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_crashed_subagent_auto_resumes_from_persisted_session_without_failing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let marker_dir = tmp.path().join("markers");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(&marker_dir).expect("mkdir markers");

    let claude_shim = shims_dir.join("fake-claude-reboot.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
resume_id=""
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    --resume)
      resume_id="${2:-}"
      shift 2
      ;;
    --)
      shift
      prompt="$*"
      break
      ;;
    *)
      shift
      ;;
  esac
done

if [ "$resume_id" = "sess-crash-resume-42" ]; then
  printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-crash-resume-42"}'
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Resumed cleanly from persisted session after abrupt reboot"}],"usage":{"input_tokens":88,"output_tokens":22}}}'
  printf '%s\n' '{"type":"result","is_error":false,"result":"Resumed cleanly from persisted session after abrupt reboot","usage":{"input_tokens":88,"output_tokens":22}}'
  exit 0
fi

printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-crash-resume-42"}'
printf '%s\n' "$$" > "$CAPTAIN_TEST_MARKERS/crash.pid.tmp"
mv "$CAPTAIN_TEST_MARKERS/crash.pid.tmp" "$CAPTAIN_TEST_MARKERS/crash.pid"
sleep 30
exit 0
"#,
    )
    .expect("write reboot claude shim");

    let port = free_loopback_port().expect("free port");
    let url = format!("http://127.0.0.1:{port}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");
    let spawn_daemon = || -> ChildGuard {
        let child = Command::new(daemon_bin)
            .args([
                "serve",
                "--listen",
                &format!("127.0.0.1:{port}"),
                "--data-dir",
                &data_dir.display().to_string(),
            ])
            .env("CAPTAIN_CLAUDE_BIN", &claude_shim)
            .env("CAPTAIN_TEST_MARKERS", &marker_dir)
            .env("CAPTAIN_MIN_FREE_RAM_MB", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn captaind");
        ChildGuard(child)
    };

    let mut daemon1 = spawn_daemon();
    let client = reqwest::Client::new();
    wait_for_health(&client, &url)
        .await
        .expect("daemon1 health");

    let _ = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Reboot QA".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-reboot-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create account");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("George".to_string()),
            captain_avatar: Some("captain".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create captain")
        .json()
        .await
        .expect("captain json");

    let crash_mate: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            account_id: None,
            name: Some("CrashMate".to_string()),
            avatar: Some("scout".to_string()),
            title: "CrashMate".to_string(),
            role: None,
            prompt: "Long running task interrupted by reboot".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn crash mate")
        .json()
        .await
        .expect("crash mate json");

    let crash_pid_path = marker_dir.join("crash.pid");
    let wait_start = Instant::now();
    while !crash_pid_path.exists() && wait_start.elapsed() < Duration::from_secs(8) {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(crash_pid_path.exists(), "CrashMate must start running");
    let crash_pid: u32 = fs::read_to_string(&crash_pid_path)
        .expect("read crash pid")
        .trim()
        .parse()
        .expect("parse crash pid");

    // why: wait until immediate SessionStarted persistence commits sess-crash-resume-42 to SQLite before simulating reboot
    let sess_wait = Instant::now();
    let mut session_persisted = false;
    while sess_wait.elapsed() < Duration::from_secs(5) {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail pre-crash")
            .json()
            .await
            .expect("detail pre-crash json");
        if detail.workers.iter().any(|w| {
            w.id == crash_mate.id && w.session_id.as_deref() == Some("sess-crash-resume-42")
        }) {
            session_persisted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        session_persisted,
        "session_id must persist immediately on SessionStarted before turn exits"
    );

    let pgrp = process_group(crash_pid).expect("process group of the crashed crewmate");

    let _ = daemon1.0.kill();
    let _ = daemon1.0.wait();
    // why: SIGKILL the entire detached runner process group to simulate a hard machine reboot or OOM with no .exit file
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pgrp}")])
        .status();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let _daemon2 = spawn_daemon();
    wait_for_health(&client, &url)
        .await
        .expect("daemon2 health");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut recovered_ok = false;
    while Instant::now() < deadline {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail recovered")
            .json()
            .await
            .expect("detail recovered json");
        if let Some(w) = detail.workers.iter().find(|w| w.id == crash_mate.id) {
            assert_ne!(
                w.state,
                WorkerState::Failed,
                "interrupted crewmate must auto-resume instead of failing"
            );
            if w.state == WorkerState::ReadyForReview
                && w.last_summary
                    .contains("Resumed cleanly from persisted session after abrupt reboot")
            {
                recovered_ok = true;
                assert_eq!(w.session_id.as_deref(), Some("sess-crash-resume-42"));
                assert_eq!(w.usage.input_tokens, 88);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        recovered_ok,
        "CrashMate must auto-resume from its immediately persisted session_id after abrupt reboot/OOM"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_per_account_cli_command_and_config_dir_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let fake_home = tmp.path().join("home");
    let claude_1 = fake_home.join(".claude-1");
    let claude_2 = fake_home.join(".claude-2");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(&claude_1).expect("mkdir .claude-1");
    fs::create_dir_all(&claude_2).expect("mkdir .claude-2");
    fs::write(
        claude_1.join(".claude.json"),
        r#"{"hasCompletedOnboarding":true,"mcpServers":{"seat1_mcp":{"type":"http"}}}"#,
    )
    .expect("seed seat1 claude.json");
    fs::write(
        claude_2.join(".claude.json"),
        r#"{"hasCompletedOnboarding":true,"mcpServers":{"seat2_mcp":{"type":"http"}}}"#,
    )
    .expect("seed seat2 claude.json");

    let shim_1 = shims_dir.join("claude-acc1");
    write_executable(
        &shim_1,
        r#"#!/bin/sh
set -eu
if [ -n "${CLAUDE_CONFIG_DIR:-}" ]; then
  echo "CLAUDE_CONFIG_DIR was unexpectedly pre-set to $CLAUDE_CONFIG_DIR for claude-acc1" >&2
  exit 2
fi
export CLAUDE_CONFIG_DIR="$HOME/.claude-1"
if ! grep -q '"seat1_mcp"' "$CLAUDE_CONFIG_DIR/.claude.json"; then
  echo "seat1 MCP config missing in $CLAUDE_CONFIG_DIR/.claude.json" >&2
  exit 3
fi
printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-acc1-ok"}'
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"Ran via claude-acc1 dir=%s cli=%s"}],"usage":{"input_tokens":50,"output_tokens":12}}}\n' "$(basename "$CLAUDE_CONFIG_DIR")" "${CAPTAIN_ACCOUNT_CLI:-}"
printf '{"type":"result","is_error":false,"result":"Ran via claude-acc1 dir=%s cli=%s","usage":{"input_tokens":50,"output_tokens":12}}\n' "$(basename "$CLAUDE_CONFIG_DIR")" "${CAPTAIN_ACCOUNT_CLI:-}"
exit 0
"#,
    )
    .expect("write claude-acc1 shim");

    let shim_2 = shims_dir.join("claude-acc2");
    write_executable(
        &shim_2,
        r#"#!/bin/sh
set -eu
if [ "${CLAUDE_CONFIG_DIR:-}" != "$HOME/.claude-2" ]; then
  echo "expected CLAUDE_CONFIG_DIR=$HOME/.claude-2 got ${CLAUDE_CONFIG_DIR:-unset}" >&2
  exit 2
fi
if ! grep -q '"seat2_mcp"' "$CLAUDE_CONFIG_DIR/.claude.json"; then
  echo "seat2 MCP config overwritten or missing" >&2
  exit 3
fi
printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-acc2-ok"}'
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"Ran via claude-acc2 dir=%s cli=%s"}],"usage":{"input_tokens":60,"output_tokens":15}}}\n' "$(basename "$CLAUDE_CONFIG_DIR")" "${CAPTAIN_ACCOUNT_CLI:-}"
printf '{"type":"result","is_error":false,"result":"Ran via claude-acc2 dir=%s cli=%s","usage":{"input_tokens":60,"output_tokens":15}}\n' "$(basename "$CLAUDE_CONFIG_DIR")" "${CAPTAIN_ACCOUNT_CLI:-}"
exit 0
"#,
    )
    .expect("write claude-acc2 shim");

    let port = free_loopback_port().expect("free port");
    let url = format!("http://127.0.0.1:{port}");
    let daemon_bin = env!("CARGO_BIN_EXE_helmroomd");
    let custom_path = format!("{}:/usr/bin:/bin", shims_dir.display());
    let _daemon = ChildGuard(
        Command::new(daemon_bin)
            .args([
                "serve",
                "--listen",
                &format!("127.0.0.1:{port}"),
                "--data-dir",
                &data_dir.display().to_string(),
            ])
            .env("HOME", &fake_home)
            .env("PATH", &custom_path)
            .env_remove("HELMROOM_CLAUDE_BIN")
            .env_remove("CAPTAIN_CLAUDE_BIN")
            .env("CAPTAIN_MIN_FREE_RAM_MB", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn captaind"),
    );

    let client = reqwest::Client::new();
    wait_for_health(&client, &url).await.expect("health");

    let bad_cmd = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Bad Cmd".to_string(),
            auth_method: "cli_wrapper".to_string(),
            workspace_ref: String::new(),
            cli_command: "claude-acc1; touch /tmp/pwn".to_string(),
            config_dir: String::new(),
            env_var_name: String::new(),
            secret_value: String::new(),
            is_default: false,
        })
        .send()
        .await
        .expect("bad cmd request");
    assert_eq!(
        bad_cmd.status(),
        StatusCode::BAD_REQUEST,
        "shell metacharacters in cli_command must be rejected"
    );

    let acc1: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Acc 1".to_string(),
            auth_method: "cli_wrapper".to_string(),
            workspace_ref: String::new(),
            cli_command: "claude-acc1".to_string(),
            config_dir: String::new(),
            env_var_name: String::new(),
            secret_value: String::new(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc1")
        .json()
        .await
        .expect("acc1 json");
    assert_eq!(acc1.cli_command, "claude-acc1");
    assert_eq!(acc1.auth_method, "cli_wrapper");

    let acc2_initial: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Acc 2".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-seat2-test".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("create acc2")
        .json()
        .await
        .expect("acc2 json");

    let acc2: helmroom_core::types::ProviderAccount = client
        .patch(format!("{url}/v1/accounts/{}", acc2_initial.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&helmroom_core::contract::UpdateAccountRequest {
            label: Some("Acc 2 Shim".to_string()),
            cli_command: Some("claude-acc2".to_string()),
            config_dir: Some("~/.claude-2".to_string()),
            enabled: None,
            is_default: None,
        })
        .send()
        .await
        .expect("patch acc2")
        .json()
        .await
        .expect("acc2 patched json");
    assert_eq!(acc2.label, "Acc 2 Shim");
    assert_eq!(acc2.cli_command, "claude-acc2");
    assert_eq!(acc2.config_dir, "~/.claude-2");

    let providers: ProvidersResponse = client
        .get(format!("{url}/v1/providers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("providers")
        .json()
        .await
        .expect("providers json");
    let claude_status = providers
        .providers
        .iter()
        .find(|p| p.plan == ProviderPlan::Claude)
        .expect("claude status");
    assert!(
        claude_status.available,
        "Claude must be reported available via per-account cli_command even without plain `claude` on PATH"
    );

    let usage: helmroom_core::contract::PlanUsageResponse = client
        .get(format!("{url}/v1/usage"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("usage")
        .json()
        .await
        .expect("usage json");
    let claude_plan = usage
        .plans
        .iter()
        .find(|p| p.plan == ProviderPlan::Claude)
        .expect("claude usage plan");
    assert!(
        claude_plan
            .accounts
            .iter()
            .any(|a| a.id == acc1.id && a.cli_command == "claude-acc1")
    );
    assert!(
        claude_plan
            .accounts
            .iter()
            .any(|a| a.id == acc2.id && a.cli_command == "claude-acc2")
    );

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: Some(acc1.id.clone()),
            captain_name: Some("George".to_string()),
            captain_avatar: Some("captain".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create captain")
        .json()
        .await
        .expect("captain json");

    let w1: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            account_id: Some(acc1.id.clone()),
            name: Some("SeatOne".to_string()),
            avatar: Some("scout".to_string()),
            title: "SeatOne".to_string(),
            role: None,
            prompt: "Run on claude-acc1".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn w1")
        .json()
        .await
        .expect("w1 json");

    let w2: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            account_id: Some(acc2.id.clone()),
            name: Some("SeatTwo".to_string()),
            avatar: Some("scout".to_string()),
            title: "SeatTwo".to_string(),
            role: None,
            prompt: "Run on claude-acc2".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn w2")
        .json()
        .await
        .expect("w2 json");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut w1_ok = false;
    let mut w2_ok = false;
    let mut last_workers = Vec::new();
    while Instant::now() < deadline {
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail")
            .json()
            .await
            .expect("detail json");
        last_workers = detail.workers.clone();
        if let Some(w) = detail.workers.iter().find(|w| w.id == w1.id)
            && w.state == WorkerState::ReadyForReview
            && w.last_summary.contains("Ran via claude-acc1")
            && w.last_summary.contains(".claude-1")
            && w.last_summary.contains("cli=claude-acc1")
        {
            w1_ok = true;
        }
        if let Some(w) = detail.workers.iter().find(|w| w.id == w2.id)
            && w.state == WorkerState::ReadyForReview
            && w.last_summary.contains("Ran via claude-acc2")
            && w.last_summary.contains(".claude-2")
            && w.last_summary.contains("cli=claude-acc2")
        {
            w2_ok = true;
        }
        if w1_ok && w2_ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        w1_ok,
        "SeatOne must execute claude-acc1 with CLAUDE_CONFIG_DIR unset so the wrapper loads ~/.claude-1 MCPs; workers={last_workers:#?}"
    );
    assert!(
        w2_ok,
        "SeatTwo must execute claude-acc2 with explicit CLAUDE_CONFIG_DIR=~/.claude-2 preserving its MCPs; workers={last_workers:#?}"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_turn_queue_nonclobber_cancel_and_workspace_scan_pruning() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let slow_claude = shims_dir.join("claude-slow-cancel");
    write_executable(
        &slow_claude,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"type":"system","subtype":"init","session_id":"sess-live-cancel-1"}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}'
printf '%s\n' 'Compiling workspace crate...' >&2
sleep 30
printf '%s\n' '{"type":"result","is_error":false,"result":"late reply","usage":{"input_tokens":10,"output_tokens":5}}'
exit 0
"#,
    )
    .expect("write slow claude shim");

    let store = Arc::new(CaptainStore::open(data_dir.join("helmroom.db")).expect("open store"));
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        "http://127.0.0.1:1".to_string(),
    ));
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: "127.0.0.1:0".parse().expect("addr"),
                data_dir: data_dir.clone(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("app state"),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let _acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "SlowSeat".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: slow_claude.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-slow-seat".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc")
        .json()
        .await
        .expect("acc json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("SwarmCheck".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "SwarmCheck".to_string(),
            goal: "Verify live liveness and cancel".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    let shared_dir = store.shared_workspace_dir(&captain.id);
    fs::create_dir_all(shared_dir.join("repos/app/target/debug")).expect("mkdir target");
    fs::create_dir_all(shared_dir.join("repos/app/node_modules/pkg")).expect("mkdir node_modules");
    fs::write(shared_dir.join("repos/app/target/debug/blob.o"), "ignored").expect("write target");
    fs::write(
        shared_dir.join("repos/app/node_modules/pkg/index.js"),
        "ignored",
    )
    .expect("write node_modules");
    fs::write(shared_dir.join("notes.md"), "# Shared plan").expect("write notes");

    let detail_ws: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get mission")
        .json()
        .await
        .expect("detail json");
    let paths: Vec<&str> = detail_ws
        .shared_files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert!(
        paths.contains(&"notes.md"),
        "top-level shared file must appear: {paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|p| p.contains("target/") || p.contains("node_modules/")),
        "build/dependency directories must be pruned from workspace scans: {paths:?}"
    );

    let send1 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Start long task".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send1");
    assert!(send1.status().is_success());

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut active_pid: Option<u32> = None;
    let mut saw_preview = false;
    while Instant::now() < deadline {
        let d: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("poll active")
            .json()
            .await
            .expect("poll active json");
        if let Some(st) = d.captain_run_state
            && st.phase == "tool"
            && st.pid.is_some()
            && st.pid_alive == Some(true)
            && st.last_activity_at.is_some()
        {
            active_pid = st.pid;
            saw_preview = st
                .last_output_preview
                .as_deref()
                .is_some_and(|p| p.contains("Bash") || p.contains("Compiling"));
            if saw_preview {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let running_pid = active_pid.expect("Captain turn must reach live tool phase with active PID");
    assert!(saw_preview, "live output/stderr preview must be populated");

    let send2 = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Queued follow-up message".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send2");
    assert!(send2.status().is_success());

    let d_queued: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("poll queued")
        .json()
        .await
        .expect("poll queued json");
    let st_queued = d_queued.captain_run_state.expect("run state present");
    assert_eq!(
        st_queued.phase, "tool",
        "queued follow-up must NOT clobber active turn phase back to 'starting'"
    );
    assert_eq!(
        st_queued.pid,
        Some(running_pid),
        "queued follow-up must preserve active turn PID"
    );
    assert!(
        st_queued.queued_turns >= 1,
        "queued_turns must reflect follow-up message waiting behind active turn: {st_queued:#?}"
    );

    let cancel_res = client
        .post(format!(
            "{url}/v1/missions/{}/cancel-turn",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cancel turn");
    assert!(cancel_res.status().is_success());
    let cancel_json: serde_json::Value = cancel_res.json().await.expect("cancel json");
    assert_eq!(cancel_json["cancelled"], serde_json::json!(true));
    assert_eq!(cancel_json["run_state"]["phase"], serde_json::json!("idle"));
    assert_eq!(
        cancel_json["run_state"]["queued_turns"],
        serde_json::json!(0)
    );

    let after_cancel: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("after cancel")
        .json()
        .await
        .expect("after cancel json");
    assert_eq!(
        after_cancel
            .captain_run_state
            .as_ref()
            .map(|s| s.phase.as_str()),
        Some("idle")
    );
    srv.abort();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_coalesced_inbox_priority_clear_deliver_and_bg_unstick() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("invocations.log");
    let fake_cli = tmp.path().join("fake-bg-cli");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
LOG_FILE="{}"
ARGS="$*"
FLAT="${{ARGS//$'\n'/ }}"
printf 'CALL|%s\n' "$FLAT" >> "$LOG_FILE"
if [[ "$ARGS" == *"HOLD_TURN_1"* ]]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-bg-1"}}'
  echo '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"run_command","input":{{"cmd":"sleep 30"}}}}]}}}}'
  echo 'root agent idle; waiting for 1 background task(s) to finish' >&2
  echo '{{"type":"result","subtype":"success","session_id":"sess-bg-1","result":"Harvested reply from turn 1"}}'
  sleep 30
  exit 0
fi
if [[ "$ARGS" == *"HOLD_TURN_2"* ]]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-bg-2"}}'
  echo '{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"run_command","input":{{"cmd":"sleep 30"}}}}]}}}}'
  sleep 30
  exit 0
fi
echo '{{"type":"system","subtype":"init","session_id":"sess-bg-final"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-bg-final","result":"COALESCED_OK"}}'
"#,
        log_path.display()
    );
    write_executable(&fake_cli, &script).expect("write fake bg cli");

    let db_path = tmp.path().join("captain.db");
    let store = Arc::new(CaptainStore::open(&db_path).expect("open store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        url.clone(),
    ));
    supervisor.set_bg_idle_timeouts(1, 10);
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let _acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "BgSeat".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: fake_cli.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-bg-seat".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc")
        .json()
        .await
        .expect("acc json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("SwarmQueue".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "SwarmQueue".to_string(),
            goal: "Verify coalescing inbox and bg-task unstick".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HOLD_TURN_1".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send1")
            .status()
            .is_success()
    );

    let mut saw_waiting_bg = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("poll")
            .json()
            .await
            .expect("poll json");
        if let Some(st) = detail.captain_run_state
            && st.phase == "waiting_bg"
            && st.waiting_on_background
        {
            saw_waiting_bg = true;
            break;
        }
    }
    assert!(
        saw_waiting_bg,
        "Captain must detect 'root agent idle; waiting for 1 background task(s)' and enter waiting_bg"
    );

    let ws = captain.workspace_id.clone();
    supervisor.queue_captain_crew_report(
        ws.clone(),
        captain.id.clone(),
        "w-alpha".to_string(),
        "Alpha".to_string(),
        helmroom_server::supervisor::CrewReportKind::TurnCompleted,
        "Alpha initial update".to_string(),
    );
    supervisor.queue_captain_crew_report(
        ws.clone(),
        captain.id.clone(),
        "w-alpha".to_string(),
        "Alpha".to_string(),
        helmroom_server::supervisor::CrewReportKind::ExplicitMessage,
        "Alpha explicit deduped update".to_string(),
    );
    supervisor.queue_captain_crew_report(
        ws.clone(),
        captain.id.clone(),
        "w-beta".to_string(),
        "Beta".to_string(),
        helmroom_server::supervisor::CrewReportKind::Failed,
        "Beta failed build".to_string(),
    );
    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HUMAN_PRIORITY_PING".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send human")
            .status()
            .is_success()
    );

    let snap_before: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("snap")
        .json()
        .await
        .expect("snap json");
    let st_snap = snap_before.captain_run_state.expect("run state");
    assert_eq!(st_snap.queued_human_turns, 1);
    assert_eq!(
        st_snap.queued_auto_turns, 2,
        "duplicate updates from w-alpha must coalesce in-place"
    );
    assert_eq!(
        st_snap.queued_items.first().map(|i| i.kind),
        Some(helmroom_core::types::QueuedTurnKind::Human),
        "human message must be ordered first in queued_items"
    );

    let mut auto_unstuck_done = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let chat: serde_json::Value = client
            .get(format!("{url}/v1/chat?mission_id={}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("chat")
            .json()
            .await
            .expect("chat json");
        let msgs = chat["messages"].as_array().cloned().unwrap_or_default();
        let has_harvested = msgs.iter().any(|m| {
            m["body"]
                .as_str()
                .is_some_and(|b| b.contains("Harvested reply from turn 1"))
        });
        let has_coalesced = msgs.iter().any(|m| {
            m["body"]
                .as_str()
                .is_some_and(|b| b.contains("COALESCED_OK"))
        });
        if has_harvested && has_coalesced {
            auto_unstuck_done = true;
            break;
        }
    }
    assert!(
        auto_unstuck_done,
        "auto-unstick must harvest turn 1 reply and immediately deliver the coalesced inbox"
    );

    let log_text = fs::read_to_string(&log_path).expect("read log");
    let calls: Vec<&str> = log_text.lines().collect();
    assert_eq!(
        calls.len(),
        2,
        "3 crew reports + 1 human ping must execute as ONE coalesced turn (2 total CLI calls, not 5): {calls:?}"
    );
    let call2 = calls[1];
    let human_pos = call2
        .find("HUMAN_PRIORITY_PING")
        .expect("human ping in coalesced turn");
    let beta_pos = call2
        .find("Beta failed build")
        .expect("beta failure in coalesced turn");
    assert!(
        human_pos < beta_pos,
        "human message must appear ABOVE crewmate updates in coalesced prompt: {call2}"
    );
    assert!(
        call2.contains("Alpha explicit deduped update") && !call2.contains("Alpha initial update"),
        "deduped crewmate report must keep explicit message over silent completion: {call2}"
    );
    assert!(
        call2.contains("sess-bg-1"),
        "late command construction must pick up fresh session_id from turn 1: {call2}"
    );

    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HOLD_TURN_2".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send hold2")
            .status()
            .is_success()
    );
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("poll2")
            .json()
            .await
            .expect("poll2 json");
        if detail
            .captain_run_state
            .as_ref()
            .is_some_and(|s| s.phase == "tool" && s.pid.is_some())
        {
            break;
        }
    }

    supervisor.queue_captain_crew_report(
        ws.clone(),
        captain.id.clone(),
        "w-gamma".to_string(),
        "Gamma".to_string(),
        helmroom_server::supervisor::CrewReportKind::TurnCompleted,
        "Gamma noisy update".to_string(),
    );
    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "INTERRUPT_DELIVER_NOW".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send interrupt")
            .status()
            .is_success()
    );

    let clear_res: serde_json::Value = client
        .post(format!(
            "{url}/v1/missions/{}/cancel-turn",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&serde_json::json!({ "mode": "clear_auto_backlog" }))
        .send()
        .await
        .expect("clear backlog")
        .json()
        .await
        .expect("clear json");
    assert_eq!(clear_res["run_state"]["phase"], serde_json::json!("tool"));
    assert_eq!(
        clear_res["run_state"]["queued_human_turns"],
        serde_json::json!(1)
    );
    assert_eq!(
        clear_res["run_state"]["queued_auto_turns"],
        serde_json::json!(0)
    );

    let deliver_res: serde_json::Value = client
        .post(format!(
            "{url}/v1/missions/{}/cancel-turn",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&serde_json::json!({ "mode": "deliver_queued" }))
        .send()
        .await
        .expect("deliver queued")
        .json()
        .await
        .expect("deliver json");
    assert_eq!(deliver_res["cancelled"], serde_json::json!(true));

    let mut delivered_interrupt = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let log_now = fs::read_to_string(&log_path).unwrap_or_default();
        if log_now.contains("INTERRUPT_DELIVER_NOW") {
            assert!(
                !log_now.contains("Gamma noisy update"),
                "cleared automated backlog must not be sent after clear_auto_backlog"
            );
            delivered_interrupt = true;
            break;
        }
    }
    assert!(
        delivered_interrupt,
        "deliver_queued must kill active turn and immediately deliver kept human message"
    );

    let del_res: serde_json::Value = client
        .delete(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete captain")
        .json()
        .await
        .expect("delete json");
    assert_eq!(del_res["deleted"], serde_json::json!(true));
    let gone = client
        .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("get deleted captain");
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    srv.abort();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_claude_end_turn_and_post_result_hang_auto_finalizes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_claude = tmp.path().join("fake-hung-claude");
    let script = r#"#!/usr/bin/env bash
set -euo pipefail
ARGS="$*"
if [[ "$ARGS" == *"TEST_END_TURN_HANG"* ]]; then
  echo '{"type":"system","subtype":"init","session_id":"sess-endturn-1"}'
  echo '{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"Finished cleanly before CLI hung"}]}}'
  sleep 30
  exit 0
fi
if [[ "$ARGS" == *"TEST_POST_RESULT_HANG"* ]]; then
  echo '{"type":"system","subtype":"init","session_id":"sess-endturn-1"}'
  echo '{"type":"result","subtype":"success","session_id":"sess-endturn-1","result":"Result frame arrived before MCP teardown hung"}'
  sleep 30
  exit 0
fi
echo '{"type":"result","subtype":"success","session_id":"sess-endturn-1","result":"FOLLOWUP_UNBLOCKED"}'
"#;
    write_executable(&fake_claude, script).expect("write fake claude");

    let db_path = tmp.path().join("captain.db");
    let store = Arc::new(CaptainStore::open(&db_path).expect("open store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        url.clone(),
    ));
    supervisor.set_post_turn_grace_secs(1, 1);
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let _acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "HungClaude".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: fake_claude.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-hung".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc")
        .json()
        .await
        .expect("acc json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("EndTurnGuard".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "EndTurnGuard".to_string(),
            goal: "Auto-finalize hung Claude CLIs".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "TEST_END_TURN_HANG".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send1")
            .status()
            .is_success()
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "TEST_POST_RESULT_HANG".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send2")
            .status()
            .is_success()
    );

    let mut both_harvested = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let chat: serde_json::Value = client
            .get(format!("{url}/v1/chat?mission_id={}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("chat")
            .json()
            .await
            .expect("chat json");
        let msgs = chat["messages"].as_array().cloned().unwrap_or_default();
        let has_end_turn = msgs.iter().any(|m| {
            m["body"]
                .as_str()
                .is_some_and(|b| b.contains("Finished cleanly before CLI hung"))
        });
        let has_post_res = msgs.iter().any(|m| {
            m["body"]
                .as_str()
                .is_some_and(|b| b.contains("Result frame arrived before MCP teardown hung"))
        });
        if has_end_turn && has_post_res {
            both_harvested = true;
            break;
        }
    }
    assert!(
        both_harvested,
        "Captain must auto-finalize both post-end_turn hangs and post-result hangs and unblock queued turns"
    );
    srv.abort();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_waterfall_spawn_assign_cycle_guard_and_parent_notification() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("worker-logs");
    fs::create_dir_all(&logs_dir).expect("create logs dir");
    let fake_claude = tmp.path().join("fake-waterfall-claude");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
WHO="${{CAPTAIN_CREWMATE_ID:-captain}}"
LOG="{logs}/${{WHO}}.log"
printf "=== TURN ===\n%s\n" "$*" >> "$LOG"
echo '{{"type":"system","subtype":"init","session_id":"sess-wf-'"$WHO"'"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-wf-'"$WHO"'","result":"ACK_'"$WHO"'"}}'
"#,
        logs = logs_dir.display()
    );
    write_executable(&fake_claude, &script).expect("write fake claude");

    let db_path = tmp.path().join("captain.db");
    let store = Arc::new(CaptainStore::open(&db_path).expect("open store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        url.clone(),
    ));
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let _acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "WaterfallClaude".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: fake_claude.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-wf".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc")
        .json()
        .await
        .expect("acc json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("Admiral".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "Waterfall Fleet".to_string(),
            goal: "Verify waterfall spawn, reassign, and notifications".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    let op = Principal::operator(WorkspaceId::default_workspace(), "operator:test");
    let (_, captain_token) = store
        .mint_token(
            &op,
            "captain-wf",
            ActorType::Captain,
            &format!("captain:{}", captain.id.as_str()),
            Some(&captain.id),
            None,
            Scope::captain_scopes(),
            Some(3600),
        )
        .expect("mint captain token");

    let lead: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            name: Some("Lead".to_string()),
            avatar: None,
            title: "Branch lead".to_string(),
            role: None,
            prompt: "Coordinate branch A".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn lead")
        .json()
        .await
        .expect("lead json");
    assert_eq!(lead.depth, 1);

    let sibling: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            name: Some("Sibling".to_string()),
            avatar: None,
            title: "Branch B lead".to_string(),
            role: None,
            prompt: "Coordinate branch B".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn sibling")
        .json()
        .await
        .expect("sibling json");
    assert_eq!(sibling.depth, 1);

    let lead_log = logs_dir.join(format!("{}.log", lead.id.as_str()));
    let sibling_log = logs_dir.join(format!("{}.log", sibling.id.as_str()));
    for _ in 0..50 {
        if lead_log.exists() && sibling_log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    let helper: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: Some(lead.id.clone()),
            name: Some("Helper".to_string()),
            avatar: None,
            title: "Assigned specialist".to_string(),
            role: None,
            prompt: "Support Lead directly".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn helper under lead")
        .json()
        .await
        .expect("helper json");
    assert_eq!(helper.parent_worker_id.as_ref(), Some(&lead.id));
    assert_eq!(helper.depth, 2);

    let helper_log = logs_dir.join(format!("{}.log", helper.id.as_str()));
    let mut lead_notified = false;
    let mut helper_briefed_parent = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let ltxt = fs::read_to_string(&lead_log).unwrap_or_default();
        let htxt = fs::read_to_string(&helper_log).unwrap_or_default();
        if ltxt.contains("[Crewmate assignment from Admiral]") && ltxt.contains(helper.id.as_str())
        {
            lead_notified = true;
        }
        if htxt.contains(&format!("parent: \"Lead\" (id: {})", lead.id.as_str()))
            && htxt.contains("helmroom crewmate assign")
        {
            helper_briefed_parent = true;
        }
        if lead_notified && helper_briefed_parent {
            break;
        }
    }
    assert!(
        lead_notified,
        "Lead must be auto-notified when Captain spawns Helper directly under Lead"
    );
    assert!(
        helper_briefed_parent,
        "Helper system prompt must identify Lead's crewmate ID and document helmroom crewmate assign"
    );

    let lead_chat: ListChatResponse = client
        .get(format!(
            "{url}/v1/chat?mission_id={}&worker_id={}",
            captain.id.as_str(),
            lead.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("lead chat")
        .json()
        .await
        .expect("lead chat json");
    assert!(
        lead_chat.messages.iter().any(|m| {
            m.relation == ChatRelation::ParentChild && m.body.contains(helper.id.as_str())
        }),
        "Lead chat room must record visible parent_child assignment notice for Helper"
    );

    let (_, lead_token) = store
        .mint_token(
            &op,
            "lead-wf",
            ActorType::Worker,
            &format!("worker:{}", lead.id.as_str()),
            Some(&captain.id),
            Some(&lead.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint lead token");

    let sub: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: Some(lead.id.clone()),
            name: Some("Sub".to_string()),
            avatar: None,
            title: "Sub lead".to_string(),
            role: None,
            prompt: "Own sub-task".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("lead spawns sub")
        .json()
        .await
        .expect("sub json");
    assert_eq!(sub.depth, 2);

    let sub_log = logs_dir.join(format!("{}.log", sub.id.as_str()));
    for _ in 0..50 {
        if sub_log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    let leaf_resp = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: Some(sub.id.clone()),
            name: Some("Leaf".to_string()),
            avatar: None,
            title: "Waterfall depth-3 leaf".to_string(),
            role: None,
            prompt: "Support Sub directly".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("lead waterfall-spawns leaf under sub");
    assert_eq!(leaf_resp.status(), StatusCode::OK);
    let leaf: Worker = leaf_resp.json().await.expect("leaf json");
    assert_eq!(leaf.parent_worker_id.as_ref(), Some(&sub.id));
    assert_eq!(leaf.depth, 3);

    let mut sub_notified_leaf = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let stxt = fs::read_to_string(&sub_log).unwrap_or_default();
        if stxt.contains("[Crewmate assignment from Lead]") && stxt.contains(leaf.id.as_str()) {
            sub_notified_leaf = true;
            break;
        }
    }
    assert!(
        sub_notified_leaf,
        "Sub must be auto-notified when ancestor Lead waterfall-spawns Leaf under Sub"
    );

    let bad_sibling_spawn = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: Some(sibling.id.clone()),
            name: Some("Sneaky".to_string()),
            avatar: None,
            title: "Cross-branch attempt".to_string(),
            role: None,
            prompt: "Should fail".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("cross-branch spawn");
    assert_eq!(bad_sibling_spawn.status(), StatusCode::FORBIDDEN);

    let bad_captain_spawn = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            name: Some("RootSneak".to_string()),
            avatar: None,
            title: "Root spoof attempt".to_string(),
            role: None,
            prompt: "Should fail".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("root spoof spawn");
    assert_eq!(bad_captain_spawn.status(), StatusCode::FORBIDDEN);

    let bad_lead_reassign_sibling = client
        .post(format!("{url}/v1/workers/{}/assign", sibling.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&ReassignWorkerRequest {
            parent_worker_id: Some(lead.id.clone()),
        })
        .send()
        .await
        .expect("lead reassign sibling");
    assert_eq!(bad_lead_reassign_sibling.status(), StatusCode::FORBIDDEN);

    let bad_lead_reassign_out = client
        .post(format!("{url}/v1/workers/{}/assign", sub.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&lead_token)
        .json(&ReassignWorkerRequest {
            parent_worker_id: Some(sibling.id.clone()),
        })
        .send()
        .await
        .expect("lead reassign out");
    assert_eq!(bad_lead_reassign_out.status(), StatusCode::FORBIDDEN);

    let reassign_to_sib: ReassignWorkerResponse = client
        .post(format!("{url}/v1/workers/{}/assign", sub.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&ReassignWorkerRequest {
            parent_worker_id: Some(sibling.id.clone()),
        })
        .send()
        .await
        .expect("captain reassign sub under sibling")
        .json()
        .await
        .expect("reassign json");
    assert_eq!(
        reassign_to_sib.worker.parent_worker_id.as_ref(),
        Some(&sibling.id)
    );
    assert_eq!(reassign_to_sib.worker.depth, 2);
    assert_eq!(
        reassign_to_sib.previous_parent_worker_id.as_ref(),
        Some(&lead.id)
    );
    assert_eq!(reassign_to_sib.updated_subtree_count, 2);
    assert!(reassign_to_sib.notified_parent);

    let mut sibling_notified = false;
    let mut sub_notified_move = false;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let sib_txt = fs::read_to_string(&sibling_log).unwrap_or_default();
        let sub_txt = fs::read_to_string(&sub_log).unwrap_or_default();
        if sib_txt.contains("[Crewmate assignment from Admiral]")
            && sib_txt.contains(sub.id.as_str())
        {
            sibling_notified = true;
        }
        if sub_txt.contains("[Reassignment notice from Admiral]")
            && sub_txt.contains(sibling.id.as_str())
        {
            sub_notified_move = true;
        }
        if sibling_notified && sub_notified_move {
            break;
        }
    }
    assert!(
        sibling_notified,
        "Sibling must be notified when Sub is assigned under Sibling"
    );
    assert!(
        sub_notified_move,
        "Sub must be notified of its new parent Sibling"
    );

    let cycle_attempt = client
        .post(format!("{url}/v1/workers/{}/assign", sibling.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&ReassignWorkerRequest {
            parent_worker_id: Some(leaf.id.clone()),
        })
        .send()
        .await
        .expect("cycle attempt");
    assert_eq!(cycle_attempt.status(), StatusCode::CONFLICT);

    let promote_resp: ReassignWorkerResponse = client
        .post(format!("{url}/v1/workers/{}/assign", sub.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&ReassignWorkerRequest {
            parent_worker_id: None,
        })
        .send()
        .await
        .expect("promote sub under captain")
        .json()
        .await
        .expect("promote json");
    assert_eq!(promote_resp.worker.parent_worker_id, None);
    assert_eq!(promote_resp.worker.depth, 1);
    assert_eq!(promote_resp.updated_subtree_count, 2);

    let leaf_after_promote = store.get_worker(&op, &leaf.id).expect("leaf after promote");
    assert_eq!(leaf_after_promote.parent_worker_id.as_ref(), Some(&sub.id));
    assert_eq!(
        leaf_after_promote.depth, 2,
        "Promoting Sub from depth 2 -> 1 must cascade Leaf from depth 3 -> 2"
    );

    let mcp_assign: serde_json::Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&captain_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "tools/call",
            "params": {
                "name": "crewmate_assign",
                "arguments": {
                    "worker_id": sub.id.as_str(),
                    "parent_worker_id": lead.id.as_str()
                }
            }
        }))
        .send()
        .await
        .expect("mcp assign")
        .json()
        .await
        .expect("mcp assign json");
    assert!(
        mcp_assign["result"]["isError"].is_null()
            || mcp_assign["result"]["isError"] == serde_json::json!(false),
        "MCP crewmate_assign must succeed: {mcp_assign}"
    );
    let leaf_after_mcp = store.get_worker(&op, &leaf.id).expect("leaf after mcp");
    assert_eq!(
        leaf_after_mcp.depth, 3,
        "Reassigning Sub back under Lead via MCP must cascade Leaf back to depth 3"
    );

    srv.abort();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_workspace_assets_high_file_cap_and_shim_stderr_filter() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_agy = tmp.path().join("fake-agy-shim");
    let script = r#"#!/usr/bin/env bash
set -euo pipefail
echo '[personal] agy (host user: dub)' >&2
sleep 0.6
echo '{"type":"result","subtype":"success","session_id":"sess-shim-1","result":"SHIM_OK"}'
"#;
    write_executable(&fake_agy, script).expect("write fake agy");

    let db_path = tmp.path().join("captain.db");
    let store = Arc::new(CaptainStore::open(&db_path).expect("open store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        url.clone(),
    ));
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::new();
    let _acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "ShimBannerTest".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: fake_agy.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-shim".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("create acc")
        .json()
        .await
        .expect("acc json");

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("MediaCap".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "Media & Cap Test".to_string(),
            goal: "Verify PNG/SVG/HTML assets, >500 files, and shim stderr filtering".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    let shared_dir = store.shared_workspace_dir(&captain.id);
    fs::create_dir_all(shared_dir.join("media")).expect("mkdir media");
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(shared_dir.join("media/dot.png"), &png_bytes).expect("write png");
    let svg_markup = "<svg xmlns='http://www.w3.org/2000/svg' width='80' height='40'><rect width='80' height='40' fill='#f97316'/></svg>";
    fs::write(shared_dir.join("media/badge.svg"), svg_markup).expect("write svg");
    fs::write(
        shared_dir.join("media/index.html"),
        "<!doctype html><html><body><img src='badge.svg'><img src='dot.png'></body></html>",
    )
    .expect("write html");

    let bulk_dir = shared_dir.join("bulk");
    fs::create_dir_all(&bulk_dir).expect("mkdir bulk");
    for idx in 0..2_650 {
        fs::write(bulk_dir.join(format!("item-{idx:04}.txt")), "ok").expect("write bulk file");
    }

    let ws_json: serde_json::Value = client
        .get(format!(
            "{url}/v1/missions/{}/workspace",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list ws")
        .json()
        .await
        .expect("ws json");
    let files_count = ws_json["files"].as_array().map_or(0, Vec::len);
    assert!(
        files_count >= 2_653,
        "Workspace listing must be unlimited (>2,500 files), got {files_count}"
    );
    assert_eq!(ws_json["truncated"], serde_json::json!(false));

    let png_meta: serde_json::Value = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/file?path=media/dot.png",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("png meta")
        .json()
        .await
        .expect("png meta json");
    assert_eq!(png_meta["is_binary"], serde_json::json!(true));
    assert_eq!(png_meta["mime_type"], serde_json::json!("image/png"));

    let png_raw = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/raw?path=media/dot.png",
            captain.id.as_str()
        ))
        .send()
        .await
        .expect("png raw");
    assert_eq!(png_raw.status(), StatusCode::OK);
    assert_eq!(
        png_raw
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        png_raw.bytes().await.expect("png bytes").as_ref(),
        png_bytes.as_slice()
    );

    let svg_asset = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/asset/media/badge.svg",
            captain.id.as_str()
        ))
        .send()
        .await
        .expect("svg asset");
    assert_eq!(svg_asset.status(), StatusCode::OK);
    assert_eq!(
        svg_asset
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );
    assert!(
        svg_asset
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|csp| csp.contains("sandbox")),
        "SVG asset must carry strict sandbox CSP"
    );
    assert_eq!(
        svg_asset
            .headers()
            .get("cross-origin-resource-policy")
            .and_then(|v| v.to_str().ok()),
        Some("cross-origin")
    );

    let mp4_bytes: Vec<u8> =
        b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom0123456789ABCDEF".to_vec();
    let mp3_bytes: Vec<u8> = b"ID3\x03\x00\x00\x00\x00\x00\x00AUDIO_PAYLOAD_BYTES".to_vec();
    fs::write(shared_dir.join("media/demo.mp4"), &mp4_bytes).expect("write mp4");
    fs::write(shared_dir.join("media/voice.mp3"), &mp3_bytes).expect("write mp3");

    let mp4_meta: serde_json::Value = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/file?path=media/demo.mp4",
            captain.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("mp4 meta")
        .json()
        .await
        .expect("mp4 meta json");
    assert_eq!(mp4_meta["is_binary"], serde_json::json!(true));
    assert_eq!(mp4_meta["mime_type"], serde_json::json!("video/mp4"));

    let mp4_range = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/raw?path=media/demo.mp4",
            captain.id.as_str()
        ))
        .header("Range", "bytes=0-15")
        .send()
        .await
        .expect("mp4 range");
    assert_eq!(mp4_range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        mp4_range
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("video/mp4")
    );
    assert_eq!(
        mp4_range
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        mp4_range
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-15/{}", mp4_bytes.len()).as_str())
    );
    assert_eq!(
        mp4_range.bytes().await.expect("mp4 range bytes").as_ref(),
        &mp4_bytes[..16]
    );

    let mp4_bad_range = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/raw?path=media/demo.mp4",
            captain.id.as_str()
        ))
        .header("Range", "bytes=999999-")
        .send()
        .await
        .expect("mp4 bad range");
    assert_eq!(mp4_bad_range.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    let mp3_raw = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/raw?path=media/voice.mp3",
            captain.id.as_str()
        ))
        .send()
        .await
        .expect("mp3 raw");
    assert_eq!(mp3_raw.status(), StatusCode::OK);
    assert_eq!(
        mp3_raw
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("audio/mpeg")
    );
    assert_eq!(
        mp3_raw.bytes().await.expect("mp3 bytes").as_ref(),
        mp3_bytes.as_slice()
    );

    assert!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "Check shim banner filtering".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send chat")
            .status()
            .is_success()
    );

    let mut saw_running_clean = false;
    let mut saw_reply = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let detail: MissionDetailResponse = client
            .get(format!("{url}/v1/missions/{}", captain.id.as_str()))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("detail")
            .json()
            .await
            .expect("detail json");
        if let Some(ref st) = detail.captain_run_state
            && let Some(ref preview) = st.last_output_preview
        {
            assert!(
                !preview.contains("(host user: dub)"),
                "Benign host-shim stderr banner must not pollute live diagnostics: {preview}"
            );
            saw_running_clean = true;
        }
        if detail
            .chat_messages
            .iter()
            .any(|m| m.body.contains("SHIM_OK"))
        {
            saw_reply = true;
            break;
        }
    }
    assert!(
        saw_reply,
        "Captain turn must finish cleanly after shim stderr"
    );
    let _ = saw_running_clean;
    srv.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_six_provider_token_and_context_math_accuracy() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let codex_home = tmp.path().join("codex-home");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(&codex_home).expect("mkdir codex home");

    let codex_shim = shims_dir.join("fake-codex-math.sh");
    write_executable(
        &codex_shim,
        r#"#!/bin/sh
set -eu
is_resume=0
for arg in "$@"; do
  if [ "$arg" = "resume" ]; then
    is_resume=1
  fi
done
rollout_dir="${CODEX_HOME}/sessions/2026/12/22"
mkdir -p "$rollout_dir"
rollout_file="${rollout_dir}/rollout-2026-12-22T00-00-00-thread-codex-math-1.jsonl"
if [ "$is_resume" -eq 0 ]; then
  cat > "$rollout_file" <<'EOF'
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":11900000,"cached_input_tokens":11200000,"output_tokens":177599,"reasoning_output_tokens":28365,"total_tokens":12077599},"last_token_usage":{"input_tokens":145000,"cached_input_tokens":140000,"output_tokens":3200,"reasoning_output_tokens":420,"total_tokens":148200},"model_context_window":272000}}}
EOF
  printf '%s\n' '{"type":"thread.started","thread_id":"thread-codex-math-1"}'
  printf '%s\n' '{"type":"item.started","item":{"id":"i1","type":"command_execution"}}'
  printf '%s\n' '{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"CODEX_TURN_1"}}'
  printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":11900000,"cached_input_tokens":11200000,"output_tokens":177599}}'
else
  cat >> "$rollout_file" <<'EOF'
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12100000,"cached_input_tokens":11380000,"output_tokens":180000,"reasoning_output_tokens":29000,"total_tokens":12280000},"last_token_usage":{"input_tokens":152000,"cached_input_tokens":147000,"output_tokens":2400,"reasoning_output_tokens":300,"total_tokens":154400},"model_context_window":272000}}}
EOF
  printf '%s\n' '{"type":"item.completed","item":{"id":"i3","type":"agent_message","text":"CODEX_TURN_2"}}'
  printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":12100000,"cached_input_tokens":11380000,"output_tokens":180000}}'
fi
"#,
    )
    .expect("write codex shim");

    let agy_shim = shims_dir.join("fake-agy-math.sh");
    write_executable(
        &agy_shim,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"event":"init","conversation_id":"agy-math-1","init":{"cwd":"/tmp"}}'
printf '%s\n' '{"event":"step_update","step_update":{"conversation_id":"agy-math-1","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"AGY_MATH_OK","usage":{"input_tokens":10302,"output_tokens":582,"thinking_tokens":551,"cache_read_tokens":8113,"total_tokens":10884}}}'
printf '%s\n' '{"event":"step_update","step_update":{"conversation_id":"agy-math-1","step_index":4,"state":"DONE","step_type":"checkpoint","usage":{"input_tokens":116,"output_tokens":7,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":123}}}'
printf '%s\n' '{"event":"result","result":{"conversation_id":"agy-math-1","status":"SUCCESS","response":"AGY_MATH_OK","usage":{"input_tokens":10418,"output_tokens":589,"thinking_tokens":551,"cache_read_tokens":8113,"total_tokens":11007}}}'
"#,
    )
    .expect("write agy shim");

    let opencode_shim = shims_dir.join("fake-opencode-math.sh");
    write_executable(
        &opencode_shim,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"type":"session","id":"oc-math-1"}'
printf '%s\n' '{"type":"step_finish","part":{"id":"prt_1","tokens":{"input":1000,"output":100,"reasoning":400,"cache":{"read":2000,"write":500}}}}'
printf '%s\n' '{"type":"text","part":{"text":"OPENCODE_MATH_OK"}}'
printf '%s\n' '{"type":"step_finish","part":{"id":"prt_2","tokens":{"input":1200,"output":150,"reasoning":600,"cache":{"read":3500,"write":0}}}}'
"#,
    )
    .expect("write opencode shim");

    let pi_shim = shims_dir.join("fake-pi-math.sh");
    write_executable(
        &pi_shim,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"type":"session","id":"pi-math-1"}'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"PI_"},"message":{"role":"assistant","usage":{"input":500,"output":5,"cacheRead":4000,"cacheWrite":100}}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","timestamp":1001,"content":[{"type":"toolCall","name":"ls"}],"usage":{"input":500,"output":80,"reasoning":40,"cacheRead":4000,"cacheWrite":100,"totalTokens":4680}}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","timestamp":1002,"content":[{"type":"text","text":"PI_MATH_OK"}],"usage":{"input":600,"output":120,"reasoning":60,"cacheRead":4600,"cacheWrite":200,"totalTokens":5520}}}'
"#,
    )
    .expect("write pi shim");

    let claude_shim = shims_dir.join("fake-claude-math.sh");
    write_executable(
        &claude_shim,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"type":"system","subtype":"init","session_id":"claude-math-1"}'
printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"msg_1","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Task"}],"usage":{"input_tokens":200,"cache_read_input_tokens":15000,"cache_creation_input_tokens":300,"output_tokens":400}}}'
printf '%s\n' '{"type":"assistant","parent_tool_use_id":"t1","message":{"id":"msg_sub","role":"assistant","content":[{"type":"text","text":"subagent work"}],"usage":{"input_tokens":50,"cache_read_input_tokens":500,"output_tokens":80}}}'
printf '%s\n' '{"type":"result","subtype":"success","session_id":"claude-math-1","result":"CLAUDE_MATH_OK","usage":{"input_tokens":250,"cache_read_input_tokens":15500,"cache_creation_input_tokens":300,"output_tokens":480}}'
"#,
    )
    .expect("write claude shim");

    let store = Arc::new(CaptainStore::open(data_dir.join("helmroom.db")).expect("open db"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store),
        helmroom_server::supervisor::RuntimeMode::Live,
        url.clone(),
    ));
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            helmroom_server::http::AppConfig {
                listen: addr,
                data_dir: data_dir.clone(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .expect("state"),
    );
    let app = helmroom_server::http::build_router(Arc::clone(&state));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");

    let accounts = [
        (
            ProviderPlan::Codex,
            "Codex Math",
            "device_oauth",
            codex_home.display().to_string(),
            String::new(),
            codex_shim.display().to_string(),
        ),
        (
            ProviderPlan::Gemini,
            "Gemini Math",
            "browser_oauth",
            String::new(),
            String::new(),
            agy_shim.display().to_string(),
        ),
        (
            ProviderPlan::OpenCode,
            "OpenCode Math",
            "api_key",
            String::new(),
            "oc-key".to_string(),
            opencode_shim.display().to_string(),
        ),
        (
            ProviderPlan::OpenRouter,
            "OpenRouter Math",
            "api_key",
            String::new(),
            "sk-or-test".to_string(),
            pi_shim.display().to_string(),
        ),
        (
            ProviderPlan::Claude,
            "Claude Math",
            "setup_token",
            String::new(),
            "sk-ant-oat01-test".to_string(),
            claude_shim.display().to_string(),
        ),
    ];
    for (plan, label, auth_method, cfg_dir, secret, cli_cmd) in accounts {
        let resp = client
            .post(format!("{url}/v1/accounts"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&CreateAccountRequest {
                provider: plan,
                label: label.to_string(),
                config_dir: cfg_dir,
                env_var_name: String::new(),
                secret_value: secret,
                auth_method: auth_method.to_string(),
                workspace_ref: String::new(),
                cli_command: cli_cmd,
                is_default: true,
            })
            .send()
            .await
            .expect("create account");
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        assert!(
            status.is_success(),
            "account {label} must create: {status} {body}"
        );
    }

    let codex_cap: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("CodexCap".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "Codex Math".to_string(),
            goal: "Check Codex rollout usage".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Codex,
            captain_model: Some("gpt-5.4".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create codex captain")
        .json()
        .await
        .expect("codex captain json");

    let send_and_wait = |mid: helmroom_core::types::MissionId, body: &str, expected: &str| {
        let client = client.clone();
        let url = url.clone();
        let body = body.to_string();
        let expected = expected.to_string();
        async move {
            let s = client
                .post(format!("{url}/v1/chat"))
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&SendChatRequest {
                    mission_id: mid.clone(),
                    target_worker_id: None,
                    from_worker_id: None,
                    from_mission_id: None,
                    body,
                    attachments: Vec::new(),
                })
                .send()
                .await
                .expect("send chat");
            assert!(s.status().is_success());
            for _ in 0..80 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let detail: MissionDetailResponse = client
                    .get(format!("{url}/v1/missions/{}", mid.as_str()))
                    .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                    .send()
                    .await
                    .expect("detail")
                    .json()
                    .await
                    .expect("detail json");
                if detail
                    .chat_messages
                    .iter()
                    .any(|m| m.body.contains(&expected))
                {
                    return detail;
                }
            }
            panic!("timed out waiting for reply containing {expected}");
        }
    };

    let cx1 = send_and_wait(codex_cap.id.clone(), "Turn 1", "CODEX_TURN_1").await;
    assert_eq!(
        cx1.mission.usage.context_tokens, 148_200,
        "Codex context_tokens must come from rollout last_token_usage, never 11.9M cumulative total"
    );
    assert_eq!(cx1.mission.usage.input_tokens, 700_000);
    assert_eq!(cx1.mission.usage.cache_read_tokens, 11_200_000);
    assert_eq!(cx1.mission.usage.output_tokens, 177_599);
    assert_eq!(cx1.mission.usage.reasoning_tokens, 28_365);

    let cx2 = send_and_wait(codex_cap.id.clone(), "Turn 2", "CODEX_TURN_2").await;
    assert_eq!(
        cx2.mission.usage.context_tokens, 154_400,
        "Resumed Codex turn must update context_tokens to Turn 2 last_token_usage"
    );
    assert_eq!(
        cx2.mission.usage.cache_read_tokens, 11_380_000,
        "Resumed Codex turn must replace cumulative snapshot instead of quadratic += double-counting"
    );
    assert_eq!(cx2.mission.usage.input_tokens, 720_000);
    assert_eq!(cx2.mission.usage.output_tokens, 180_000);
    assert_eq!(cx2.mission.usage.reasoning_tokens, 29_000);

    let cases: &[(ProviderPlan, &str, &str, &str)] = &[
        (
            ProviderPlan::Gemini,
            "gemini-neon",
            "GeminiCap",
            "AGY_MATH_OK",
        ),
        (
            ProviderPlan::OpenCode,
            "opencode-default",
            "OpenCodeCap",
            "OPENCODE_MATH_OK",
        ),
        (
            ProviderPlan::OpenRouter,
            "anthropic/claude-sonnet-4",
            "OpenRouterCap",
            "PI_MATH_OK",
        ),
        (
            ProviderPlan::Claude,
            "claude-sonnet-4-6",
            "ClaudeCap",
            "CLAUDE_MATH_OK",
        ),
    ];
    let mut results = std::collections::HashMap::new();
    for (plan, model, name, expected) in cases {
        let cap: Mission = client
            .post(format!("{url}/v1/missions"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&CreateMissionRequest {
                project_id: None,
                account_id: None,
                captain_name: Some((*name).to_string()),
                captain_avatar: Some("compass".to_string()),
                title: (*name).to_string(),
                goal: "Verify token math".to_string(),
                repo_path: String::new(),
                target_branch: None,
                captain_provider: *plan,
                captain_model: Some((*model).to_string()),
                captain_reasoning: Some(ReasoningEffort::Medium),
                sandbox_profile_id: None,
            })
            .send()
            .await
            .expect("create cap")
            .json()
            .await
            .expect("cap json");
        let detail = send_and_wait(cap.id, "Check math", expected).await;
        results.insert(*plan, detail.mission.usage);
    }

    let gem = results[&ProviderPlan::Gemini];
    assert_eq!(
        gem.context_tokens, 10_884,
        "Gemini checkpoint step must not overwrite agent_response context footprint"
    );
    assert_eq!(gem.input_tokens, 2_305);
    assert_eq!(gem.output_tokens, 589);
    assert_eq!(gem.reasoning_tokens, 551);
    assert_eq!(gem.cache_read_tokens, 8_113);

    let oc = results[&ProviderPlan::OpenCode];
    assert_eq!(
        oc.input_tokens, 2_200,
        "OpenCode must sum across multiple step_finish frames"
    );
    assert_eq!(oc.output_tokens, 1_250);
    assert_eq!(oc.reasoning_tokens, 1_000);
    assert_eq!(oc.cache_read_tokens, 5_500);
    assert_eq!(oc.cache_write_tokens, 500);
    assert_eq!(oc.context_tokens, 5_450);

    let or = results[&ProviderPlan::OpenRouter];
    assert_eq!(
        or.input_tokens, 1_100,
        "OpenRouter/Pi must sum finalized assistant message_end frames"
    );
    assert_eq!(or.output_tokens, 200);
    assert_eq!(or.reasoning_tokens, 100);
    assert_eq!(or.cache_read_tokens, 8_600);
    assert_eq!(or.cache_write_tokens, 300);
    assert_eq!(or.context_tokens, 5_520);

    let cl = results[&ProviderPlan::Claude];
    assert_eq!(
        cl.context_tokens, 15_900,
        "Claude subagent assistant frame must not clobber parent context footprint"
    );
    assert_eq!(cl.input_tokens, 250);
    assert_eq!(cl.cache_read_tokens, 15_500);
    assert_eq!(cl.cache_write_tokens, 300);
    assert_eq!(cl.output_tokens, 480);

    srv.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn live_restart_adoption_holds_turn_lock_and_blocks_codex_thread_conflict() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let lock_dir = tmp.path().join("thread-writer.lock");
    let marker_file = tmp.path().join("turn1.started");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");

    let codex_shim = shims_dir.join("fake-codex-lock.sh");
    write_executable(
        &codex_shim,
        &format!(
            r#"#!/bin/sh
set -eu
LOCK_DIR="{}"
MARKER="{}"
if ! mkdir "$LOCK_DIR" 2>/dev/null; then
  printf '%s\n' 'Error: thread/resume: thread/resume failed: thread 01a29c34-7860-74d2-b732-dcc717e2350e already has an active writer (code -32600)' >&2
  exit 1
fi
trap 'rmdir "$LOCK_DIR" 2>/dev/null || true' EXIT
is_resume=0
for arg in "$@"; do
  if [ "$arg" = "resume" ]; then
    is_resume=1
  fi
done
if [ "$is_resume" -eq 0 ]; then
  printf '%s\n' '{{"type":"thread.started","thread_id":"01a29c34-7860-74d2-b732-dcc717e2350e"}}'
  printf 'started\n' > "$MARKER"
  sleep 1.2
  printf '%s\n' '{{"type":"item.completed","item":{{"id":"i1","type":"agent_message","text":"CODEX_LOCK_TURN_1"}}}}'
  printf '%s\n' '{{"type":"turn.completed","usage":{{"input_tokens":500,"cached_input_tokens":100,"output_tokens":50}}}}'
else
  printf '%s\n' '{{"type":"item.completed","item":{{"id":"i2","type":"agent_message","text":"CODEX_LOCK_TURN_2"}}}}'
  printf '%s\n' '{{"type":"turn.completed","usage":{{"input_tokens":900,"cached_input_tokens":400,"output_tokens":80}}}}'
fi
"#,
            lock_dir.display(),
            marker_file.display()
        ),
    )
    .expect("write codex lock shim");

    let db_path = data_dir.join("helmroom.db");
    let store1 = Arc::new(CaptainStore::open(&db_path).expect("open db 1"));
    let listener1 = TcpListener::bind("127.0.0.1:0").await.expect("bind 1");
    let addr1 = listener1.local_addr().expect("addr 1");
    let url1 = format!("http://{addr1}");
    let sup1 = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store1),
        helmroom_server::supervisor::RuntimeMode::Live,
        url1.clone(),
    ));
    let (_tx1, rx1) = tokio::sync::watch::channel(false);
    let state1 = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store1),
            Arc::clone(&sup1),
            helmroom_server::http::AppConfig {
                listen: addr1,
                data_dir: data_dir.clone(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx1,
        )
        .expect("state 1"),
    );
    let app1 = helmroom_server::http::build_router(Arc::clone(&state1));
    let srv1 = tokio::spawn(async move {
        let _ = axum::serve(
            listener1,
            app1.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");

    assert!(
        client
            .post(format!("{url1}/v1/accounts"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&CreateAccountRequest {
                provider: ProviderPlan::Codex,
                label: "Codex Lock".to_string(),
                config_dir: String::new(),
                env_var_name: String::new(),
                secret_value: String::new(),
                auth_method: "device_code".to_string(),
                workspace_ref: String::new(),
                cli_command: codex_shim.display().to_string(),
                is_default: true,
            })
            .send()
            .await
            .expect("create codex acc")
            .status()
            .is_success()
    );

    let captain: Mission = client
        .post(format!("{url1}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("LockCap".to_string()),
            captain_avatar: Some("compass".to_string()),
            title: "Restart Adoption".to_string(),
            goal: "Verify live PID adoption holds turn lock across restart".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Codex,
            captain_model: Some("gpt-5.4".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");

    let worker: Worker = client
        .post(format!("{url1}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: captain.id.clone(),
            parent_worker_id: None,
            name: Some("LockCrew".to_string()),
            avatar: Some("scout".to_string()),
            title: "Slow Codex turn".to_string(),
            role: None,
            prompt: "Run slow turn 1".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Medium),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn worker")
        .json()
        .await
        .expect("worker json");

    let mut started = false;
    for _ in 0..80 {
        if marker_file.is_file() {
            let runs = store1.list_unfinished_agent_runs().unwrap_or_default();
            if runs.iter().any(|r| {
                r.worker_id.as_ref() == Some(&worker.id) && r.status == "running" && r.pid.is_some()
            }) {
                started = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        started,
        "worker turn 1 must start and persist live PID before simulated restart"
    );

    srv1.abort();
    drop(state1);
    drop(sup1);
    drop(store1);

    let store2 = Arc::new(CaptainStore::open(&db_path).expect("open db 2"));
    let listener2 = TcpListener::bind("127.0.0.1:0").await.expect("bind 2");
    let addr2 = listener2.local_addr().expect("addr 2");
    let url2 = format!("http://{addr2}");
    let sup2 = Arc::new(helmroom_server::supervisor::Supervisor::new(
        Arc::clone(&store2),
        helmroom_server::supervisor::RuntimeMode::Live,
        url2.clone(),
    ));
    let recovered_count = sup2.recover_runs_on_startup();
    assert!(
        recovered_count >= 1,
        "restarted daemon must adopt the live crewmate run"
    );

    let (_tx2, rx2) = tokio::sync::watch::channel(false);
    let state2 = Arc::new(
        helmroom_server::http::AppState::new(
            Arc::clone(&store2),
            Arc::clone(&sup2),
            helmroom_server::http::AppConfig {
                listen: addr2,
                data_dir: data_dir.clone(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx2,
        )
        .expect("state 2"),
    );
    let app2 = helmroom_server::http::build_router(Arc::clone(&state2));
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(
            listener2,
            app2.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    assert!(
        client
            .post(format!("{url2}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: Some(worker.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "Follow-up immediately after restart".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send follow-up after restart")
            .status()
            .is_success()
    );

    let mut saw_t1 = false;
    let mut saw_t2 = false;
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let chat: ListChatResponse = client
            .get(format!(
                "{url2}/v1/chat?mission_id={}&worker_id={}",
                captain.id.as_str(),
                worker.id.as_str()
            ))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("chat history")
            .json()
            .await
            .expect("chat json");
        for m in &chat.messages {
            assert!(
                !m.body.contains("already has an active writer")
                    && !m.body.contains("thread-store conflict"),
                "restarted daemon must never spawn a duplicate turn while adopted PID holds thread lock: {}",
                m.body
            );
            if m.body.contains("CODEX_LOCK_TURN_1") {
                saw_t1 = true;
            }
            if m.body.contains("CODEX_LOCK_TURN_2") {
                saw_t2 = true;
            }
        }
        if saw_t1 && saw_t2 {
            break;
        }
    }
    assert!(saw_t1, "adopted Turn 1 must finish cleanly after restart");
    assert!(
        saw_t2,
        "queued Turn 2 must execute cleanly after adopted Turn 1 releases its turn lock"
    );
    srv2.abort();
}

#[test]
fn grok_binary_resolution_skips_legacy_regex_grok_and_prefers_home_or_override() {
    use helmroom_server::supervisor::{
        is_grok_build_version, is_legacy_regex_grok_version, resolve_grok_binary_with_env,
    };

    assert!(is_legacy_regex_grok_version("grok 1.20110708.1\n"));
    assert!(is_legacy_regex_grok_version(
        "Usage: grok [-d] <-f config_file>\n"
    ));
    assert!(!is_grok_build_version("grok 1.20110708.1\n"));
    assert!(is_grok_build_version(
        "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]\n"
    ));

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_usr_bin = tmp.path().join("usr-bin");
    let fake_home = tmp.path().join("home");
    let custom_dir = tmp.path().join("custom");
    fs::create_dir_all(&fake_usr_bin).expect("mkdir usr-bin");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    fs::create_dir_all(&custom_dir).expect("mkdir custom");

    let legacy_grok = fake_usr_bin.join("grok");
    write_executable(
        &legacy_grok,
        "#!/bin/sh\necho 'grok 1.20110708.1'\nexit 0\n",
    )
    .expect("write legacy grok");

    let fake_path = std::env::join_paths([&fake_usr_bin]).expect("join path");
    let only_legacy = resolve_grok_binary_with_env(None, Some(&fake_home), Some(&fake_path));
    if let Some(ref found) = only_legacy {
        assert_ne!(
            found, &legacy_grok,
            "resolver must never select the 2011 legacy regex grok"
        );
    }

    let home_grok_dir = fake_home.join(".grok").join("bin");
    fs::create_dir_all(&home_grok_dir).expect("mkdir ~/.grok/bin");
    let home_grok = home_grok_dir.join("grok");
    write_executable(
        &home_grok,
        "#!/bin/sh\necho 'grok 2.0.21 (87734434fd21, public 1.0.112) [unified]'\nexit 0\n",
    )
    .expect("write home grok");

    let resolved_home = resolve_grok_binary_with_env(None, Some(&fake_home), Some(&fake_path))
        .expect("must resolve ~/.grok/bin/grok before PATH");
    assert_eq!(resolved_home, home_grok);

    let override_grok = custom_dir.join("grok-override");
    write_executable(
        &override_grok,
        "#!/bin/sh\necho 'grok 2.0.99 [unified]'\nexit 0\n",
    )
    .expect("write override grok");

    let resolved_override = resolve_grok_binary_with_env(
        Some(&override_grok.display().to_string()),
        Some(&fake_home),
        Some(&fake_path),
    )
    .expect("must honor explicit override first");
    assert_eq!(resolved_override, override_grok);

    let rejected_legacy_override = resolve_grok_binary_with_env(
        Some(&legacy_grok.display().to_string()),
        Some(&fake_home),
        Some(&fake_path),
    )
    .expect("must reject legacy regex override and fall back to ~/.grok/bin/grok");
    assert_eq!(rejected_legacy_override, home_grok);
}

#[test]
fn grok_command_builder_with_cwd_and_grok_home_account_isolation() {
    use helmroom_core::provider::{
        build_resume_command_with_profile, build_start_command_with_profile,
    };
    use helmroom_server::live_probe::resolve_account_execution;
    use helmroom_server::supervisor::with_workdir_args;

    let tmp = tempfile::tempdir().expect("tempdir");
    let workdir = tmp.path().join("workspace");
    fs::create_dir_all(&workdir).expect("mkdir workdir");

    let start = build_start_command_with_profile(
        ProviderPlan::Grok,
        "grok-4.7",
        ReasoningEffort::High,
        "build feature",
    );
    let start_with_cwd = with_workdir_args(ProviderPlan::Grok, &start.args, &workdir);
    assert_eq!(
        start_with_cwd,
        vec![
            "--cwd".to_string(),
            workdir.display().to_string(),
            "-p".to_string(),
            "build feature".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "-m".to_string(),
            "grok-4.7".to_string(),
            "--reasoning-effort".to_string(),
            "high".to_string(),
            "--permission-mode".to_string(),
            "bypassPermissions".to_string(),
            "--always-approve".to_string(),
            "--no-memory".to_string(),
            "--no-subagents".to_string(),
        ]
    );

    let resume = build_resume_command_with_profile(
        ProviderPlan::Grok,
        "grok-4.7",
        ReasoningEffort::Max,
        "sess-abc",
        "continue",
    );
    let resume_with_cwd = with_workdir_args(ProviderPlan::Grok, &resume.args, &workdir);
    assert_eq!(resume_with_cwd[0], "--cwd");
    assert_eq!(resume_with_cwd[2], "-r");
    assert_eq!(resume_with_cwd[3], "sess-abc");
    assert_eq!(resume_with_cwd[4], "-p");
    assert_eq!(resume_with_cwd[5], "continue");
    let eff_pos = resume_with_cwd
        .iter()
        .position(|a| a == "--reasoning-effort")
        .expect("effort flag");
    assert_eq!(resume_with_cwd[eff_pos + 1], "xhigh");

    let store = CaptainStore::open(tmp.path().join("grok-iso.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "qa");
    let seat_dir = tmp.path().join("grok-seat-2");
    fs::create_dir_all(&seat_dir).expect("mkdir seat");
    let wrapper_bin = tmp.path().join("grok-wrapper");
    write_executable(&wrapper_bin, "#!/bin/sh\necho 'grok 2.0.21 [unified]'\n")
        .expect("write wrapper");

    let acc_home = store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Grok,
                label: "Grok Seat Home".to_string(),
                auth_method: "browser_oauth".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: seat_dir.display().to_string(),
                env_var_name: "GROK_HOME".to_string(),
                secret_value: String::new(),
                is_default: true,
            },
        )
        .expect("create home seat");
    let exec_home = resolve_account_execution(&store, &ws, ProviderPlan::Grok, Some(&acc_home.id));
    assert!(
        exec_home
            .envs
            .iter()
            .any(|(k, v)| k == "GROK_HOME" && v == &seat_dir.display().to_string()),
        "GROK_HOME must be set from seat config_dir"
    );

    let acc_wrap = store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Grok,
                label: "Grok Wrapper Seat".to_string(),
                auth_method: "cli_wrapper".to_string(),
                workspace_ref: String::new(),
                cli_command: wrapper_bin.display().to_string(),
                config_dir: String::new(),
                env_var_name: String::new(),
                secret_value: String::new(),
                is_default: false,
            },
        )
        .expect("create wrapper seat");
    let exec_wrap = resolve_account_execution(&store, &ws, ProviderPlan::Grok, Some(&acc_wrap.id));
    assert_eq!(exec_wrap.binary, Some(wrapper_bin));
    assert!(
        !exec_wrap.envs.iter().any(|(k, _)| k == "GROK_HOME"),
        "wrapper without explicit config_dir must leave GROK_HOME unset"
    );
}

#[test]
fn grok_models_cache_cli_usage_and_whoami_parsers() {
    use helmroom_server::live_probe::{
        parse_grok_models_cache_json, parse_grok_models_cli_output, parse_grok_usage_json,
        parse_grok_whoami_json,
    };

    let cache_json = json!({
        "models": {
            "0000": { "name": "default", "clientDisplayName": "Auto", "supportsAgent": true },
            "0001": { "name": "claude-opus-5-6", "clientDisplayName": "Claude Opus 5.6", "contextTokenLimit": 300000, "supportsAgent": true, "parameterDefinitions": [{ "id": "reasoning_effort", "parameterType": { "enumParameter": { "values": [{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"},{"value":"max"}] } } }] },
            "0002": { "name": "grok-4.6", "clientDisplayName": "Grok 4.6", "contextTokenLimit": 256000, "supportsAgent": true, "parameterDefinitions": [{ "id": "effort", "parameterType": { "enumParameter": { "values": [{"value":"low"},{"value":"medium"},{"value":"high"}] } } }] },
            "0003": { "name": "non-agent-model", "clientDisplayName": "Hidden", "supportsAgent": false },
            "0004": { "name": "grok-4.7", "clientDisplayName": "Grok 4.7", "contextTokenLimit": 256000, "supportsAgent": true, "parameterDefinitions": [{ "id": "reasoning_effort", "parameterType": { "enumParameter": { "values": [{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}] } } }] },
            "0005": { "name": "composer-2.5", "clientDisplayName": "Composer 2.5", "contextTokenLimit": 200000, "supportsAgent": true }
        }
    });
    let cached = parse_grok_models_cache_json(&cache_json, "cache");
    let ids: Vec<&str> = cached.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["grok-4.7", "grok-4.6", "claude-opus-5-6", "composer-2.5"]
    );
    assert_eq!(cached[0].display_name, "Grok 4.7");
    assert_eq!(cached[0].context_window, 256_000);
    assert_eq!(cached[0].default_effort, ReasoningEffort::High);
    assert_eq!(
        cached[1].supported_efforts,
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High
        ]
    );
    assert!(
        !cached[2].supported_efforts.contains(&ReasoningEffort::Max),
        "cache efforts must intersect with Grok harness allowed efforts"
    );

    let cli_out = "You are logged in.\n\nAvailable models:\n  - default\n  * grok-4.7 (default)\n  - claude-opus-5-6\n  - grok-4.6\n  - grok-4.5\n";
    let parsed_cli = parse_grok_models_cli_output(cli_out, "cli");
    let cli_ids: Vec<&str> = parsed_cli.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        cli_ids,
        vec!["grok-4.7", "grok-4.6", "grok-4.5", "claude-opus-5-6"]
    );
    assert_eq!(parsed_cli[0].display_name, "Grok 4.7");

    let mut upd = helmroom_store::AccountProbeUpdate {
        five_hour_left_pct: None,
        five_hour_resets_at: String::new(),
        weekly_left_pct: None,
        weekly_resets_at: String::new(),
        credit_balance_micros: None,
        local_tokens_5h: 0,
        local_tokens_7d: 0,
        cache_hit_pct: 0,
        estimated_cost_micros: 0,
        status_note: String::new(),
        usage_buckets: Vec::new(),
    };
    let ok_small = parse_grok_usage_json(
        &json!({
            "status": "ok",
            "plan": "Premium",
            "period": "weekly",
            "usedPercent": 0.021668472372697724,
            "resetsAt": "2026-12-27T15:42:20Z"
        }),
        &mut upd,
    );
    assert!(ok_small);
    assert_eq!(upd.weekly_left_pct, Some(100));
    assert_eq!(upd.usage_buckets[0].id, "grok-weekly");
    assert_eq!(upd.usage_buckets[0].label, "7-day weekly");
    assert_eq!(upd.usage_buckets[0].detail, "Premium");

    let ok_mid = parse_grok_usage_json(
        &json!({
            "status": "ok",
            "plan": "Pro",
            "period": "weekly",
            "usedPercent": 34.6,
            "resetsAt": "2026-12-27T15:42:20Z"
        }),
        &mut upd,
    );
    assert!(ok_mid);
    assert_eq!(upd.weekly_left_pct, Some(65));
    assert_eq!(upd.usage_buckets[0].left_pct, Some(65));
    assert_eq!(upd.usage_buckets[0].detail, "Pro");

    let authed = parse_grok_whoami_json(&json!({
        "status": "authenticated",
        "isAuthenticated": true,
        "userInfo": { "email": "pilot@x.ai", "firstName": "Ada" }
    }))
    .expect("authenticated whoami");
    assert_eq!(authed.email, "pilot@x.ai");
    assert_eq!(authed.first_name, "Ada");

    let unauthed = parse_grok_whoami_json(&json!({
        "status": "unauthenticated",
        "isAuthenticated": false,
        "message": "Not logged in"
    }));
    assert!(unauthed.is_none());
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn grok_live_end_to_end_session_resume_grok_home_and_hook_noise() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let shims_dir = tmp.path().join("shims");
    let seat_home = tmp.path().join("grok-seat-home");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::create_dir_all(&shims_dir).expect("mkdir shims");
    fs::create_dir_all(seat_home.join("agent-host")).expect("mkdir agent-host");
    fs::write(seat_home.join("auth.json"), "{\"session\":\"ok\"}\n").expect("write auth.json");
    fs::write(
        seat_home.join("agent-host").join("models_cache.json"),
        json!({
            "models": {
                "0000": { "name": "default", "clientDisplayName": "Auto", "supportsAgent": true },
                "0001": { "name": "grok-4.7", "clientDisplayName": "Grok 4.7", "contextTokenLimit": 256000, "supportsAgent": true, "parameterDefinitions": [{ "id": "reasoning_effort", "parameterType": { "enumParameter": { "values": [{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}] } } }] }
            }
        })
        .to_string(),
    )
    .expect("write models_cache.json");

    let args_log = tmp.path().join("grok-args.log");
    let grok_shim = shims_dir.join("fake-grok-e2e.sh");
    write_executable(
        &grok_shim,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "${{1:-}}" = "--version" ]; then
  echo "grok 2.0.21 (test) [unified]"
  exit 0
fi
if [ "${{1:-}}" = "whoami" ]; then
  printf '%s\n' '{{"status":"authenticated","isAuthenticated":true,"userInfo":{{"email":"grok-e2e@x.ai","firstName":"Grok"}}}}'
  exit 0
fi
if [ "${{1:-}}" = "usage" ]; then
  printf '%s\n' '{{"status":"ok","plan":"Premium","period":"weekly","usedPercent":12.4,"resetsAt":"2026-12-27T15:42:20Z"}}'
  exit 0
fi
printf 'GROK_HOME=%s ARGS=%s\n' "${{GROK_HOME:-unset}}" "$(printf '%s' "$*" | tr '\n' ' ')" >> "{}"
if [ "${{GROK_HOME:-}}" != "{}" ]; then
  echo "wrong GROK_HOME: ${{GROK_HOME:-unset}}" >&2
  exit 3
fi
resume_id=""
prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    -r) resume_id="$2"; shift 2 ;;
    -p) prompt="$2"; shift 2 ;;
    --cwd|-m|--reasoning-effort|--output-format|--permission-mode) shift 2 ;;
    *) shift ;;
  esac
done
printf '%s\n' 'Hooks loaded with 2 errors. See /hooks or grok inspect.'
printf '%s\n' '{{"type":"system","subtype":"init","apiKeySource":"login","cwd":"/tmp","session_id":"grok-e2e-uuid-77","model":"grok-4.7"}}'
printf '%s\n' '{{"type":"thinking","subtype":"delta","text":"HIDDEN_GROK_THOUGHT","session_id":"grok-e2e-uuid-77"}}'
case "$prompt" in
  *FORCE_GROK_ERR*)
    printf '%s\n' '{{"type":"result","subtype":"error","is_error":true,"result":"Grok simulated turn error","session_id":"grok-e2e-uuid-77"}}'
    exit 0
    ;;
esac
if [ -n "$resume_id" ]; then
  printf '%s\n' '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"GROK_RESUMED_OK"}}]}},"session_id":"grok-e2e-uuid-77"}}'
  printf '%s\n' '{{"type":"result","subtype":"success","duration_ms":800,"is_error":false,"result":"GROK_RESUMED_OK","session_id":"grok-e2e-uuid-77","usage":{{"inputTokens":1200,"outputTokens":40,"cacheReadTokens":3000,"cacheWriteTokens":0,"reasoningTokens":10}}}}'
else
  printf '%s\n' '{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"GROK_TURN1_OK"}}]}},"session_id":"grok-e2e-uuid-77"}}'
  printf '%s\n' '{{"type":"result","subtype":"success","duration_ms":1200,"is_error":false,"result":"GROK_TURN1_OK","session_id":"grok-e2e-uuid-77","usage":{{"inputTokens":5695,"outputTokens":30,"cacheReadTokens":7808,"cacheWriteTokens":0,"reasoningTokens":28}}}}'
fi
"#,
            args_log.display(),
            seat_home.display()
        ),
    )
    .expect("write grok e2e shim");

    let port = free_loopback_port().expect("free port");
    let listen = format!("127.0.0.1:{port}");
    let url = format!("http://{listen}");
    let child = Command::new(env!("CARGO_BIN_EXE_helmroomd"))
        .args(["serve", "--listen", &listen, "--data-dir"])
        .arg(&data_dir)
        .env("HELMROOM_GROK_BIN", &grok_shim)
        .env("HELMROOM_OFFLINE", "1")
        .env("GROK_HOME", "/tmp/toxic-host-grok-home")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn helmroomd");
    let _guard = ChildGuard(child);

    let client = reqwest::Client::new();
    wait_for_health(&client, &url).await.expect("health");

    let created_acc: helmroom_core::types::ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Grok,
            label: "Grok Seat 1".to_string(),
            auth_method: "grok_cli".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: seat_home.display().to_string(),
            env_var_name: "GROK_HOME".to_string(),
            secret_value: String::new(),
            is_default: true,
        })
        .send()
        .await
        .expect("create grok account")
        .json()
        .await
        .expect("account json");
    assert_eq!(created_acc.provider, ProviderPlan::Grok);
    assert_eq!(created_acc.weekly_left_pct, Some(88));

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: Some(created_acc.id.clone()),
            captain_name: Some("GrokCap".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: "Grok E2E".to_string(),
            goal: "Verify live Grok turns".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Grok,
            captain_model: Some("grok-4.7".to_string()),
            captain_reasoning: Some(ReasoningEffort::High),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create grok mission")
        .json()
        .await
        .expect("mission json");
    let mid = captain.id.as_str().to_string();

    let init_chat: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("init chat")
        .json()
        .await
        .expect("init chat json");
    let mut prev_count = init_chat.messages.len();

    assert_eq!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "First Grok turn".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send turn 1")
            .status(),
        200
    );
    let chat1 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("turn 1 reply");
    let r1 = &chat1.messages.last().expect("reply 1").body;
    assert_eq!(r1, "GROK_TURN1_OK");
    assert!(!r1.contains("HIDDEN_GROK_THOUGHT"));
    assert!(!r1.contains("Hooks loaded"));
    prev_count = chat1.messages.len();

    assert_eq!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "Second Grok turn".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send turn 2")
            .status(),
        200
    );
    let chat2 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("turn 2 reply");
    assert_eq!(
        chat2.messages.last().expect("reply 2").body,
        "GROK_RESUMED_OK"
    );
    prev_count = chat2.messages.len();

    assert_eq!(
        client
            .post(format!("{url}/v1/chat"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: captain.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "FORCE_GROK_ERR".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send err turn")
            .status(),
        200
    );
    let chat3 = wait_for_captain_reply(&client, &url, &mid, prev_count + 1)
        .await
        .expect("err turn reply");
    assert!(
        chat3
            .messages
            .last()
            .expect("err reply")
            .body
            .contains("Grok simulated turn error")
    );

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{mid}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("mission detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(
        detail.mission.captain_session_id.as_deref(),
        Some("grok-e2e-uuid-77")
    );
    assert_eq!(detail.mission.usage.input_tokens, 6_895);
    assert_eq!(detail.mission.usage.output_tokens, 70);
    assert_eq!(detail.mission.usage.cache_read_tokens, 10_808);
    assert_eq!(detail.mission.usage.reasoning_tokens, 38);

    let logged = fs::read_to_string(&args_log).expect("read args log");
    let lines: Vec<&str> = logged.lines().collect();
    assert!(lines.len() >= 2, "expected at least 2 grok invocations");
    assert!(lines[0].contains("--cwd "));
    assert!(lines[0].contains("--output-format stream-json"));
    assert!(lines[0].contains("-m grok-4.7"));
    assert!(lines[0].contains("--reasoning-effort high"));
    assert!(lines[0].contains("--permission-mode bypassPermissions"));
    assert!(lines[0].contains("--always-approve"));
    assert!(lines[0].contains("--no-memory"));
    assert!(lines[0].contains("--no-subagents"));
    assert!(lines[1].contains("-r grok-e2e-uuid-77"));
}
