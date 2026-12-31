//! CLI login sync: an account's local login file reaches a VM only when its profile opts in, only for the turn's own provider and account, and only when the VM does not hold it yet.
// why: the stand-in Rackbay keeps "guest" files in temp folders on this machine, so where a login lands, how it is closed and what the provider was sent can all be read back. Every login here is made up, and the host home is a temp folder: no test comes near a real one
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use helmroom_core::auth::Principal;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::{SandboxInstanceId, SandboxProfileId};
use helmroom_core::types::{MissionId, WorkspaceId};
use helmroom_core::{CaptainError, ErrorCode};
use helmroom_server::RuntimeMode;
use helmroom_server::sandbox::auth_sync::{
    LOGIN_MARKER_NAME, LOGIN_STAGE_NAME, LoginIssue, LoginSeat, MAX_LOGIN_FILE_BYTES,
};
use helmroom_server::sandbox::manager::TurnPlacement;
use helmroom_server::sandbox::{CancelToken, LoginSource, LoginSyncOutcome, SandboxTurn};
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::daemon::{self, Daemon, contains_bytes, read_all_files, wait_for};
use super::fake_rackbay::{self, FAKE_TOKEN, FakeRackbay};
use super::support::write_script;

const CODEX_LOGIN: &str = "{\"note\":\"synthetic-codex-login-for-tests\"}";
const CODEX_LOGIN_RENEWED: &str = "{\"note\":\"synthetic-codex-login-renewed\"}";
const CLAUDE_LOGIN: &str = "{\"note\":\"synthetic-claude-login-for-tests\"}";
const CLAUDE_LOGIN_OTHER_SEAT: &str = "{\"note\":\"synthetic-claude-login-other-seat\"}";
const GROK_LOGIN: &str = "{\"note\":\"synthetic-grok-login-for-tests\"}";
const GEMINI_LOGIN: &str = "{\"note\":\"synthetic-gemini-login-for-tests\"}";
const GEMINI_ACCOUNTS: &str = "{\"active\":\"synthetic-gemini-account-name\"}";
/// Every made-up login, for checks that none of them is somewhere it must not be.
const EVERY_LOGIN: &[&str] = &[
    CODEX_LOGIN,
    CODEX_LOGIN_RENEWED,
    CLAUDE_LOGIN,
    CLAUDE_LOGIN_OTHER_SEAT,
    GROK_LOGIN,
    GEMINI_LOGIN,
    GEMINI_ACCOUNTS,
];
/// What sits beside a login in a real CLI folder and must never leave the host.
const NEVER_COPIED: &[&str] = &[
    "logs_2.sqlite",
    "history.jsonl",
    "config.toml",
    ".env",
    ".git-credentials",
];
const NEVER_COPIED_CONTENT: &str = "synthetic-content-that-stays-on-the-host";
/// A stand-in for a token that is passed into a VM as a variable, so its account needs no login file.
const TOKEN_SEAT_SECRET: &str = "sk-ant-oat01-login-sync-qa";
const TURN_TIMEOUT: Duration = Duration::from_secs(40);
/// The word every command around a login copy carries in front of the paths it is given.
const LOGIN_COMMAND_MARK: &str = " helmroom-login ";
/// The command that asks a VM for the home of its user, as the launcher script holds it.
const HOME_PROBE: &str = " printenv HOME\n";

/// What the gateway of a provider answers while the provider is down.
const PROVIDER_DOWN_PAGE: &str = "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>\r\n<center><h1>502 Bad Gateway</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

/// A provider CLI that says whether it found a login in the guest user's home before it answers.
const GUEST_CLI: &str = r#"#!/bin/bash
LOG="__LOG__"
echo call >> "$LOG/calls.txt"
if [ -s "$HOME/.claude/.credentials.json" ]; then
  echo "found" >> "$LOG/login.txt"
else
  echo "missing" >> "$LOG/login.txt"
fi
if [ -n "$HELMROOM_CREWMATE_ID" ]; then
  echo "crewmate" > "from-$HELMROOM_CREWMATE_ID.txt"
fi
echo '{"type":"system","subtype":"init","session_id":"sess-vm-1"}'
echo '{"type":"result","subtype":"success","session_id":"sess-vm-1","result":"REPLY_FROM_INSIDE_THE_VM"}'
"#;

/// A provider CLI that rejects whatever login it has.
const GUEST_CLI_SIGNED_OUT: &str = r#"#!/bin/bash
echo call >> "__LOG__/calls.txt"
echo "Invalid API key · Please run /login" >&2
exit 1
"#;

const HOST_CLI: &str = r#"#!/bin/bash
printf 'HOST_CALL\n' >> "__LOG__"
echo '{"type":"system","subtype":"init","session_id":"sess-host-1"}'
echo '{"type":"result","subtype":"success","session_id":"sess-host-1","result":"REPLY_FROM_THE_HOST"}'
"#;

fn operator() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "qa")
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// Writes a login folder as a real CLI leaves it: the login file among files that are nobody else's business.
fn login_folder(dir: &Path, file: &str, content: &str) {
    std::fs::create_dir_all(dir.join("sessions")).expect("login folder");
    std::fs::write(dir.join(file), content).expect("login file");
    for other in NEVER_COPIED {
        std::fs::write(dir.join(other), NEVER_COPIED_CONTENT).expect("other file");
    }
    std::fs::write(dir.join("sessions/rollout.jsonl"), NEVER_COPIED_CONTENT).expect("session");
}

/// Where the login file that ends up at `guest_rel` arrives in a guest, relative to the home of its user.
fn arrival_of(guest_rel: &str) -> String {
    let (dir, name) = guest_rel
        .rsplit_once('/')
        .expect("a login file lies in a folder");
    format!("{dir}/{LOGIN_STAGE_NAME}/{name}")
}

/// The file beside a copied login that says whose it is, relative to the home of the guest user.
fn marker_of(dir_name: &str) -> String {
    format!("{dir_name}/{LOGIN_MARKER_NAME}")
}

/// A daemon, a stand-in rack whose guests have a home folder, and a host home that holds only made-up logins.
struct Bench {
    daemon: Daemon,
    rack: FakeRackbay,
    root: PathBuf,
    host_home: PathBuf,
    guest_home: PathBuf,
    guest_workspace: PathBuf,
    guest_state: PathBuf,
    guest_log: PathBuf,
    host_log: PathBuf,
    host_cli: PathBuf,
}

async fn start_bench(mode: RuntimeMode, guest_cli: &str) -> Bench {
    let daemon = daemon::start(mode).await;
    let rack = fake_rackbay::start().await;
    let root = daemon.data_dir().join("bench");
    let host_home = root.join("host-home");
    let guest_home = root.join("guest").join("home");
    let guest_log = root.join("guest-log");
    let guest_bin = root.join("guest-bin");
    let host_bin = root.join("host-bin");
    for dir in [&host_home, &guest_home, &guest_log, &guest_bin, &host_bin] {
        std::fs::create_dir_all(dir).expect("bench dir");
    }
    let host_log = root.join("host-calls.txt");
    write_script(
        &guest_bin,
        "claude",
        &guest_cli.replace("__LOG__", &guest_log.display().to_string()),
    );
    let host_cli = write_script(
        &host_bin,
        "claude",
        &HOST_CLI.replace("__LOG__", &host_log.display().to_string()),
    );
    {
        let mut state = rack.state.lock();
        state.path_prefix.push(guest_bin);
        state
            .guest_env
            .push(("HOME".to_string(), guest_home.display().to_string()));
    }
    let home = OsString::from(&host_home);
    daemon
        .state
        .sandboxes
        .set_host_env_lookup(Arc::new(move |name| match name {
            "HOME" => Some(home.clone()),
            "USERPROFILE" => None,
            other => std::env::var_os(other),
        }));
    Bench {
        guest_workspace: root.join("guest").join("home").join("workspace"),
        guest_state: root.join("guest").join("state"),
        daemon,
        rack,
        root,
        host_home,
        guest_home,
        guest_log,
        host_log,
        host_cli,
    }
}

impl Bench {
    /// A Rackbay profile. `settings` is merged into its extra settings, which is where the opt-in lives.
    async fn profile(&self, name: &str, topology: &str, settings: Value) -> String {
        self.profile_at(self.rack.url(), name, topology, settings)
            .await
    }

    /// The same profile, on the rack that answers at `endpoint`.
    async fn profile_at(
        &self,
        endpoint: &str,
        name: &str,
        topology: &str,
        settings: Value,
    ) -> String {
        let mut extra = json!({
            "workspace_dir": self.guest_workspace.display().to_string(),
            "state_dir": self.guest_state.display().to_string(),
        });
        for (key, value) in settings.as_object().expect("settings object") {
            extra[key] = value.clone();
        }
        let profile = self
            .daemon
            .create_profile(&json!({
                "name": name,
                "kind": "rackbay",
                "endpoint_url": endpoint,
                "secret_value": FAKE_TOKEN,
                "topology": topology,
                "callback_url": "https://helmroom.example.test",
                "extra_config_json": extra.to_string(),
            }))
            .await;
        profile["id"].as_str().expect("profile id").to_string()
    }

    async fn mission(&self, name: &str, profile_id: &str) -> String {
        let mission = self.daemon.create_mission(name, Some(profile_id)).await;
        mission["id"].as_str().expect("mission id").to_string()
    }

    /// A Captain whose turns run in the first profile of `pool` that can start a VM. `policy` adds to the pool's settings.
    async fn pool_mission(&self, name: &str, pool: &[&str], policy: Value) -> String {
        let mission = self.daemon.create_mission(name, None).await;
        let id = mission["id"].as_str().expect("mission id").to_string();
        let mut body = json!({ "mode": "on", "profile_ids": pool });
        for (key, value) in policy.as_object().expect("policy object") {
            body[key] = value.clone();
        }
        let (status, saved) = self
            .daemon
            .patch(&format!("/v1/missions/{id}/sandbox-policy"), &body)
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        id
    }

    /// The VM of a mission's Captain, made ready as a turn would make it.
    async fn turn(&self, profile_id: &str, mission_id: &str) -> SandboxTurn {
        let manager = &self.daemon.state.sandboxes;
        let profile = manager
            .get_profile(
                &operator(),
                &SandboxProfileId::parse(profile_id).expect("profile id"),
            )
            .expect("profile");
        let placed = manager
            .begin_turn(
                profile,
                &MissionId::parse(mission_id).expect("mission id"),
                None,
                None,
                &[],
                &CancelToken::new(),
                &|_| {},
            )
            .await
            .expect("a VM for the turn");
        match placed {
            TurnPlacement::Remote(turn) => *turn,
            TurnPlacement::Local(notice) => panic!("the turn was moved to this machine: {notice}"),
        }
    }

    async fn sync(
        &self,
        turn: &SandboxTurn,
        provider: ProviderPlan,
        account: &str,
        dir: &Path,
    ) -> Result<LoginSyncOutcome, CaptainError> {
        let source = LoginSource {
            account_id: account.to_string(),
            seat: LoginSeat {
                provider,
                explicit_dir: Some(dir.to_path_buf()),
                program: None,
                search_path: Vec::new(),
            },
        };
        self.daemon
            .state
            .sandboxes
            .sync_cli_login(turn, &source, &CancelToken::new())
            .await
    }

    /// A rack that cannot start a VM, so a Captain's pool that begins with one of its profiles moves on to the next.
    async fn rack_that_is_down() -> FakeRackbay {
        let down = fake_rackbay::start().await;
        down.state.lock().create_reply = Some((
            502,
            "text/html".to_string(),
            PROVIDER_DOWN_PAGE.as_bytes().to_vec(),
        ));
        down
    }

    /// Asks for a copy of a VM, as the console does.
    async fn fork(&self, instance_id: &str, name: &str) -> Value {
        let (status, copy) = self
            .daemon
            .post(
                &format!("/v1/sandboxes/instances/{instance_id}/fork"),
                &json!({ "name": name }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{copy}");
        copy
    }

    /// The same turn, pointed at a copy of its VM.
    fn turn_in(&self, turn: &SandboxTurn, copy: &Value) -> SandboxTurn {
        let id = SandboxInstanceId::parse(copy["id"].as_str().expect("copy id")).expect("id");
        let mut forked = turn.clone();
        forked.instance = self
            .daemon
            .state
            .sandboxes
            .get_instance(&operator(), &id)
            .expect("the copy");
        forked
    }

    /// How often a VM was asked where its user's home is.
    fn home_probes(&self) -> usize {
        self.commands()
            .iter()
            .filter(|command| command.contains(HOME_PROBE))
            .count()
    }

    /// Every file the rack was asked to write, as its guest path and its content, oldest first.
    fn writes(&self) -> Vec<(String, Vec<u8>)> {
        self.rack
            .server
            .requests()
            .iter()
            .filter(|request| request.path.ends_with("/files"))
            .filter_map(|request| {
                let body = request.json();
                (body["op"] == "write").then(|| {
                    (
                        body["path"].as_str().unwrap_or_default().to_string(),
                        base64::engine::general_purpose::STANDARD
                            .decode(body["content_b64"].as_str().unwrap_or_default())
                            .unwrap_or_default(),
                    )
                })
            })
            .collect()
    }

    /// How often a file whose guest path ends like this was written.
    fn writes_of(&self, ending: &str) -> usize {
        self.writes()
            .iter()
            .filter(|(path, _)| path.ends_with(ending))
            .count()
    }

    /// How often the login file that ends up at `guest_rel` under the guest user's home was sent to a guest.
    // why: a login file arrives in a folder of its own inside the closed login folder and is moved into place from there, so nothing is ever written at the place a CLI reads
    fn login_writes(&self, guest_rel: &str) -> usize {
        assert_eq!(
            self.writes_of(guest_rel),
            0,
            "a login was written straight to where the CLI reads it"
        );
        self.writes_of(&arrival_of(guest_rel))
    }

    /// Whose login the guest holds in `dir_name`, as the file beside it says. `None` when Helmroom copied none there.
    fn login_owner(&self, dir_name: &str) -> Option<String> {
        let marker = self.guest_home.join(marker_of(dir_name));
        let text = std::fs::read_to_string(&marker).ok()?;
        assert_eq!(mode_of(&marker), 0o600, "{}", marker.display());
        Some(text.trim_end().to_string())
    }

    /// What was done in a guest's home for logins, oldest first: `command` for a command around a copy, `write <path>` for a file that was sent.
    fn login_steps(&self) -> Vec<String> {
        self.rack
            .server
            .requests()
            .iter()
            .filter_map(|request| {
                let body = request.json();
                if request.path.ends_with("/exec") {
                    let command = body["cmd"]
                        .as_array()
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    return command
                        .contains(LOGIN_COMMAND_MARK)
                        .then(|| "command".to_string());
                }
                let path = body["path"].as_str().unwrap_or_default();
                (request.path.ends_with("/files")
                    && body["op"] == "write"
                    && Path::new(path).starts_with(&self.guest_home)
                    && !Path::new(path).starts_with(&self.guest_workspace))
                .then(|| format!("write {path}"))
            })
            .collect()
    }

    /// The guest paths the rack was asked to read back.
    fn reads(&self) -> Vec<String> {
        self.rack
            .server
            .requests()
            .iter()
            .filter(|request| request.path.ends_with("/files"))
            .filter_map(|request| {
                let body = request.json();
                (body["op"] == "read")
                    .then(|| body["path"].as_str().unwrap_or_default().to_string())
            })
            .collect()
    }

    /// What the rack was asked to run in a guest: each command as one text, the words joined by a space.
    // why: the driver starts every command through a launcher script that holds the command as quoted words, so the script text is where a word of the command can be found
    fn commands(&self) -> Vec<String> {
        self.rack
            .server
            .requests()
            .iter()
            .filter(|request| request.path.ends_with("/exec"))
            .map(|request| {
                request.json()["cmd"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default()
            })
            .collect()
    }

    /// The commands around a login copy: the one that makes the folders, the one that moves the files into place, and the one that removes a login copied for another account.
    fn login_commands(&self) -> Vec<String> {
        self.commands()
            .into_iter()
            .filter(|command| command.contains(LOGIN_COMMAND_MARK))
            .collect()
    }

    /// The paths under the guest user's home, relative to it, that are files.
    fn guest_home_files(&self) -> Vec<String> {
        let mut found: Vec<String> = read_all_files(&self.guest_home)
            .into_iter()
            .filter(|(path, _)| !path.starts_with(&self.guest_workspace))
            .filter_map(|(path, _)| {
                path.strip_prefix(&self.guest_home)
                    .ok()
                    .map(|rel| rel.display().to_string())
            })
            .collect();
        found.sort();
        found
    }

    /// Fails when any made-up login, or anything that sat beside one, is in a folder that syncs with the host or was ever passed to a guest command.
    fn assert_logins_stayed_out_of_workspaces_and_commands(&self, mission_id: &str) {
        let shared = self.daemon.shared_dir(mission_id);
        for dir in [&shared, &self.guest_workspace, &self.guest_state] {
            for (path, bytes) in read_all_files(dir) {
                for login in EVERY_LOGIN.iter().chain(&[NEVER_COPIED_CONTENT]) {
                    assert!(
                        !contains_bytes(&bytes, login.as_bytes()),
                        "{} holds a login",
                        path.display()
                    );
                }
            }
        }
        for command in self.commands() {
            for login in EVERY_LOGIN {
                let encoded = base64::engine::general_purpose::STANDARD.encode(login);
                assert!(
                    !command.contains(login) && !command.contains(&encoded),
                    "a login was passed in a command"
                );
            }
        }
        for (path, bytes) in self.writes() {
            assert!(
                !contains_bytes(&bytes, NEVER_COPIED_CONTENT.as_bytes()),
                "a file that is not a login was sent to {path}"
            );
            for other in NEVER_COPIED {
                assert!(!path.ends_with(other), "{path} was sent to the guest");
            }
        }
        let login_reads: Vec<String> = self
            .reads()
            .into_iter()
            .filter(|path| !Path::new(path).starts_with(&self.guest_workspace))
            .collect();
        assert!(
            login_reads.is_empty(),
            "nothing outside the workspace is ever read back from a guest: {login_reads:?}"
        );
    }

    /// Connects a Claude seat that is signed in on this machine only: no token, a CLI of its own, and a folder when `config_dir` is given.
    async fn host_only_claude_seat(&self, cli: &Path, config_dir: Option<&Path>) -> String {
        let (status, body) = self
            .daemon
            .post(
                "/v1/accounts",
                &json!({
                    "provider": "claude",
                    "label": "Host only seat",
                    "auth_method": "cli_wrapper",
                    "workspace_ref": "",
                    "cli_command": cli.display().to_string(),
                    "config_dir": config_dir.map(|dir| dir.display().to_string()).unwrap_or_default(),
                    "env_var_name": "",
                    "secret_value": "",
                    "is_default": true,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "register seat: {body}");
        body["id"]
            .as_str()
            .or_else(|| body["account"]["id"].as_str())
            .expect("account id")
            .to_string()
    }

    fn guest_calls(&self) -> usize {
        std::fs::read_to_string(self.guest_log.join("calls.txt"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn guest_login_seen(&self) -> Vec<String> {
        std::fs::read_to_string(self.guest_log.join("login.txt"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn host_calls(&self) -> usize {
        std::fs::read_to_string(&self.host_log)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    async fn wait_for_captain_idle(&self, mission_id: &str) {
        wait_for("the Captain to become idle", TURN_TIMEOUT, || async {
            let (_, detail) = self.daemon.get(&format!("/v1/missions/{mission_id}")).await;
            let state = &detail["captain_run_state"];
            (matches!(state["phase"].as_str(), Some("idle" | "error"))
                && state["queued_turns"] == 0)
                .then_some(())
        })
        .await;
    }

    /// Sends one message to the Captain and waits for the reply that contains `needle`.
    async fn captain_turn(&self, mission_id: &str, text: &str, needle: &str) -> String {
        let before = self
            .daemon
            .chat_bodies(mission_id, None)
            .await
            .iter()
            .filter(|body| body.contains(needle))
            .count();
        self.daemon.send_chat(mission_id, None, text).await;
        let reply = wait_for(
            &format!("another reply containing {needle:?}"),
            TURN_TIMEOUT,
            || async {
                let bodies = self.daemon.chat_bodies(mission_id, None).await;
                let matching: Vec<&String> =
                    bodies.iter().filter(|body| body.contains(needle)).collect();
                (matching.len() > before).then(|| matching[matching.len() - 1].clone())
            },
        )
        .await;
        self.wait_for_captain_idle(mission_id).await;
        reply
    }
}

#[tokio::test]
async fn each_provider_login_lands_in_the_guest_home_closed_to_everyone_else() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Logins", &profile).await;
    let turn = bench.turn(&profile, &mission).await;

    let seats = bench.root.join("seats");
    login_folder(&seats.join("codex"), "auth.json", CODEX_LOGIN);
    login_folder(&seats.join("claude"), ".credentials.json", CLAUDE_LOGIN);
    login_folder(&seats.join("grok"), "auth.json", GROK_LOGIN);
    // why: the folder of a Gemini account stands for the home folder, as `GEMINI_CLI_HOME` does, so its login lies one level below
    login_folder(
        &seats.join("gemini/.gemini"),
        "oauth_creds.json",
        GEMINI_LOGIN,
    );
    std::fs::write(
        seats.join("gemini/.gemini/google_accounts.json"),
        GEMINI_ACCOUNTS,
    )
    .expect("accounts");

    // A Codex turn copies the Codex login and nothing of any other provider, though all of them are signed in here.
    let copied = bench
        .sync(
            &turn,
            ProviderPlan::Codex,
            "acc-codex",
            &seats.join("codex"),
        )
        .await
        .expect("codex login");
    assert_eq!(copied, LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(
        bench.guest_home_files(),
        vec![marker_of(".codex"), ".codex/auth.json".to_string()]
    );
    assert_eq!(bench.login_owner(".codex").as_deref(), Some("acc-codex"));
    // The one file that was sent arrived in a folder of its own inside the login folder, not where the CLI reads.
    let arrived = bench
        .guest_home
        .join(arrival_of(".codex/auth.json"))
        .display()
        .to_string();
    let sent: Vec<(String, Vec<u8>)> = bench
        .writes()
        .into_iter()
        .filter(|(path, _)| Path::new(path).starts_with(&bench.guest_home))
        .filter(|(path, _)| !Path::new(path).starts_with(&bench.guest_workspace))
        .collect();
    assert_eq!(
        sent,
        vec![(arrived.clone(), CODEX_LOGIN.as_bytes().to_vec())]
    );
    // The folders are made and closed before the file is sent, and the file is moved into place only afterwards.
    assert_eq!(
        bench.login_steps(),
        vec![
            "command".to_string(),
            format!("write {arrived}"),
            "command".to_string()
        ]
    );
    assert!(
        !bench
            .guest_home
            .join(".codex")
            .join(LOGIN_STAGE_NAME)
            .exists(),
        "the folder a login arrives in is removed once the login is in place"
    );
    for (_, bytes) in bench.writes() {
        for other in [CLAUDE_LOGIN, GROK_LOGIN, GEMINI_LOGIN, GEMINI_ACCOUNTS] {
            assert!(
                !contains_bytes(&bytes, other.as_bytes()),
                "a Codex turn sent another provider's login"
            );
        }
    }

    for (provider, account, folder, files) in [
        (ProviderPlan::Claude, "acc-claude", "claude", 1),
        (ProviderPlan::Grok, "acc-grok", "grok", 1),
        (ProviderPlan::Gemini, "acc-gemini", "gemini", 2),
    ] {
        let copied = bench
            .sync(&turn, provider, account, &seats.join(folder))
            .await
            .unwrap_or_else(|err| panic!("{provider:?}: {}", err.message));
        assert_eq!(copied, LoginSyncOutcome::Copied { files }, "{provider:?}");
    }
    assert_eq!(
        bench.guest_home_files(),
        vec![
            ".claude/.credentials.json",
            ".claude/.helmroom-login-sync",
            ".codex/.helmroom-login-sync",
            ".codex/auth.json",
            ".gemini/.helmroom-login-sync",
            ".gemini/google_accounts.json",
            ".gemini/oauth_creds.json",
            ".grok/.helmroom-login-sync",
            ".grok/auth.json",
        ],
        "only the named login files exist in the guest, each beside the note of whose it is"
    );
    for (dir_name, account) in [
        (".codex", "acc-codex"),
        (".claude", "acc-claude"),
        (".grok", "acc-grok"),
        (".gemini", "acc-gemini"),
    ] {
        assert_eq!(bench.login_owner(dir_name).as_deref(), Some(account));
        assert!(
            !bench
                .guest_home
                .join(dir_name)
                .join(LOGIN_STAGE_NAME)
                .exists(),
            "{dir_name}"
        );
    }
    for (rel, content) in [
        (".codex/auth.json", CODEX_LOGIN),
        (".claude/.credentials.json", CLAUDE_LOGIN),
        (".grok/auth.json", GROK_LOGIN),
        (".gemini/oauth_creds.json", GEMINI_LOGIN),
        (".gemini/google_accounts.json", GEMINI_ACCOUNTS),
    ] {
        let path = bench.guest_home.join(rel);
        assert_eq!(
            std::fs::read_to_string(&path).expect("guest login"),
            content
        );
        assert_eq!(mode_of(&path), 0o600, "{rel}");
        assert_eq!(mode_of(path.parent().expect("folder")), 0o700, "{rel}");
    }
    bench.assert_logins_stayed_out_of_workspaces_and_commands(&mission);

    // Two small commands per login: one makes the folders and closes them, one moves the files into place. The scripts are fixed text, and every path follows them as an argument of its own.
    let login_commands = bench.login_commands();
    assert_eq!(login_commands.len(), 8, "{login_commands:?}");
    let home = bench.guest_home.display().to_string();
    for command in &login_commands {
        let (script, arguments) = command
            .split_once(LOGIN_COMMAND_MARK)
            .expect("the mark splits script and arguments");
        assert!(
            !script.contains(&home),
            "a path was written into a script: {script}"
        );
        assert!(arguments.contains(&home), "{arguments}");
    }
    assert_eq!(bench.home_probes(), 1, "the VM is asked for its home once");
}

#[tokio::test]
async fn a_login_is_sent_once_per_vm_until_it_changes_on_this_machine() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Once", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let codex = bench.root.join("seats/codex");
    login_folder(&codex, "auth.json", CODEX_LOGIN);

    let first = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(first.expect("first"), LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(bench.login_writes(".codex/auth.json"), 1);
    let requests_after_first = bench.rack.server.requests().len();

    // The same login for the same account: nothing at all is sent to the provider.
    for _ in 0..3 {
        let again = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
        assert_eq!(again.expect("again"), LoginSyncOutcome::AlreadyThere);
    }
    assert_eq!(bench.rack.server.requests().len(), requests_after_first);

    // Another file in the folder changing is not a new login.
    std::fs::write(codex.join("config.toml"), "model = \"other\"").expect("config");
    let unrelated = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        unrelated.expect("unrelated"),
        LoginSyncOutcome::AlreadyThere
    );

    // A renewed login is sent exactly once more.
    std::fs::write(codex.join("auth.json"), CODEX_LOGIN_RENEWED).expect("renew");
    let renewed = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        renewed.expect("renewed"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(bench.login_writes(".codex/auth.json"), 2);
    assert_eq!(
        std::fs::read_to_string(bench.guest_home.join(".codex/auth.json")).expect("guest"),
        CODEX_LOGIN_RENEWED
    );
    let settled = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(settled.expect("settled"), LoginSyncOutcome::AlreadyThere);
    assert_eq!(bench.login_writes(".codex/auth.json"), 2);
    bench.assert_logins_stayed_out_of_workspaces_and_commands(&mission);
}

#[tokio::test]
async fn another_account_of_the_same_provider_replaces_the_login_in_a_shared_vm() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Seats", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let first = bench.root.join("seats/claude-one");
    let second = bench.root.join("seats/claude-two");
    login_folder(&first, ".credentials.json", CLAUDE_LOGIN);
    login_folder(&second, ".credentials.json", CLAUDE_LOGIN_OTHER_SEAT);
    let in_guest = || {
        std::fs::read_to_string(bench.guest_home.join(".claude/.credentials.json")).expect("guest")
    };

    let one = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &first)
        .await;
    assert_eq!(one.expect("one"), LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(in_guest(), CLAUDE_LOGIN);
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-one"));
    let two = bench
        .sync(&turn, ProviderPlan::Claude, "acc-two", &second)
        .await;
    assert_eq!(two.expect("two"), LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(in_guest(), CLAUDE_LOGIN_OTHER_SEAT);
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-two"));
    let two_again = bench
        .sync(&turn, ProviderPlan::Claude, "acc-two", &second)
        .await;
    assert_eq!(
        two_again.expect("two again"),
        LoginSyncOutcome::AlreadyThere
    );
    // Back to the first account: the VM holds the other one's login now, so it is sent again.
    let back = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &first)
        .await;
    assert_eq!(back.expect("back"), LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(in_guest(), CLAUDE_LOGIN);
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-one"));
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 3);

    // Two accounts with the very same bytes are still two accounts.
    std::fs::write(second.join(".credentials.json"), CLAUDE_LOGIN).expect("same bytes");
    let same_bytes = bench
        .sync(&turn, ProviderPlan::Claude, "acc-two", &second)
        .await;
    assert_eq!(
        same_bytes.expect("same"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-two"));

    // An optional file the next account does not have is removed with the switch, so it never sits beside another account's login.
    let gemini_full = bench.root.join("seats/gemini-full");
    let gemini_bare = bench.root.join("seats/gemini-bare");
    login_folder(
        &gemini_full.join(".gemini"),
        "oauth_creds.json",
        GEMINI_LOGIN,
    );
    std::fs::write(
        gemini_full.join(".gemini/google_accounts.json"),
        GEMINI_ACCOUNTS,
    )
    .expect("accounts");
    login_folder(
        &gemini_bare.join(".gemini"),
        "oauth_creds.json",
        GEMINI_LOGIN,
    );
    let full = bench
        .sync(&turn, ProviderPlan::Gemini, "g-one", &gemini_full)
        .await;
    assert_eq!(full.expect("full"), LoginSyncOutcome::Copied { files: 2 });
    assert!(
        bench
            .guest_home
            .join(".gemini/google_accounts.json")
            .exists()
    );
    let bare = bench
        .sync(&turn, ProviderPlan::Gemini, "g-two", &gemini_bare)
        .await;
    assert_eq!(bare.expect("bare"), LoginSyncOutcome::Copied { files: 1 });
    assert!(
        !bench
            .guest_home
            .join(".gemini/google_accounts.json")
            .exists()
    );
    assert!(bench.guest_home.join(".gemini/oauth_creds.json").exists());
}

#[tokio::test]
async fn a_copy_of_a_vm_inherits_its_logins_and_a_restored_vm_gets_them_again() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Copies", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let codex = bench.root.join("seats/codex");
    let grok = bench.root.join("seats/grok");
    login_folder(&codex, "auth.json", CODEX_LOGIN);
    login_folder(&grok, "auth.json", GROK_LOGIN);
    let instance_id = turn.instance.id.as_str().to_string();

    // A copy taken before anything was copied in inherits nothing.
    let early = bench.turn_in(&turn, &bench.fork(&instance_id, "early").await);
    let copied = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        copied.expect("parent"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    let early_sync = bench.sync(&early, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        early_sync.expect("early copy"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(bench.login_writes(".codex/auth.json"), 2);

    // A copy taken afterwards has the file on its disk already, so nothing is sent for it.
    let late = bench.turn_in(&turn, &bench.fork(&instance_id, "late").await);
    let before = bench.rack.server.requests().len();
    let late_sync = bench.sync(&late, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        late_sync.expect("late copy"),
        LoginSyncOutcome::AlreadyThere
    );
    assert_eq!(bench.rack.server.requests().len(), before);
    // It inherits what its parent held, and nothing its parent did not hold.
    let other_provider = bench
        .sync(&late, ProviderPlan::Grok, "acc-grok", &grok)
        .await;
    assert_eq!(
        other_provider.expect("grok"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    let other_account = bench
        .sync(&late, ProviderPlan::Codex, "acc-two", &codex)
        .await;
    assert_eq!(
        other_account.expect("other"),
        LoginSyncOutcome::Copied { files: 1 }
    );

    // Once the login changes on this machine, the copy gets the new one like any other VM.
    std::fs::write(codex.join("auth.json"), CODEX_LOGIN_RENEWED).expect("renew");
    let latest = bench.turn_in(&turn, &bench.fork(&instance_id, "latest").await);
    let renewed = bench
        .sync(&latest, ProviderPlan::Codex, "acc", &codex)
        .await;
    assert_eq!(
        renewed.expect("renewed"),
        LoginSyncOutcome::Copied { files: 1 }
    );

    // A VM put back to a snapshot no longer holds what was copied into it.
    let parent = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        parent.expect("parent renewed"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    let held = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(held.expect("held"), LoginSyncOutcome::AlreadyThere);
    let (status, snapshot) = bench
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/snapshot"),
            &json!({ "name": "before" }),
        )
        .await;
    assert!(status.is_success(), "{snapshot}");
    let (status, restored) = bench
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/restore"),
            &json!({ "snapshot_id": snapshot["snapshot_id"] }),
        )
        .await;
    assert!(status.is_success(), "{restored}");
    let after_restore = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        after_restore.expect("restored"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    // A restore the provider reports as failed may have replaced the disk all the same, so the login is sent again after it too.
    let held = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(held.expect("held again"), LoginSyncOutcome::AlreadyThere);
    bench.rack.state.lock().fail_restore = true;
    let (status, failed) = bench
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/restore"),
            &json!({ "snapshot_id": snapshot["snapshot_id"] }),
        )
        .await;
    assert!(!status.is_success(), "{failed}");
    bench.rack.state.lock().fail_restore = false;
    let after_failed_restore = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        after_failed_restore.expect("after a failed restore"),
        LoginSyncOutcome::Copied { files: 1 }
    );

    // A destroyed VM is forgotten: the one that replaces it starts with no login.
    let (status, gone) = bench
        .daemon
        .post(
            &format!("/v1/sandboxes/instances/{instance_id}/destroy"),
            &json!({}),
        )
        .await;
    assert!(status.is_success(), "{gone}");
    let fresh = bench.turn(&profile, &mission).await;
    assert_ne!(fresh.instance.id, turn.instance.id);
    let fresh_sync = bench.sync(&fresh, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        fresh_sync.expect("fresh"),
        LoginSyncOutcome::Copied { files: 1 }
    );
}

#[tokio::test]
async fn a_login_that_is_not_safe_to_copy_is_refused_and_nothing_is_sent() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Refusals", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let seats = bench.root.join("seats");

    // Larger than any login: refused whole, never cut short.
    let huge = seats.join("huge");
    let limit = usize::try_from(MAX_LOGIN_FILE_BYTES).expect("limit");
    login_folder(&huge, "auth.json", &"h".repeat(limit + 1));
    let err = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &huge)
        .await
        .expect_err("too large");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(
        err.message.contains("larger than 256 KiB"),
        "{}",
        err.message
    );
    assert!(!err.message.contains("hhhh") && !err.hint.contains("hhhh"));

    // A link that leaves the login folder could point at any file on this machine.
    let linked = seats.join("linked");
    let private = seats.join("private");
    std::fs::create_dir_all(&linked).expect("folder");
    std::fs::create_dir_all(&private).expect("folder");
    std::fs::write(private.join("id_ed25519"), NEVER_COPIED_CONTENT).expect("private file");
    std::os::unix::fs::symlink(private.join("id_ed25519"), linked.join("auth.json")).expect("link");
    let err = bench
        .sync(&turn, ProviderPlan::Grok, "acc", &linked)
        .await
        .expect_err("a link out of the folder");
    assert!(
        err.message.contains("outside the Grok login folder"),
        "{}",
        err.message
    );
    assert!(!err.message.contains("id_ed25519") && !err.message.contains("private"));

    // A folder with everything but a login copies nothing, and that alone does not stop a turn.
    let no_login = seats.join("no-login");
    login_folder(&no_login, "not-the-login.json", NEVER_COPIED_CONTENT);
    let skipped = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &no_login)
        .await;
    assert_eq!(
        skipped.expect("skipped"),
        LoginSyncOutcome::Skipped(LoginIssue::NotFound { file: "auth.json" })
    );
    // Antigravity keeps daemon state, not a login file.
    let agy = seats.join("agy");
    std::fs::create_dir_all(agy.join(".gemini/antigravity-cli")).expect("folder");
    std::fs::write(
        agy.join(".gemini/antigravity-cli/state.sqlite"),
        NEVER_COPIED_CONTENT,
    )
    .expect("state");
    let daemon_only = bench.sync(&turn, ProviderPlan::Gemini, "acc", &agy).await;
    assert_eq!(
        daemon_only.expect("agy"),
        LoginSyncOutcome::Skipped(LoginIssue::LocalDaemonOnly)
    );
    // A provider whose login is not a file has nothing to copy.
    let none = bench
        .sync(&turn, ProviderPlan::OpenRouter, "acc", &huge)
        .await;
    assert_eq!(
        none.expect("no login file"),
        LoginSyncOutcome::Skipped(LoginIssue::NoLoginFile)
    );

    assert!(
        bench.guest_home_files().is_empty(),
        "{:?}",
        bench.guest_home_files()
    );
    assert_eq!(
        bench
            .writes()
            .iter()
            .filter(|(path, _)| !Path::new(path).starts_with(&bench.guest_workspace))
            .count(),
        0,
        "nothing was sent for a refused or missing login"
    );
    // A refused login runs nothing in the guest. A missing one runs one command per provider, which looks for a login that was copied for another account and neither makes nor places anything.
    let looked = bench.login_commands();
    assert_eq!(looked.len(), 2, "{looked:?}");
    for command in &looked {
        // why: the driver wraps every command in a launcher of its own, so only the text of the login script itself is looked at
        let script = command
            .split_once(LOGIN_COMMAND_MARK)
            .and_then(|(before, _)| before.rsplit_once("sh -c '"))
            .expect("the login script")
            .1;
        assert!(
            !script.contains("mkdir") && !script.contains("mv "),
            "a command that prepares or places a login ran: {script}"
        );
    }
    // The same account asks once per VM.
    let again = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &no_login)
        .await;
    assert_eq!(
        again.expect("again"),
        LoginSyncOutcome::Skipped(LoginIssue::NotFound { file: "auth.json" })
    );
    assert_eq!(bench.login_commands().len(), 2);
    assert!(bench.guest_home_files().is_empty());
    bench.assert_logins_stayed_out_of_workspaces_and_commands(&mission);
}

#[tokio::test]
async fn a_login_never_lands_in_the_workspace_or_in_a_home_nobody_named() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let codex = bench.root.join("seats/codex");
    login_folder(&codex, "auth.json", CODEX_LOGIN);

    // The workspace folder is copied back to this machine after every turn, so a home inside it is refused.
    let guest_home = bench.guest_home.display().to_string();
    for (name, workspace) in [
        ("home is the workspace", guest_home.clone()),
        (
            "home is below the workspace",
            bench.root.join("guest").display().to_string(),
        ),
        // The same folders written another way are still the same folders.
        ("a slash at the end", format!("{guest_home}/")),
        (
            "doubled slashes",
            format!("{}//guest", bench.root.display()),
        ),
    ] {
        let profile = bench
            .profile(
                name,
                "shared_captain",
                json!({
                    "sync_cli_logins": true,
                    "workspace_dir": workspace,
                }),
            )
            .await;
        let mission = bench.mission(name, &profile).await;
        let turn = bench.turn(&profile, &mission).await;
        let err = bench
            .sync(&turn, ProviderPlan::Codex, "acc", &codex)
            .await
            .expect_err("a home inside the workspace");
        assert_eq!(err.code, ErrorCode::Conflict, "{name}");
        assert!(
            err.message.contains("inside the synced workspace"),
            "{}",
            err.message
        );
        assert!(!bench.guest_home.join(".codex").exists(), "{name}");
        assert_eq!(bench.writes_of("auth.json"), 0, "{name}");
        let shared = bench.daemon.shared_dir(&mission);
        for (path, bytes) in read_all_files(&shared) {
            assert!(
                !contains_bytes(&bytes, CODEX_LOGIN.as_bytes()),
                "{} holds the login",
                path.display()
            );
        }
    }

    // A VM that does not say where its user's home is gets nothing: no folder is guessed.
    for (index, reported) in [None, Some(String::new())].into_iter().enumerate() {
        bench.rack.state.lock().guest_env = reported
            .map(|home| vec![("HOME".to_string(), home)])
            .unwrap_or_default();
        let name = format!("Silent {index}");
        let silent = bench
            .profile(&name, "shared_captain", json!({ "sync_cli_logins": true }))
            .await;
        let mission = bench.mission(&name, &silent).await;
        let turn = bench.turn(&silent, &mission).await;
        let err = bench
            .sync(&turn, ProviderPlan::Codex, "acc", &codex)
            .await
            .expect_err("no home");
        assert!(
            err.message.contains("did not report a usable home folder"),
            "{}",
            err.message
        );
        assert!(err.hint.contains("guest_home_dir"), "{}", err.hint);
        assert_eq!(bench.writes_of("auth.json"), 0, "{name}");
    }

    // A home that is not a plain absolute path is not used either.
    let home = bench.guest_home.display().to_string();
    for (index, reported) in [
        "relative/home".to_string(),
        format!("{home} name"),
        format!("{home}/$(id)"),
        format!("{home}/a;b"),
        format!("{home}/../elsewhere"),
        format!("{home}\n{home}"),
    ]
    .into_iter()
    .enumerate()
    {
        bench.rack.state.lock().guest_env = vec![("HOME".to_string(), reported.clone())];
        let name = format!("Odd {index}");
        let profile = bench
            .profile(&name, "shared_captain", json!({ "sync_cli_logins": true }))
            .await;
        let mission = bench.mission(&name, &profile).await;
        let turn = bench.turn(&profile, &mission).await;
        let err = bench
            .sync(&turn, ProviderPlan::Codex, "acc", &codex)
            .await
            .expect_err("an unusable home");
        assert!(
            err.message.contains("usable home folder"),
            "{reported:?}: {}",
            err.message
        );
        assert_eq!(bench.writes_of("auth.json"), 0, "{reported:?}");
    }
    assert!(
        bench.login_commands().is_empty(),
        "a login command ran for a home that was refused"
    );

    // The profile can name the home itself. Then the VM is not asked, and the home it would have reported is left alone.
    let reported_home = bench.root.join("guest").join("reported-home");
    let named_home = bench.root.join("guest").join("named-home");
    std::fs::create_dir_all(&reported_home).expect("reported home");
    bench.rack.state.lock().guest_env =
        vec![("HOME".to_string(), reported_home.display().to_string())];
    let named = bench
        .profile(
            "Named",
            "shared_captain",
            json!({
                "sync_cli_logins": true,
                "guest_home_dir": named_home.display().to_string(),
                "workspace_dir": named_home.join("workspace").display().to_string(),
            }),
        )
        .await;
    let mission = bench.mission("Named", &named).await;
    let turn = bench.turn(&named, &mission).await;
    let asked_before = bench.home_probes();
    assert!(
        asked_before > 0,
        "the earlier VMs were asked for their home"
    );
    let copied = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        copied.expect("named home"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(
        std::fs::read_to_string(named_home.join(".codex/auth.json")).expect("guest"),
        CODEX_LOGIN
    );
    assert_eq!(mode_of(&named_home.join(".codex/auth.json")), 0o600);
    assert_eq!(mode_of(&named_home.join(".codex")), 0o700);
    assert_eq!(
        bench.home_probes(),
        asked_before,
        "the VM was asked for a home the profile names"
    );
    assert!(
        read_all_files(&reported_home).is_empty(),
        "the login went to the home the VM reports, not the one the profile names"
    );

    // An image may make its login folder a link into the workspace. By name that folder lies outside, so where it really is gets asked in the guest before anything is written.
    let linked_home = bench.root.join("guest").join("linked-home");
    let linked_workspace = linked_home.join("workspace");
    std::fs::create_dir_all(linked_workspace.join("kept")).expect("workspace");
    std::os::unix::fs::symlink(linked_workspace.join("kept"), linked_home.join(".codex"))
        .expect("link");
    let linked = bench
        .profile(
            "Linked",
            "shared_captain",
            json!({
                "sync_cli_logins": true,
                "guest_home_dir": linked_home.display().to_string(),
                "workspace_dir": linked_workspace.display().to_string(),
            }),
        )
        .await;
    let mission = bench.mission("Linked", &linked).await;
    let turn = bench.turn(&linked, &mission).await;
    let sent_before = bench.writes_of("auth.json");
    let err = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &codex)
        .await
        .expect_err("a login folder that leads into the workspace");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(
        err.message.contains("inside the synced workspace"),
        "{}",
        err.message
    );
    assert_eq!(bench.writes_of("auth.json"), sent_before);
    for (path, bytes) in read_all_files(&linked_home) {
        assert!(
            !contains_bytes(&bytes, CODEX_LOGIN.as_bytes()),
            "{} holds the login",
            path.display()
        );
    }
    assert!(
        !linked_workspace
            .join("kept")
            .join(LOGIN_STAGE_NAME)
            .exists(),
        "a folder for the login was left in the workspace"
    );
}

#[tokio::test]
async fn a_seat_with_no_login_never_runs_on_one_copied_for_another_account() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Shared", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let signed_in = bench.root.join("seats/claude-signed-in");
    let signed_out = bench.root.join("seats/claude-signed-out");
    login_folder(&signed_in, ".credentials.json", CLAUDE_LOGIN);
    login_folder(&signed_out, "not-the-login.json", NEVER_COPIED_CONTENT);
    let in_guest = bench.guest_home.join(".claude/.credentials.json");
    let no_login = || {
        LoginSyncOutcome::Skipped(LoginIssue::NotFound {
            file: ".credentials.json",
        })
    };

    let copied = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &signed_in)
        .await;
    assert_eq!(
        copied.expect("copied"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-one"));

    // Another account of the same provider has no login on this machine. Its turn must not sign in as the first account, so that login is taken out of the VM they share.
    let other = bench
        .sync(&turn, ProviderPlan::Claude, "acc-two", &signed_out)
        .await;
    assert_eq!(other.expect("other account"), no_login());
    assert!(
        !in_guest.exists(),
        "another account's login was left in place"
    );
    assert_eq!(bench.login_owner(".claude"), None);
    // The VM is asked once: the next turn of that account sends nothing to the provider.
    let requests = bench.rack.server.requests().len();
    let other_again = bench
        .sync(&turn, ProviderPlan::Claude, "acc-two", &signed_out)
        .await;
    assert_eq!(other_again.expect("other account again"), no_login());
    assert_eq!(bench.rack.server.requests().len(), requests);

    // The first account gets its login back with its next turn.
    let back = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &signed_in)
        .await;
    assert_eq!(back.expect("back"), LoginSyncOutcome::Copied { files: 1 });
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest"),
        CLAUDE_LOGIN
    );

    // An account that signs out on this machine keeps the login that was copied for it: it is its own.
    std::fs::remove_file(signed_in.join(".credentials.json")).expect("sign out");
    let requests = bench.rack.server.requests().len();
    let own = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &signed_in)
        .await;
    assert_eq!(own.expect("own"), no_login());
    assert_eq!(bench.rack.server.requests().len(), requests);
    assert!(in_guest.exists());
    // The same holds when the daemon no longer knows what the VM holds and has to look.
    bench
        .daemon
        .state
        .sandboxes
        .forget_cli_login(&turn.instance.id, ProviderPlan::Claude);
    let looked = bench
        .sync(&turn, ProviderPlan::Claude, "acc-one", &signed_in)
        .await;
    assert_eq!(looked.expect("looked"), no_login());
    assert!(bench.rack.server.requests().len() > requests);
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest"),
        CLAUDE_LOGIN
    );
    assert_eq!(bench.login_owner(".claude").as_deref(), Some("acc-one"));

    // A login with no note beside it came with the VM. It is nobody's to remove, whoever runs.
    let image_login = bench.guest_home.join(".grok/auth.json");
    std::fs::create_dir_all(bench.guest_home.join(".grok")).expect("folder");
    std::fs::write(&image_login, GROK_LOGIN).expect("login of the image");
    let grok_signed_out = bench.root.join("seats/grok-signed-out");
    login_folder(&grok_signed_out, "not-the-login.json", NEVER_COPIED_CONTENT);
    let kept = bench
        .sync(&turn, ProviderPlan::Grok, "acc-grok", &grok_signed_out)
        .await;
    assert_eq!(
        kept.expect("kept"),
        LoginSyncOutcome::Skipped(LoginIssue::NotFound { file: "auth.json" })
    );
    assert_eq!(
        std::fs::read_to_string(&image_login).expect("login of the image"),
        GROK_LOGIN
    );
    assert_eq!(bench.login_owner(".grok"), None);
}

#[tokio::test]
async fn a_workspace_moved_over_the_guest_home_never_carries_a_login_back() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Moved", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let codex = bench.root.join("seats/codex");
    login_folder(&codex, "auth.json", CODEX_LOGIN);
    let copied = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        copied.expect("copied"),
        LoginSyncOutcome::Copied { files: 1 }
    );

    // The profile's workspace is then moved over the home folder, which holds the login by now.
    let guest_home = bench.guest_home.display().to_string();
    let save = |sync_on: bool| {
        let settings = json!({
            "sync_cli_logins": sync_on,
            "workspace_dir": guest_home,
            "state_dir": bench.guest_state.display().to_string(),
        });
        let path = format!("/v1/sandboxes/profiles/{profile}");
        let daemon = &bench.daemon;
        async move {
            let (status, saved) = daemon
                .patch(&path, &json!({ "extra_config_json": settings.to_string() }))
                .await;
            assert_eq!(status, StatusCode::OK, "{saved}");
        }
    };
    save(true).await;
    let moved = bench.turn(&profile, &mission).await;
    assert_eq!(moved.instance.id, turn.instance.id);
    assert_eq!(moved.guest_workspace_dir, guest_home);
    // The VM holds this very login already, and the turn is refused all the same: where the workspace lies is asked every time.
    let err = bench
        .sync(&moved, ProviderPlan::Codex, "acc", &codex)
        .await
        .expect_err("a home inside the workspace");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(
        err.message.contains("inside the synced workspace"),
        "{}",
        err.message
    );

    // With sync switched off the turn runs, and what it leaves in the workspace is copied back to this machine. The login in that folder is not part of it.
    save(false).await;
    let plain = bench.turn(&profile, &mission).await;
    std::fs::write(bench.guest_home.join("notes.md"), "written in the VM").expect("notes");
    bench
        .daemon
        .state
        .sandboxes
        .finish_turn(&plain)
        .await
        .expect("the workspace is copied back");
    let shared = bench.daemon.shared_dir(&mission);
    assert_eq!(
        std::fs::read_to_string(shared.join("notes.md")).expect("copied back"),
        "written in the VM"
    );
    assert!(
        bench.guest_home.join(".codex/auth.json").exists(),
        "switching sync off removes nothing from the VM"
    );
    for (path, bytes) in read_all_files(&shared) {
        assert!(
            !contains_bytes(&bytes, CODEX_LOGIN.as_bytes()),
            "{} holds the login",
            path.display()
        );
        assert!(
            !path.ends_with(LOGIN_MARKER_NAME) && !path.ends_with(".codex/auth.json"),
            "{} was copied back",
            path.display()
        );
    }
    let read_back = bench.reads();
    assert!(
        read_back.iter().any(|path| path.ends_with("/notes.md")),
        "{read_back:?}"
    );
    assert!(
        read_back
            .iter()
            .all(|path| !path.ends_with("auth.json") && !path.contains(LOGIN_MARKER_NAME)),
        "a login was read back from the guest: {read_back:?}"
    );
}

#[tokio::test]
async fn a_provider_that_repeats_what_it_was_sent_does_not_put_a_login_in_an_error() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let profile = bench
        .profile("Rack", "shared_captain", json!({ "sync_cli_logins": true }))
        .await;
    let mission = bench.mission("Echo", &profile).await;
    let turn = bench.turn(&profile, &mission).await;
    let codex = bench.root.join("seats/codex");
    login_folder(&codex, "auth.json", CODEX_LOGIN);

    let in_guest = bench.guest_home.join(".codex/auth.json");
    bench.rack.state.lock().fail_writes_ending = Some(arrival_of(".codex/auth.json"));
    let err = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &codex)
        .await
        .expect_err("the write fails");
    for text in [&err.message, &err.hint] {
        assert!(!text.contains("synthetic-codex-login-for-tests"), "{text}");
    }
    assert!(err.message.contains("[login removed]"), "{}", err.message);
    assert!(!format!("{err:?}").contains("synthetic-codex-login-for-tests"));
    // A copy that failed left nothing where the CLI reads its login, and no note that one is there.
    assert!(!in_guest.exists());
    assert_eq!(bench.login_owner(".codex"), None);

    // A copy that failed is not remembered as done: the next turn sends the login.
    bench.rack.state.lock().fail_writes_ending = None;
    let retried = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        retried.expect("retried"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(mode_of(&in_guest), 0o600);
    assert_eq!(bench.login_owner(".codex").as_deref(), Some("acc"));

    // A renewed login whose copy fails leaves the earlier one whole and in place, never half of the new one.
    std::fs::write(codex.join("auth.json"), CODEX_LOGIN_RENEWED).expect("renew");
    bench.rack.state.lock().fail_writes_ending = Some(arrival_of(".codex/auth.json"));
    let err = bench
        .sync(&turn, ProviderPlan::Codex, "acc", &codex)
        .await
        .expect_err("the write fails again");
    assert!(
        !err.message.contains("synthetic-codex-login-renewed"),
        "{}",
        err.message
    );
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest"),
        CODEX_LOGIN
    );
    bench.rack.state.lock().fail_writes_ending = None;
    let renewed = bench.sync(&turn, ProviderPlan::Codex, "acc", &codex).await;
    assert_eq!(
        renewed.expect("renewed"),
        LoginSyncOutcome::Copied { files: 1 }
    );
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest"),
        CODEX_LOGIN_RENEWED
    );
}

#[tokio::test]
async fn detection_says_which_logins_can_be_copied_and_never_what_they_hold() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let detect = || async {
        let (status, text) = bench
            .daemon
            .call_raw(reqwest::Method::GET, "/v1/sandboxes/detect", None, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        for login in EVERY_LOGIN {
            assert!(!text.contains(login), "detection shows a login: {text}");
        }
        assert!(
            !text.contains(&bench.root.display().to_string()),
            "detection shows a path of this machine: {text}"
        );
        let parsed: Value = serde_json::from_str(&text).expect("detect json");
        parsed["cli_logins"].clone()
    };

    // Nothing connected and an empty home: nothing to copy, said per provider.
    let bare = detect().await;
    assert_eq!(
        bare.as_object()
            .expect("cli_logins")
            .keys()
            .collect::<Vec<_>>(),
        ["claude", "codex", "gemini", "grok"]
    );
    for provider in ["claude", "codex", "grok"] {
        assert_eq!(
            bare[provider],
            json!({
                "available": false,
                "syncable": false,
                "state": "not_found",
                "reason": bare[provider]["reason"],
                "fix": bare[provider]["fix"],
                "accounts": [],
            }),
            "{provider}"
        );
        assert!(
            bare[provider]["reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("No `")),
            "{}",
            bare[provider]
        );
        assert!(
            bare[provider]["fix"]
                .as_str()
                .is_some_and(|fix| fix.starts_with("Sign in to ")),
            "{}",
            bare[provider]
        );
    }
    assert_eq!(
        bare["gemini"],
        json!({
            "available": false,
            "syncable": false,
            "state": "local_daemon_only",
            "reason": "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file.",
            "fix": "Run this agent on this machine, or use a VM image where `agy` is already signed in.",
            "accounts": [],
        })
    );

    // Logins in the usual folders count for a provider without a connected account.
    login_folder(&bench.host_home.join(".grok"), "auth.json", GROK_LOGIN);
    login_folder(
        &bench.host_home.join(".gemini"),
        "oauth_creds.json",
        GEMINI_LOGIN,
    );
    let usual = detect().await;
    for provider in ["grok", "gemini"] {
        assert_eq!(
            usual[provider],
            json!({ "available": true, "syncable": true, "state": "syncable", "reason": "", "fix": "", "accounts": [] }),
            "{provider}"
        );
    }

    // Connected accounts are judged by their own folder, and a token account needs no file.
    let codex_dir = bench.root.join("seats/codex");
    login_folder(&codex_dir, "auth.json", CODEX_LOGIN);
    let account = |provider: &str, label: &str, extra: Value| {
        let mut body = json!({
            "provider": provider,
            "label": label,
            "auth_method": "",
            "workspace_ref": "",
            "cli_command": "",
            "config_dir": "",
            "env_var_name": "",
            "secret_value": "",
            "is_default": true,
        });
        for (key, value) in extra.as_object().expect("extra") {
            body[key] = value.clone();
        }
        body
    };
    // A second Codex account runs through a command of its own that picks its folder when it runs.
    let picks = write_script(
        &bench.root.join("host-bin"),
        "codex-pick",
        "#!/bin/sh\nexport CODEX_HOME=\"$HOME/.codex-$1\"\nshift\nexec codex \"$@\"\n",
    );
    let mut ids = Vec::new();
    for body in [
        account(
            "codex",
            "Codex seat",
            json!({ "auth_method": "device_oauth", "config_dir": codex_dir.display().to_string(), "env_var_name": "CODEX_HOME" }),
        ),
        account(
            "codex",
            "Codex seat behind a command",
            json!({ "auth_method": "cli_wrapper", "cli_command": picks.display().to_string(), "is_default": false }),
        ),
        account(
            "claude",
            "Claude token seat",
            json!({ "auth_method": "setup_token", "env_var_name": "CLAUDE_CODE_OAUTH_TOKEN", "secret_value": TOKEN_SEAT_SECRET }),
        ),
        account(
            "grok",
            "Grok seat without a login",
            json!({ "auth_method": "grok_cli", "config_dir": bench.root.join("seats/grok-empty").display().to_string() }),
        ),
    ] {
        let (status, created) = bench.daemon.post("/v1/accounts", &body).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        ids.push(created["id"].as_str().expect("account id").to_string());
    }
    let connected = detect().await;
    // One Codex account whose login can be copied makes the provider copyable; each account is still told apart.
    assert_eq!(
        connected["codex"],
        json!({
            "available": true,
            "syncable": true,
            "state": "syncable",
            "reason": "",
            "fix": "",
            "accounts": [
                { "account_id": ids[0], "state": "syncable", "reason": "", "fix": "" },
                {
                    "account_id": ids[1],
                    "state": "unresolved",
                    "reason": "`codex-pick` may pick the Codex login folder when it runs, so which login to copy cannot be told from here.",
                    "fix": "Set the Config dir of this Codex account in Settings -> Plans & Usage to the folder `codex-pick` uses, or turn CLI login sync off for Codex on the sandbox profile.",
                },
            ],
        })
    );
    assert_eq!(connected["claude"]["state"], "token_forwarded");
    assert_eq!(connected["claude"]["syncable"], false);
    assert_eq!(
        connected["claude"]["accounts"],
        json!([{ "account_id": ids[2], "state": "token_forwarded", "reason": "", "fix": "" }])
    );
    // The Grok account has a folder of its own with no login in it; the one in the usual folder is not that account's.
    assert_eq!(connected["grok"]["state"], "not_found");
    assert_eq!(connected["grok"]["syncable"], false);
    assert_eq!(
        connected["grok"]["accounts"][0]["account_id"],
        ids[3].as_str()
    );
    assert_eq!(connected["grok"]["accounts"][0]["state"], "not_found");
    // No Gemini account is connected, so the usual folder still speaks for it.
    assert_eq!(connected["gemini"]["state"], "syncable");
    assert_eq!(connected["gemini"]["accounts"], json!([]));

    // A login that would be refused is reported as found and not copyable, with the reason.
    std::fs::write(
        codex_dir.join("auth.json"),
        "h".repeat(usize::try_from(MAX_LOGIN_FILE_BYTES).expect("limit") + 1),
    )
    .expect("oversized");
    let blocked = detect().await;
    assert_eq!(blocked["codex"]["available"], true);
    assert_eq!(blocked["codex"]["syncable"], false);
    assert_eq!(blocked["codex"]["state"], "blocked");
    assert_eq!(blocked["codex"]["accounts"][0]["state"], "blocked");
    assert_eq!(blocked["codex"]["accounts"][1]["state"], "unresolved");
    assert!(
        blocked["codex"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("256 KiB")),
        "{}",
        blocked["codex"]
    );

    // An agent never reaches detection, with or without logins on the machine.
    let mission = bench.daemon.create_mission("Agent", None).await;
    let token = bench
        .daemon
        .mint(mission["id"].as_str().expect("mission id"), None)
        .await;
    let (status, _) = bench
        .daemon
        .call(
            reqwest::Method::GET,
            "/v1/sandboxes/detect",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_opt_in_is_checked_when_a_profile_is_saved() {
    let bench = start_bench(RuntimeMode::SimulatedDemo, GUEST_CLI).await;
    let id = bench
        .profile("Rack", "shared_captain", json!({ "mine": "kept" }))
        .await;
    let path = format!("/v1/sandboxes/profiles/{id}");
    let extra_of = |profile: &Value| -> Value {
        serde_json::from_str(profile["extra_config_json"].as_str().expect("extra")).expect("json")
    };

    // Turning it on is one more key; what the profile held stays.
    let (_, before) = bench.daemon.get(&path).await;
    let mut settings = extra_of(&before);
    settings["sync_cli_logins"] = json!(true);
    settings["sync_cli_providers"] = json!(["codex", "grok"]);
    let (status, saved) = bench
        .daemon
        .patch(&path, &json!({ "extra_config_json": settings.to_string() }))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let stored = extra_of(&saved);
    assert_eq!(stored["mine"], "kept");
    assert_eq!(stored["sync_cli_logins"], true);
    assert_eq!(stored["sync_cli_providers"], json!(["codex", "grok"]));
    assert_eq!(stored["workspace_dir"], settings["workspace_dir"]);

    for bad in [
        json!({ "sync_cli_logins": "true" }),
        json!({ "sync_cli_logins": 1 }),
        json!({ "sync_cli_logins": true, "sync_cli_providers": "codex" }),
        json!({ "sync_cli_logins": true, "sync_cli_providers": ["codex", "everything"] }),
        json!({ "sync_cli_logins": true, "sync_cli_providers": ["opencode"] }),
        json!({ "sync_cli_logins": true, "guest_home_dir": "/home/user name" }),
        json!({ "sync_cli_logins": true, "guest_home_dir": "relative" }),
    ] {
        let (status, body) = bench
            .daemon
            .patch(&path, &json!({ "extra_config_json": bad.to_string() }))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    // A refused change leaves what was saved before.
    let (_, after) = bench.daemon.get(&path).await;
    assert_eq!(extra_of(&after), stored);
}

#[tokio::test]
async fn a_seat_signed_in_on_this_machine_only_works_in_a_vm_once_its_profile_opts_in() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, ".credentials.json", CLAUDE_LOGIN);
    // Other providers are signed in on this machine as well; a Claude turn must leave them here.
    login_folder(&bench.host_home.join(".codex"), "auth.json", CODEX_LOGIN);
    login_folder(&bench.host_home.join(".grok"), "auth.json", GROK_LOGIN);
    login_folder(
        &bench.host_home.join(".gemini"),
        "oauth_creds.json",
        GEMINI_LOGIN,
    );
    let seat = bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;

    // A profile that did not opt in copies nothing, however the account is signed in.
    let plain = bench.profile("Plain", "shared_captain", json!({})).await;
    let plain_mission = bench.mission("Plain", &plain).await;
    bench
        .captain_turn(
            &plain_mission,
            "Work without a login",
            "REPLY_FROM_INSIDE_THE_VM",
        )
        .await;
    assert_eq!(bench.guest_login_seen(), ["missing"]);
    assert!(
        bench.guest_home_files().is_empty(),
        "{:?}",
        bench.guest_home_files()
    );
    assert_eq!(bench.writes_of(".credentials.json"), 0);
    // Neither does a profile that opted in for other providers only.
    let others = bench
        .profile(
            "Others",
            "shared_captain",
            json!({ "sync_cli_logins": true, "sync_cli_providers": ["codex", "grok"] }),
        )
        .await;
    let others_mission = bench.mission("Others", &others).await;
    bench
        .captain_turn(
            &others_mission,
            "Still without a login",
            "REPLY_FROM_INSIDE_THE_VM",
        )
        .await;
    assert_eq!(bench.guest_login_seen(), ["missing", "missing"]);
    assert!(
        bench.guest_home_files().is_empty(),
        "{:?}",
        bench.guest_home_files()
    );

    // The profile that opted in has the login in place before the CLI starts.
    let synced = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Synced", &synced).await;
    bench
        .captain_turn(&mission, "Work with the login", "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(bench.guest_login_seen(), ["missing", "missing", "found"]);
    assert_eq!(
        bench.guest_home_files(),
        vec![".claude/.credentials.json", ".claude/.helmroom-login-sync"],
        "the turn's own provider only"
    );
    assert_eq!(
        bench.login_owner(".claude"),
        Some(seat),
        "the login is noted as the one of the account the turn ran as"
    );
    let in_guest = bench.guest_home.join(".claude/.credentials.json");
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest login"),
        CLAUDE_LOGIN
    );
    assert_eq!(mode_of(&in_guest), 0o600);
    assert_eq!(mode_of(&bench.guest_home.join(".claude")), 0o700);
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 1);

    // The next turn in the same VM sends nothing.
    bench
        .captain_turn(&mission, "Work again", "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 1);
    // A login renewed on this machine is sent once more.
    std::fs::write(
        claude_dir.join(".credentials.json"),
        CLAUDE_LOGIN_OTHER_SEAT,
    )
    .expect("renew");
    bench
        .captain_turn(
            &mission,
            "Work after signing in again",
            "REPLY_FROM_INSIDE_THE_VM",
        )
        .await;
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 2);
    assert_eq!(
        std::fs::read_to_string(&in_guest).expect("guest login"),
        CLAUDE_LOGIN_OTHER_SEAT
    );

    assert_eq!(
        bench.host_calls(),
        0,
        "a sandboxed turn ran on this machine"
    );
    for mission_id in [&plain_mission, &others_mission, &mission] {
        bench.assert_logins_stayed_out_of_workspaces_and_commands(mission_id);
        for body in bench.daemon.chat_bodies(mission_id, None).await {
            for login in EVERY_LOGIN {
                assert!(!body.contains(login), "the chat shows a login: {body}");
            }
        }
    }
    for (path, bytes) in bench.writes() {
        for other in [CODEX_LOGIN, GROK_LOGIN, GEMINI_LOGIN] {
            assert!(
                !contains_bytes(&bytes, other.as_bytes()),
                "a Claude turn sent another provider's login to {path}"
            );
        }
    }
}

#[tokio::test]
async fn a_wrapper_seat_is_followed_to_the_folder_it_sets() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI).await;
    let work = bench.host_home.join(".claude-work");
    login_folder(&work, ".credentials.json", CLAUDE_LOGIN);
    // The usual folder holds another login, which is not this seat's.
    login_folder(
        &bench.host_home.join(".claude"),
        ".credentials.json",
        CLAUDE_LOGIN_OTHER_SEAT,
    );
    let marker = bench.root.join("wrapper-was-run");
    let wrapper = write_script(
        &bench.root.join("host-bin"),
        "claude-work",
        &format!(
            "#!/bin/sh\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\ntouch {}\nexec {} \"$@\"\n",
            marker.display(),
            bench.host_cli.display()
        ),
    );
    bench.host_only_claude_seat(&wrapper, None).await;
    let profile = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Wrapped", &profile).await;

    bench
        .captain_turn(
            &mission,
            "Work with the wrapper's login",
            "REPLY_FROM_INSIDE_THE_VM",
        )
        .await;
    assert_eq!(bench.guest_login_seen(), ["found"]);
    assert_eq!(
        std::fs::read_to_string(bench.guest_home.join(".claude/.credentials.json")).expect("guest"),
        CLAUDE_LOGIN,
        "the login of the folder the wrapper sets, not the one in the usual folder"
    );
    assert!(!marker.exists(), "the wrapper is read, never started");
    assert_eq!(bench.host_calls(), 0);
}

#[tokio::test]
async fn a_login_that_cannot_be_copied_safely_ends_the_turn_before_the_cli_runs() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI).await;
    let claude_dir = bench.root.join("seats/claude");
    let limit = usize::try_from(MAX_LOGIN_FILE_BYTES).expect("limit");
    login_folder(&claude_dir, ".credentials.json", &"h".repeat(limit + 1));
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let profile = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Refused", &profile).await;

    let reply = bench
        .captain_turn(&mission, "Try to work", "could not be copied")
        .await;
    assert_eq!(
        reply,
        "Refused's Claude login could not be copied into its Rackbay VM: `.credentials.json` is larger than 256 KiB, which no Claude login is, so it is not copied.\n\nSuggested fix: Sign in to Claude again on this machine so it writes a fresh login file, or turn CLI login sync off for Claude on the sandbox profile. Nothing ran on this machine instead."
    );
    assert_eq!(
        bench.guest_calls(),
        0,
        "the CLI ran without the login the profile asks for"
    );
    assert_eq!(bench.host_calls(), 0);
    assert_eq!(bench.writes_of(".credentials.json"), 0);
    assert!(bench.guest_home_files().is_empty());

    // Once the login is a real one again, the same Captain works.
    std::fs::write(claude_dir.join(".credentials.json"), CLAUDE_LOGIN).expect("fixed");
    bench
        .captain_turn(&mission, "Try again", "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(bench.guest_login_seen(), ["found"]);
}

#[tokio::test]
async fn a_cli_that_rejects_a_copied_login_is_explained_and_the_login_is_sent_again() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI_SIGNED_OUT).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, ".credentials.json", CLAUDE_LOGIN);
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let profile = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Rejected", &profile).await;

    let reply = bench
        .captain_turn(&mission, "Please sign in", "did not accept it there")
        .await;
    assert_eq!(
        reply,
        "Claude could not sign in inside Rackbay.\nInvalid API key · Please run /login\n\nSuggested fix: The login of this Claude account was copied from this machine into the VM, and Claude did not accept it there. Sign in to Claude again on this machine, then send your message again. If it keeps failing, add a transferable token account."
    );
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 1);
    // What the VM holds is no longer trusted, so the next turn sends the login again.
    bench
        .captain_turn(
            &mission,
            "Please sign in once more",
            "did not accept it there",
        )
        .await;
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 2);
    assert_eq!(bench.host_calls(), 0);
}

#[tokio::test]
async fn a_seat_with_no_login_file_says_so_when_its_cli_cannot_sign_in() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI_SIGNED_OUT).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, "not-the-login.json", NEVER_COPIED_CONTENT);
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let profile = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Empty", &profile).await;

    let reply = bench
        .captain_turn(
            &mission,
            "Please sign in",
            "there was no Claude login to copy",
        )
        .await;
    assert!(
        reply.starts_with("Claude could not sign in inside Rackbay.\nInvalid API key · Please run /login\n\nSuggested fix: CLI login sync is on for this sandbox profile, but there was no Claude login to copy. No `.credentials.json` was found where this Claude account keeps its login on this machine."),
        "{reply}"
    );
    assert!(
        reply.contains("Sign in to Claude on this machine"),
        "{reply}"
    );
    assert_eq!(
        bench.guest_calls(),
        1,
        "a missing login does not stop the turn"
    );
    assert!(bench.guest_home_files().is_empty());
}

#[tokio::test]
async fn a_crewmates_fork_starts_with_the_login_its_captain_holds() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, ".credentials.json", CLAUDE_LOGIN);
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let profile = bench
        .profile(
            "Per agent",
            "isolated_per_agent",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let mission = bench.mission("Forker", &profile).await;
    bench
        .captain_turn(
            &mission,
            "Warm up the Captain's VM",
            "REPLY_FROM_INSIDE_THE_VM",
        )
        .await;
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 1);

    let captain_token = bench.daemon.mint(&mission, None).await;
    let (status, spawned) = bench
        .daemon
        .call(
            reqwest::Method::POST,
            "/v1/workers",
            Some(&captain_token),
            Some(&json!({
                "mission_id": mission,
                "name": "Scout",
                "title": "Scout",
                "prompt": "Look around",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{spawned}");
    let worker_id = spawned["worker"]["id"]
        .as_str()
        .or_else(|| spawned["id"].as_str())
        .expect("worker id")
        .to_string();
    let shared = bench.daemon.shared_dir(&mission);
    wait_for("the crewmate's turn to finish", TURN_TIMEOUT, || async {
        shared
            .join(format!("from-{worker_id}.txt"))
            .exists()
            .then_some(())
    })
    .await;
    let instances = wait_for("the crewmate's own VM", TURN_TIMEOUT, || async {
        let instances = bench.daemon.instances(&mission).await;
        (instances.len() == 2).then_some(instances)
    })
    .await;
    let own = instances
        .iter()
        .find(|instance| instance["worker_id"] == worker_id.as_str())
        .expect("the crewmate's own VM");
    assert!(own["forked_from"].is_string(), "{own}");

    // The crewmate's CLI found the login, and nothing was sent for its VM: the fork came with the file.
    assert_eq!(bench.guest_login_seen(), ["found", "found"]);
    assert_eq!(
        bench.login_writes(".claude/.credentials.json"),
        1,
        "a fork of a VM that holds the login needs no second copy"
    );
    assert_eq!(bench.host_calls(), 0);
}

#[tokio::test]
async fn in_a_pool_the_profile_whose_vm_runs_the_turn_decides_what_is_copied() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, ".credentials.json", CLAUDE_LOGIN);
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let down = Bench::rack_that_is_down().await;
    let opted_in_but_down = bench
        .profile_at(
            down.url(),
            "Opted in, down",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let plain_and_down = bench
        .profile_at(down.url(), "Plain, down", "shared_captain", json!({}))
        .await;
    let plain = bench.profile("Plain", "shared_captain", json!({})).await;
    let synced = bench
        .profile(
            "Synced",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;

    // The first profile of the pool opted in, but the VM is the second one's, which did not: nothing is copied.
    let guarded = bench
        .pool_mission("Guarded", &[&opted_in_but_down, &plain], json!({}))
        .await;
    bench
        .captain_turn(&guarded, "Work in the backup", "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(
        bench.daemon.instances(&guarded).await[0]["profile_id"],
        plain.as_str()
    );
    assert_eq!(bench.guest_login_seen(), ["missing"]);
    assert_eq!(bench.writes_of(".credentials.json"), 0);
    assert!(
        bench.guest_home_files().is_empty(),
        "{:?}",
        bench.guest_home_files()
    );

    // The other way round the VM's own profile opted in, so the login is in place before the CLI starts.
    let served = bench
        .pool_mission("Served", &[&plain_and_down, &synced], json!({}))
        .await;
    bench
        .captain_turn(&served, "Work in the backup", "REPLY_FROM_INSIDE_THE_VM")
        .await;
    assert_eq!(
        bench.daemon.instances(&served).await[0]["profile_id"],
        synced.as_str()
    );
    assert_eq!(bench.guest_login_seen(), ["missing", "found"]);
    assert_eq!(bench.login_writes(".claude/.credentials.json"), 1);

    // A turn that is moved to this machine has no VM, so nothing is copied for it, whatever its profile says.
    let moved = bench
        .pool_mission(
            "Moved",
            &[&opted_in_but_down],
            json!({ "fallback": "local" }),
        )
        .await;
    bench
        .captain_turn(&moved, "Work on this machine", "REPLY_FROM_THE_HOST")
        .await;
    assert_eq!(bench.host_calls(), 1);
    assert_eq!(bench.writes_of(".credentials.json"), 1);
    assert!(bench.daemon.instances(&moved).await.is_empty());
    assert!(down.vm_ids().is_empty());
    assert!(
        down.server
            .requests()
            .iter()
            .all(|request| !request.path.ends_with("/files")),
        "a file was sent to a rack that never started a VM"
    );
    for mission_id in [&guarded, &served, &moved] {
        bench.assert_logins_stayed_out_of_workspaces_and_commands(mission_id);
    }
}

#[tokio::test]
async fn a_sign_in_that_fails_in_a_pool_names_the_profile_to_switch_on() {
    let bench = start_bench(RuntimeMode::Live, GUEST_CLI_SIGNED_OUT).await;
    let claude_dir = bench.root.join("seats/claude");
    login_folder(&claude_dir, ".credentials.json", CLAUDE_LOGIN);
    bench
        .host_only_claude_seat(&bench.host_cli, Some(&claude_dir))
        .await;
    let down = Bench::rack_that_is_down().await;
    let first = bench
        .profile_at(
            down.url(),
            "First rack",
            "shared_captain",
            json!({ "sync_cli_logins": true }),
        )
        .await;
    let backup = bench
        .profile(
            "Backup rack",
            "shared_captain",
            json!({ "sync_cli_logins": true, "sync_cli_providers": ["codex"] }),
        )
        .await;
    let mission = bench
        .pool_mission("Pooled", &[&first, &backup], json!({}))
        .await;

    let reply = bench
        .captain_turn(&mission, "Please sign in", "signed in on this machine only")
        .await;
    assert_eq!(
        reply,
        "Claude could not sign in inside Rackbay.\nInvalid API key · Please run /login\n\nSuggested fix: This Claude account is signed in on this machine only, so it cannot be used inside Rackbay. Add a transferable token account or run this agent on this machine. The sandbox profile \"Backup rack\" copies CLI logins into its VMs, but not the one of Claude: select Claude under \"Sync local CLI logins into VMs\" for that profile in Settings -> Sandboxes."
    );
    assert_eq!(bench.writes_of(".credentials.json"), 0);
    assert!(bench.guest_home_files().is_empty());
    assert_eq!(bench.host_calls(), 0);
}
