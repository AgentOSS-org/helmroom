use std::fs;
use std::path::PathBuf;

use helmroom_core::contract::DEFAULT_APP_PORT;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::validate_cli_url;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    #[serde(default = "default_url")]
    pub url: String,
    #[serde(default)]
    pub feedback: FeedbackConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_feedback_url")]
    pub url: String,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            url: default_url(),
            feedback: FeedbackConfig {
                enabled: false,
                url: default_feedback_url(),
            },
        }
    }
}

#[must_use]
pub fn default_url() -> String {
    format!("http://127.0.0.1:{DEFAULT_APP_PORT}")
}

#[must_use]
pub fn default_feedback_url() -> String {
    "https://helmroom.dev/api/feedback".to_string()
}

#[must_use]
pub fn config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("helmroom").join("config.toml");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".config")
            .join("helmroom")
            .join("config.toml");
    }
    PathBuf::from(".helmroom-config.toml")
}

fn legacy_config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("captain").join("config.toml");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".config")
            .join("captain")
            .join("config.toml");
    }
    PathBuf::from(".captain-config.toml")
}

pub fn load_config() -> Result<ClientConfig, CaptainError> {
    let primary = config_path();
    let path = if primary.is_file() {
        primary
    } else {
        let legacy = legacy_config_path();
        if legacy.is_file() {
            legacy
        } else {
            return Ok(ClientConfig::default());
        }
    };
    let raw = fs::read_to_string(&path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed reading {}: {err}", path.display()),
            "Check file permissions or regenerate with `helmroom config set-url`.",
        )
    })?;
    let cfg: ClientConfig = toml::from_str(&raw).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid config.toml: {err}"),
            "Fix unknown keys or syntax in your Helmroom config.toml.",
        )
    })?;
    let _ = validate_cli_url(&cfg.url)?;
    Ok(cfg)
}

pub fn save_config(cfg: &ClientConfig) -> Result<PathBuf, CaptainError> {
    let _ = validate_cli_url(&cfg.url)?;
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating config dir: {err}"),
                "Check write permissions under your config directory.",
            )
        })?;
    }
    let body = toml::to_string_pretty(cfg).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed encoding config.toml: {err}"),
            "Retry saving configuration.",
        )
    })?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, body).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed writing temp config: {err}"),
            "Check disk space and permissions.",
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed replacing config.toml: {err}"),
            "Check write permissions on config directory.",
        )
    })?;
    Ok(path)
}
