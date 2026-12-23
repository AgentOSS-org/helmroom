use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use helmroom_core::contract::{FeedbackSubmission, PowChallengeResponse};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::{redact_secrets, solve_pow, validate_cli_url};
use reqwest::Client;
use serde_json::{Value, json};

use crate::client::ApiClient;
use crate::config::{ClientConfig, load_config};

pub async fn run_mcp_stdio_bridge(api: &ApiClient) -> Result<(), CaptainError> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut session_id: Option<String> = None;

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            let err_json = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Invalid JSON" }
            });
            if writeln!(stdout, "{err_json}").is_err() {
                break;
            }
            let _ = stdout.flush();
            continue;
        };

        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let tool_name = req
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if method == "tools/call" && tool_name == "send_feedback" {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let cfg = load_config().unwrap_or_default();
            let resp = handle_local_mcp_feedback(&cfg, &req).await;
            let wrapped = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": resp
            });
            if writeln!(stdout, "{wrapped}").is_err() {
                break;
            }
            let _ = stdout.flush();
            continue;
        }

        match api.post_mcp(&req, session_id.as_deref()).await {
            Ok((val, new_sid)) => {
                if new_sid.is_some() {
                    session_id = new_sid;
                }
                if writeln!(stdout, "{val}").is_err() {
                    break;
                }
                let _ = stdout.flush();
            }
            Err(err) => {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let env = err.envelope();
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": true,
                        "content": [{ "type": "text", "text": serde_json::to_string(&env).unwrap_or_default() }],
                        "structuredContent": env
                    }
                });
                if writeln!(stdout, "{resp}").is_err() {
                    break;
                }
                let _ = stdout.flush();
            }
        }
    }
    Ok(())
}

async fn handle_local_mcp_feedback(cfg: &ClientConfig, req: &Value) -> Value {
    if !cfg.feedback.enabled {
        let env = CaptainError::feedback_disabled().envelope();
        return json!({
            "isError": true,
            "content": [{ "type": "text", "text": serde_json::to_string(&env).unwrap_or_default() }],
            "structuredContent": env
        });
    }
    let args = req
        .get("params")
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("bug");
    let repro = args.get("repro").and_then(Value::as_str).unwrap_or("");
    let submission = build_redacted_feedback(category, summary, repro, Vec::new(), "");
    match submit_feedback(&cfg.feedback.url, &submission).await {
        Ok(reply) => json!({
            "isError": false,
            "content": [{ "type": "text", "text": reply.to_string() }],
            "structuredContent": reply
        }),
        Err(err) => {
            let env = err.envelope();
            json!({
                "isError": true,
                "content": [{ "type": "text", "text": serde_json::to_string(&env).unwrap_or_default() }],
                "structuredContent": env
            })
        }
    }
}

#[must_use]
pub fn build_redacted_feedback(
    category: &str,
    summary: &str,
    repro: &str,
    error_codes: Vec<String>,
    doctor_excerpt: &str,
) -> FeedbackSubmission {
    FeedbackSubmission {
        product: "helmroom".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        os_arch: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        category: category.to_string(),
        summary: redact_secrets(summary),
        repro: redact_secrets(repro),
        error_codes,
        doctor_excerpt: redact_secrets(doctor_excerpt),
    }
}

pub async fn submit_feedback(
    feedback_url: &str,
    payload: &FeedbackSubmission,
) -> Result<Value, CaptainError> {
    let url = validate_cli_url(feedback_url)?;
    let endpoint = url.as_str().trim_end_matches('/');
    let challenge_url = format!("{endpoint}/challenge");

    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("HTTP client init failed: {err}"),
                "Check TLS configuration.",
            )
        })?;

    let challenge: PowChallengeResponse = http
        .get(&challenge_url)
        .send()
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed fetching feedback challenge: {err}"),
                "Check network connectivity or retry later.",
            )
        })?
        .json()
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Invalid challenge response: {err}"),
                "Check --feedback-url points to helmroom-site.",
            )
        })?;

    let solution = solve_pow(&challenge.nonce, challenge.difficulty_bits).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::Internal,
            "Failed solving feedback PoW challenge.",
            "Retry sending feedback.",
        )
    })?;

    let resp = http
        .post(endpoint)
        .header("X-Feedback-Pow-Nonce", &challenge.nonce)
        .header("X-Feedback-Pow-Solution", &solution)
        .json(payload)
        .send()
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed submitting feedback: {err}"),
                "Retry or inspect with --dry-run.",
            )
        })?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(CaptainError::new(
            ErrorCode::Internal,
            format!("Feedback collector returned HTTP {code}: {}", text.trim()),
            "Inspect payload with `helmroom feedback send \"...\" --dry-run`.",
        ));
    }
    resp.json::<Value>().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Invalid feedback reply JSON: {err}"),
            "Verify feedback endpoint health.",
        )
    })
}

pub fn render_mcp_client_config(
    client_name: &str,
    url: &str,
    token_file: Option<&str>,
    token_env: Option<&str>,
) -> Result<(Value, Option<PathBuf>), CaptainError> {
    let mut args = vec!["mcp".to_string(), "--url".to_string(), url.to_string()];
    if let Some(tf) = token_file {
        args.push("--token-file".to_string());
        args.push(tf.to_string());
    }
    let mut entry = json!({
        "command": "helmroom",
        "args": args
    });
    if let Some(env_name) = token_env
        && let Some(obj) = entry.as_object_mut()
    {
        obj.insert(
            "env".to_string(),
            json!({ "HELMROOM_TOKEN": format!("${{{env_name}}}") }),
        );
    }

    let home = std::env::var("HOME").ok().map(PathBuf::from);
    let (snippet, target) = match client_name {
        "claude-code" => (
            json!({ "mcpServers": { "helmroom": entry } }),
            home.map(|h| h.join(".claude.json")),
        ),
        "cursor" => (
            json!({ "mcpServers": { "helmroom": entry } }),
            home.map(|h| h.join(".cursor").join("mcp.json")),
        ),
        "opencode" => (
            json!({ "mcp": { "helmroom": { "type": "local", "command": ["helmroom", "mcp", "--url", url] } } }),
            home.map(|h| h.join(".config").join("opencode").join("opencode.json")),
        ),
        "codex" => (
            json!({ "mcp_servers": { "helmroom": entry } }),
            home.map(|h| h.join(".codex").join("config.json")),
        ),
        "antigravity" => (
            json!({ "mcpServers": { "helmroom": entry } }),
            home.map(|h| h.join(".gemini").join("antigravity-cli").join("mcp.json")),
        ),
        other => {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown MCP client '{other}'."),
                "Choose one of: claude-code, codex, cursor, opencode, antigravity.",
            ));
        }
    };
    Ok((snippet, target))
}
