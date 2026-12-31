use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use helmroom_core::contract::DEFAULT_APP_PORT;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::user_home_dir;
use helmroom_core::security::validate_cli_url;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    #[serde(default = "default_url")]
    pub url: String,
    /// The file with the access token of the Helmroom at `url`. It is never sent to another address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<PathBuf>,
    /// The project folder of a Captain that `helmroom captain create` makes without `--repo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_with: Option<OpenWith>,
    #[serde(default)]
    pub feedback: FeedbackConfig,
}

/// What `helmroom open` shows Helmroom in, once it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum OpenWith {
    /// The desktop app
    Desktop,
    /// Your web browser
    Browser,
    /// Nothing: only its address is printed
    Terminal,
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
            token_file: None,
            project_dir: None,
            open_with: None,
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
    if let Some(home) = user_home_dir() {
        return home.join(".config").join("helmroom").join("config.toml");
    }
    PathBuf::from(".helmroom-config.toml")
}

pub(crate) fn legacy_config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("captain").join("config.toml");
    }
    if let Some(home) = user_home_dir() {
        return home.join(".config").join("captain").join("config.toml");
    }
    PathBuf::from(".captain-config.toml")
}

/// The config file there is, also one from before the product had its name.
pub fn saved_config_path() -> Option<PathBuf> {
    [config_path(), legacy_config_path()]
        .into_iter()
        .find(|path| path.is_file())
}

/// The saved settings, or `None` before anybody saved some.
pub fn load_saved_config() -> Result<Option<ClientConfig>, CaptainError> {
    let Some(path) = saved_config_path() else {
        return Ok(None);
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
    Ok(Some(cfg))
}

pub fn load_config() -> Result<ClientConfig, CaptainError> {
    Ok(load_saved_config()?.unwrap_or_default())
}

pub fn save_config(cfg: &ClientConfig) -> Result<PathBuf, CaptainError> {
    let _ = validate_cli_url(&cfg.url)?;
    let path = config_path();
    let body = toml::to_string_pretty(cfg).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed encoding config.toml: {err}"),
            "Retry saving configuration.",
        )
    })?;
    replace_file(&path, &body, Mode::Private).map_err(|err| cannot_write(&path, &err))?;
    Ok(path)
}

fn cannot_write(path: &Path, err: &io::Error) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed writing {}: {err}", path.display()),
        "Check disk space and the permissions of that folder.",
    )
}

/// Saves an access token beside the config file, readable by this user alone, and returns where.
pub fn save_token(token: &str) -> Result<PathBuf, CaptainError> {
    let path = config_path().with_file_name("token");
    replace_file(&path, &format!("{token}\n"), Mode::Private)
        .map_err(|err| cannot_write(&path, &err))?;
    Ok(path)
}

/// The saved token, if it belongs to the Helmroom at `url`.
// why: `--url` and `HELMROOM_URL` can name any address, and a token must reach only the one it was saved for
pub fn saved_token(cfg: &ClientConfig, url: &str) -> Result<Option<String>, CaptainError> {
    let Some(path) = cfg
        .token_file
        .as_ref()
        .filter(|_| is_same_url(&cfg.url, url))
    else {
        return Ok(None);
    };
    let raw = fs::read_to_string(path).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Failed reading the saved token {}: {err}", path.display()),
            "Run `helmroom setup` to save it again, or pass --token-file.",
        )
    })?;
    Ok(Some(raw.trim().to_string()).filter(|token| !token.is_empty()))
}

/// Whether two addresses name the same Helmroom.
pub fn is_same_url(a: &str, b: &str) -> bool {
    let key = |raw: &str| {
        let url = validate_cli_url(raw).ok()?;
        let host = url.host_str()?.replace("localhost", "127.0.0.1");
        let path = url.path().trim_end_matches('/').to_string();
        Some((
            url.scheme().to_string(),
            host,
            url.port_or_known_default(),
            path,
        ))
    };
    key(a).is_some_and(|a| Some(a) == key(b))
}

/// Who may read a file that `replace_file` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// This user alone.
    Private,
    /// Whoever could read it before; this user alone if it is new.
    AsBefore,
}

/// Writes a draft beside the file and swaps it in, so nobody ever reads half of it, and a link stays a link.
pub fn replace_file(path: &Path, text: &str, mode: Mode) -> io::Result<()> {
    let path = &path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("it has no parent folder"))?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let draft = dir.join(format!(".{name}.{}", std::process::id()));
    // why: a run that was killed may have left its draft, and `create_new` below refuses to write through a link that somebody else put there
    let _ = fs::remove_file(&draft);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let write = || {
        let mut file = options.open(&draft)?;
        file.write_all(text.as_bytes())?;
        if mode == Mode::AsBefore
            && let Ok(before) = fs::metadata(path)
        {
            file.set_permissions(before.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&draft, path)
    };
    let written = write();
    if written.is_err() {
        let _ = fs::remove_file(&draft);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn folder(name: &str) -> io::Result<PathBuf> {
        let folder =
            std::env::temp_dir().join(format!("helmroom-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        folder.canonicalize()
    }

    #[test]
    fn settings_from_before_still_load_and_new_ones_come_back() -> TestResult {
        let old: ClientConfig =
            toml::from_str("url = \"http://127.0.0.1:7710\"\n\n[feedback]\nenabled = false\n")?;
        assert_eq!(
            (old.token_file, old.project_dir, old.open_with),
            (None, None, None)
        );
        let new = ClientConfig {
            token_file: Some("/x/token".into()),
            project_dir: Some("/code/app".into()),
            open_with: Some(OpenWith::Browser),
            ..ClientConfig::default()
        };
        let text = toml::to_string_pretty(&new)?;
        assert!(text.contains("open_with = \"browser\""), "{text}");
        let back: ClientConfig = toml::from_str(&text)?;
        assert_eq!(back.project_dir, new.project_dir);
        assert_eq!(back.open_with, new.open_with);
        Ok(())
    }

    #[test]
    fn a_saved_token_goes_to_its_own_address_only() -> TestResult {
        let dir = folder("token")?;
        let file = dir.join("token");
        fs::write(&file, "abc\n")?;
        let cfg = ClientConfig {
            url: "https://team.example:7710".into(),
            token_file: Some(file),
            ..ClientConfig::default()
        };
        assert_eq!(
            saved_token(&cfg, "https://team.example:7710/")?.as_deref(),
            Some("abc")
        );
        for other in [
            "https://other.example:7710",
            "http://127.0.0.1:7710",
            "https://team.example",
        ] {
            assert_eq!(saved_token(&cfg, other)?, None, "{other}");
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn the_same_address_is_recognised_however_it_is_written() {
        assert!(is_same_url(
            "http://localhost:7710/",
            "http://127.0.0.1:7710"
        ));
        assert!(is_same_url("https://a.example", "https://a.example:443/"));
        assert!(!is_same_url(
            "http://127.0.0.1:7710",
            "http://127.0.0.1:7711"
        ));
        assert!(!is_same_url(
            "https://a.example/one",
            "https://a.example/two"
        ));
        assert!(!is_same_url("nonsense", "nonsense"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_private_from_the_start_and_a_link_stays_a_link() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("replace")?;
        let mode = |path: &Path| fs::metadata(path).map(|m| m.permissions().mode() & 0o777);
        let real = dir.join("deep/real.toml");
        replace_file(&real, "one", Mode::Private)?;
        assert_eq!(mode(&real)?, 0o600);

        let link = dir.join("link.toml");
        std::os::unix::fs::symlink(&real, &link)?;
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644))?;
        replace_file(&link, "two", Mode::AsBefore)?;
        assert!(link.is_symlink());
        assert_eq!(
            (fs::read_to_string(&real)?.as_str(), mode(&real)?),
            ("two", 0o644)
        );
        replace_file(&link, "three", Mode::Private)?;
        assert_eq!(mode(&real)?, 0o600);
        assert_eq!(
            fs::read_dir(dir.join("deep"))?.count(),
            1,
            "no draft is left"
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
