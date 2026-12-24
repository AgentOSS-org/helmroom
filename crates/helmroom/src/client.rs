use std::time::Duration;

use helmroom_core::contract::{
    LEGACY_PROTOCOL_HEADER, PROTOCOL_HEADER, PROTOCOL_VERSION, validate_protocol_header,
};
use helmroom_core::error::{CaptainError, ErrorCode, ErrorEnvelope};
use helmroom_core::security::{is_explicit_loopback_host, validate_cli_url};
use helmroom_core::types::{ChatAttachment, MissionId};
use reqwest::redirect::Policy;
use reqwest::{Client, Method};
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

// why: one page of chat can now carry many messages of up to 1 MiB each
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ApiClient {
    base_url: Url,
    token: Option<String>,
    http: Client,
}

impl ApiClient {
    pub fn new(raw_url: &str, token: Option<String>) -> Result<Self, CaptainError> {
        let base_url = validate_cli_url(raw_url)?;
        let is_loopback = base_url.host_str().is_some_and(is_explicit_loopback_host);

        let mut builder = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30));
        if is_loopback {
            builder = builder.no_proxy();
        }
        let http = builder.build().map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed building HTTP client: {err}"),
                "Verify TLS trust store on this host.",
            )
        })?;
        Ok(Self {
            base_url,
            token,
            http,
        })
    }

    #[must_use]
    pub fn base_url_str(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    pub async fn request_json<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<R, CaptainError> {
        let url = format!("{}{}", self.base_url_str(), path);
        let mut req = self
            .http
            .request(method, &url)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string());
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Request to {url} failed: {err}"),
                "Check that `helmroomd` is running (`helmroom demo` or `helmroomd serve`) and reachable.",
            )
        })?;

        let proto = resp
            .headers()
            .get(PROTOCOL_HEADER)
            .or_else(|| resp.headers().get(LEGACY_PROTOCOL_HEADER))
            .and_then(|v| v.to_str().ok());
        validate_protocol_header(proto)?;

        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading daemon response: {err}"),
                "Retry the command or inspect `helmroom doctor`.",
            )
        })?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                "Daemon response exceeded 64 MiB ceiling.",
                "Filter the query to a specific mission or worker.",
            ));
        }

        if !status.is_success() {
            if let Ok(env) = serde_json::from_slice::<ErrorEnvelope>(&bytes) {
                return Err(CaptainError::new(
                    env.error.code,
                    env.error.message,
                    env.error.hint,
                ));
            }
            let text = String::from_utf8_lossy(&bytes);
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("HTTP {}: {}", status.as_u16(), text.trim()),
                "Run `helmroom doctor` to verify daemon connectivity and auth.",
            ));
        }

        serde_json::from_slice::<R>(&bytes).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed decoding JSON response: {err}"),
                "Check `helmroom` and `helmroomd` versions match.",
            )
        })
    }

    pub async fn upload_workspace_attachment(
        &self,
        mission_id: &MissionId,
        filename: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ChatAttachment, CaptainError> {
        let mut url = Url::parse(&format!(
            "{}/v1/missions/{}/workspace/upload",
            self.base_url_str(),
            mission_id.as_str()
        ))
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed constructing upload URL: {err}"),
                "Verify --url is a valid daemon URL.",
            )
        })?;
        url.query_pairs_mut().append_pair("name", filename);
        let mut req = self
            .http
            .post(url.as_str())
            .timeout(Duration::from_secs(120))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .header(reqwest::header::CONTENT_TYPE, mime_type)
            .body(bytes);
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Upload request to {url} failed: {err}"),
                "Check that `helmroomd` is running and reachable.",
            )
        })?;
        let proto = resp
            .headers()
            .get(PROTOCOL_HEADER)
            .or_else(|| resp.headers().get(LEGACY_PROTOCOL_HEADER))
            .and_then(|v| v.to_str().ok());
        validate_protocol_header(proto)?;
        let status = resp.status();
        let resp_bytes = resp.bytes().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading upload response: {err}"),
                "Retry the command or inspect `helmroom doctor`.",
            )
        })?;
        if !status.is_success() {
            if let Ok(env) = serde_json::from_slice::<ErrorEnvelope>(&resp_bytes) {
                return Err(CaptainError::new(
                    env.error.code,
                    env.error.message,
                    env.error.hint,
                ));
            }
            let text = String::from_utf8_lossy(&resp_bytes);
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("HTTP {}: {}", status.as_u16(), text.trim()),
                "Verify file size (<= 25 MiB) and daemon connectivity.",
            ));
        }
        serde_json::from_slice::<ChatAttachment>(&resp_bytes).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed decoding upload response: {err}"),
                "Check `helmroom` and `helmroomd` versions match.",
            )
        })
    }

    pub async fn post_mcp(
        &self,
        payload: &serde_json::Value,
        session_id: Option<&str>,
    ) -> Result<(serde_json::Value, Option<String>), CaptainError> {
        let url = format!("{}/mcp", self.base_url_str());
        let mut req = self
            .http
            .post(&url)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(payload);
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = req.send().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("MCP bridge request failed: {err}"),
                "Ensure `helmroomd` is running at the configured --url.",
            )
        })?;
        let new_sid = resp
            .headers()
            .get("Mcp-Session-Id")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading MCP response: {err}"),
                "Retry the MCP request.",
            )
        })?;
        if !status.is_success() {
            if let Ok(env) = serde_json::from_slice::<ErrorEnvelope>(&bytes) {
                return Err(CaptainError::new(
                    env.error.code,
                    env.error.message,
                    env.error.hint,
                ));
            }
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("MCP HTTP error {}", status.as_u16()),
                "Verify bearer token and daemon URL.",
            ));
        }
        let val = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Invalid JSON from MCP server: {err}"),
                "Verify `helmroomd` is serving /mcp.",
            )
        })?;
        Ok((val, new_sid))
    }
}
