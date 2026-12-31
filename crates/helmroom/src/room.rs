//! The Helmroom at an address: whether it answers, what is in it, and whether one can start there.

use std::io;
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::security::{is_explicit_loopback_host, validate_cli_url};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use crate::open_cmd::{
    build_probe_client, default_daemon_data_dir, loopback_url_to_socket_addr, probe_healthz,
    resolve_helmroomd_binary,
};
use crate::uninstall_cmd::is_daemon_lock_held;

const PATIENCE_HERE: Duration = Duration::from_secs(2);
// why: a first connection to another continent takes several round trips, and calling a slow Helmroom unreachable would block the setup
const PATIENCE_AWAY: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Room {
    pub version: String,
    /// How many Captains it has, once it lets this computer look.
    pub captains: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    Running(Room),
    /// Nothing runs at this address of this computer, and `helmroomd` can start there.
    Startable,
    /// Why it cannot be used now.
    Down(String),
}

impl Room {
    /// Whether it asks for a token that this computer does not have.
    pub fn is_locked(&self) -> bool {
        self.captains.is_none()
    }
}

/// The part of the list of Captains that is the same in every version.
// why: after an update, an older `helmroomd` still runs until it restarts, and its Captains may lack a field that this program knows
#[derive(Deserialize)]
struct Captains {
    missions: Vec<IgnoredAny>,
}

/// Whether `url` is an address of this computer.
pub(crate) fn is_here(url: &str) -> bool {
    validate_cli_url(url).is_ok_and(|url| url.host_str().is_some_and(is_explicit_loopback_host))
}

/// The address `helmroomd` listens at to be reached at `url`, if that is on this computer.
pub(crate) fn listen_address(url: &str) -> Option<SocketAddr> {
    loopback_url_to_socket_addr(&validate_cli_url(url).ok()?)
}

fn client(url: &str) -> Result<Client, String> {
    let is_here = is_here(url);
    let patience = if is_here {
        PATIENCE_HERE
    } else {
        PATIENCE_AWAY
    };
    build_probe_client(is_here, patience).map_err(|err| err.message)
}

/// Why nobody answered, in a few words that follow an address.
fn silence(err: &reqwest::Error) -> &'static str {
    let mut cause: Option<&dyn std::error::Error> = Some(err);
    let mut said = String::new();
    while let Some(err) = cause {
        said += &err.to_string().to_ascii_lowercase();
        cause = err.source();
    }
    if err.is_timeout() {
        "did not answer in time"
    } else if said.contains("dns") || said.contains("lookup") {
        "has no such host"
    } else if said.contains("certificate") {
        "has a certificate that this computer does not trust"
    } else {
        "does not answer"
    }
}

/// Whether a program may listen at `address`, and in words why not.
pub(crate) fn port_problem(address: SocketAddr) -> Option<String> {
    let port = address.port();
    let err = TcpListener::bind(address).err()?;
    Some(match err.kind() {
        io::ErrorKind::PermissionDenied => {
            format!("port {port} needs administrator rights; use one above 1024")
        }
        io::ErrorKind::AddrInUse => format!("another program uses port {port}"),
        _ => format!("port {port} cannot be used: {err}"),
    })
}

/// Why `helmroomd` cannot start at `address` of this computer.
fn start_problem(address: SocketAddr) -> Option<String> {
    if let Some(why) = port_problem(address) {
        return Some(why);
    }
    if resolve_helmroomd_binary().is_none() {
        return Some("helmroomd is not on this computer; run the installer again".to_string());
    }
    is_daemon_lock_held(&default_daemon_data_dir())
        .then(|| "Helmroom already runs at another address of this computer".to_string())
}

/// Looks at `url` and changes nothing there.
pub(crate) async fn look(url: &str, token: Option<&str>) -> Found {
    let client = match client(url) {
        Ok(client) => client,
        Err(why) => return Found::Down(why),
    };
    if let Some(version) = probe_healthz(&client, url).await {
        // why: this comes from the network and is printed, so it is held to what a version can be
        let version = version
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || ".-+".contains(*c))
            .take(24)
            .collect();
        return match captains(&client, url, token).await {
            Ok(captains) => Found::Running(Room { version, captains }),
            Err(why) => Found::Down(why),
        };
    }
    match listen_address(url) {
        Some(address) => start_problem(address).map_or(Found::Startable, Found::Down),
        None => match client.get(format!("{url}/healthz")).send().await {
            Ok(_) => Found::Down("something answers, but it is not Helmroom".to_string()),
            Err(err) => Found::Down(silence(&err).to_string()),
        },
    }
}

/// How many Captains the Helmroom at `url` has, or `None` if it wants another token first.
async fn captains(
    client: &Client,
    url: &str,
    token: Option<&str>,
) -> Result<Option<usize>, String> {
    let mut request = client
        .get(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string());
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let answer = request
        .send()
        .await
        .map_err(|err| silence(&err).to_string())?;
    match answer.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Ok(None),
        status if status.is_success() => match answer.json::<Captains>().await {
            Ok(list) => Ok(Some(list.missions.len())),
            Err(_) => Err("its version does not match this one; run `helmroom update`".to_string()),
        },
        status => Err(format!(
            "it answered with an error (HTTP {})",
            status.as_u16()
        )),
    }
}

/// The address that AI clients use for the Helmroom at `url`.
pub(crate) fn mcp_url(url: &str) -> String {
    format!("{url}/mcp")
}

/// Asks the MCP address of the Helmroom at `url` for its tools, as an AI client does, and counts them.
pub(crate) async fn mcp_tools(url: &str, token: Option<&str>) -> Result<usize, String> {
    let client = client(url)?;
    let ask = |id: u8, method: &'static str, params: Value| {
        let mut request = client
            .post(mcp_url(url))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        async move {
            let answer = request
                .send()
                .await
                .map_err(|err| silence(&err).to_string())?;
            let status = answer.status();
            if !status.is_success() {
                return Err(format!("answered with an error (HTTP {})", status.as_u16()));
            }
            answer
                .json::<Value>()
                .await
                .map_err(|_| "did not answer in JSON".to_string())
        }
    };
    let me = json!({ "name": "helmroom-setup", "version": env!("CARGO_PKG_VERSION") });
    let hello = json!({ "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": me });
    ask(1, "initialize", hello).await?;
    let list = ask(2, "tools/list", json!({})).await?;
    list["result"]["tools"]
        .as_array()
        .map(Vec::len)
        .filter(|count| *count > 0)
        .ok_or_else(|| "lists no tools".to_string())
}

/// The first of the ports from `first` that nobody uses.
pub(crate) fn free_port(first: u16) -> Option<u16> {
    (first..=first.saturating_add(20))
        .find(|port| port_problem(SocketAddr::from(([127, 0, 0, 1], *port))).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_that_is_taken_is_skipped_and_explained() -> io::Result<()> {
        let holder = TcpListener::bind("127.0.0.1:0")?;
        let taken = holder.local_addr()?;
        let port = taken.port();
        assert_eq!(
            port_problem(taken),
            Some(format!("another program uses port {port}"))
        );
        assert!(free_port(port).is_none_or(|free| free > port));
        Ok(())
    }

    #[test]
    fn only_an_address_of_this_computer_can_be_listened_at() {
        let listen = |url: &str| listen_address(url).map(|address| address.to_string());
        assert_eq!(
            listen("http://localhost:7800").as_deref(),
            Some("127.0.0.1:7800")
        );
        assert_eq!(listen("http://[::1]:7800").as_deref(), Some("[::1]:7800"));
        assert_eq!(listen("https://team.example:7710"), None);
        assert!(is_here("http://127.0.0.1:7710") && !is_here("https://team.example"));
    }
}
