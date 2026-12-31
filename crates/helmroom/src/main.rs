#![forbid(unsafe_code)]

mod client;
mod config;
mod connect;
mod hello;
mod help;
mod mcp_bridge;
mod moment;
mod open_cmd;
mod pins_cmd;
mod progress_cmd;
mod room;
mod sandbox_cmd;
mod scan;
mod schedules_cmd;
mod setup_cmd;
mod setup_tui;
mod skills_cmd;
mod status_cmd;
mod tui;
mod uninstall_cmd;
mod update_cmd;

use std::io::{self, IsTerminal, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};
use helmroom_core::contract::{
    AskInboxRequest, BroadcastChatRequest, BroadcastChatResponse, CreateMissionRequest,
    CreateProjectRequest, DEFAULT_APP_PORT, DestroyWorkerResponse, DoctorReport, HealthResponse,
    InboxReplyResponse, ListChatResponse, ListInboxResponse, ListMissionsResponse,
    ListProjectsResponse, ListWorkersResponse, ListWorkspaceResponse, MissionDetailResponse,
    ModelsResponse, PROTOCOL_VERSION, PlanUsageResponse, ProvidersResponse, ReassignWorkerRequest,
    ReassignWorkerResponse, ReorderMissionsRequest, ReorderMissionsResponse,
    ReorderProjectsRequest, ReorderProjectsResponse, ReplyInboxRequest, SendChatRequest,
    SendMissionMessageRequest, SpawnWorkerRequest, SpindownWorkerRequest, SpindownWorkerResponse,
    SteerWorkerRequest, UpdateMissionRequest, UpdateProjectRequest, WorkerDiffResponse,
    WriteWorkspaceFileRequest,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::sandbox::SandboxProfileId;
use helmroom_core::security::{
    MAX_ATTACHMENT_UPLOAD_BYTES, MAX_CHAT_ATTACHMENTS, redact_secrets, validate_cli_url,
};
use helmroom_core::types::{
    AccountId, ChatMessage, InboxItem, InboxKind, Mission, MissionId, MissionMessage, Project,
    ProjectId, SharedFile, Worker, WorkerId, WorkerRole,
};
use reqwest::Method;
use serde_json::json;

use crate::client::ApiClient;
use crate::config::{
    ClientConfig, OpenWith, config_path, is_same_url, load_config, load_saved_config, save_config,
    saved_config_path, saved_token,
};
use crate::mcp_bridge::{
    build_redacted_feedback, render_mcp_client_config, run_mcp_stdio_bridge, submit_feedback,
};
use crate::open_cmd::{
    OpenOptions, default_daemon_data_dir, default_open_listen, handle_open_cmd,
    resolve_helmroomd_binary,
};
use crate::pins_cmd::{PinCmd, handle_pin_cmd};
use crate::progress_cmd::{CardCmd, ProgressCmd, handle_card_cmd, handle_progress_cmd};
use crate::sandbox_cmd::{SandboxCmd, handle_sandbox_cmd, resolve_sandbox_flag};
use crate::schedules_cmd::{ScheduleCmd, handle_schedule};
use crate::setup_cmd::{SetupOptions, Token, handle_setup, is_person_here};
use crate::skills_cmd::{SkillCmd, handle_skill_cmd};
use crate::uninstall_cmd::handle_uninstall;
use crate::update_cmd::{TempUpdateDir, handle_restart_cmd, handle_update_cmd};

const DEMO_START_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ColorMode {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Parser)]
#[command(
    name = "helmroom",
    version,
    about = "Coordinate Captains and arbitrarily nested crewmates with scoped chatrooms and a shared workspace",
    after_help = "Examples:\n  helmroom setup\n  helmroom open\n  helmroom demo\n  helmroom providers --json\n  helmroom captain create --name Nova --title \"Launch Crew\" --goal \"Coordinate API and docs\" --provider claude\n  helmroom crewmate spawn --mission m-1 --name Scout --title \"API research\" --prompt \"Draft spec\" --provider codex\n  helmroom chat send --mission m-1 \"Let's start with the API contract\"\n  helmroom workspace write --mission m-1 brief.md \"# Launch Brief\"\n  helmroom sandbox list --mission m-1"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        help = "Daemon base URL (http:// on loopback, https:// off loopback)"
    )]
    url: Option<String>,
    #[arg(
        long,
        global = true,
        help = "Read bearer token from file instead of env or argv"
    )]
    token_file: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        default_value_t = false,
        help = "Read bearer token from stdin"
    )]
    token_stdin: bool,
    #[arg(
        long,
        global = true,
        default_value_t = false,
        help = "Emit machine-readable JSON to stdout"
    )]
    json: bool,
    #[arg(long, global = true, value_enum, default_value_t = ColorMode::Auto, help = "Color output mode")]
    color: ColorMode,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(
        visible_alias = "up",
        about = "Start Helmroom and open it in its app or your browser"
    )]
    Open {
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "no_browser",
            help = "Open in the system web browser even if helmroom-desktop is installed"
        )]
        browser: bool,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "browser",
            help = "Ensure daemon is running and print URL/status without launching any window"
        )]
        no_browser: bool,
        #[arg(
            long,
            help = "Address on this computer to open or start Helmroom at (default: the one you set up)"
        )]
        listen: Option<SocketAddr>,
        #[arg(
            long,
            help = "Optional data directory override forwarded to `helmroomd serve`"
        )]
        data_dir: Option<PathBuf>,
    },
    #[command(
        about = "Choose your settings and start Helmroom",
        after_help = "In a terminal it shows everything on one screen, and Enter accepts it.\nIn a script, or with any of these options, it asks nothing: it saves the settings,\nstarts Helmroom and prints where it is. It ends with 1 and names the option if one is missing.\n\nExamples:\n  helmroom setup\n  helmroom setup --non-interactive --json\n  helmroom setup --url 7800 --open-with browser --connect claude-code,codex"
    )]
    Setup {
        #[arg(
            long,
            default_value_t = false,
            help = "Ask nothing, and use what is found and the options given here"
        )]
        non_interactive: bool,
        #[arg(
            long,
            value_name = "FOLDER",
            help = "Project folder of the Captains that `helmroom captain create` makes"
        )]
        project_dir: Option<String>,
        #[arg(
            long,
            value_name = "desktop|browser|terminal",
            hide_possible_values = true,
            help = "What `helmroom open` shows Helmroom in"
        )]
        open_with: Option<OpenWith>,
        #[arg(
            long,
            value_name = "CLIENTS",
            value_delimiter = ',',
            hide_possible_values = true,
            help = "Add Helmroom to these AI clients: claude-code, codex, cursor"
        )]
        connect: Vec<connect::Client>,
        // why: the installer starts the setup as its last step, and says what it did
        #[arg(long, value_name = "VERSION", hide = true)]
        installed_version: Option<String>,
        #[arg(long, value_name = "FOLDER", hide = true)]
        path_hint: Option<String>,
    },
    #[command(about = "See whether Helmroom runs, and which AI tools are ready")]
    Status,
    #[command(
        hide = true,
        about = "Show your AI tools as a crew card (saveable PNG)"
    )]
    Hello {
        #[arg(
            long,
            value_name = "FILE",
            help = "Write the card as a PNG picture to this file and exit"
        )]
        save: Option<PathBuf>,
    },
    #[command(about = "List connected AI plans and local CLI readiness")]
    Providers,
    #[command(about = "List live runnable models and reasoning levels")]
    Models {
        #[arg(
            long,
            help = "Optional provider filter (claude|codex|gemini|grok|opencode|opencode-go|openrouter)"
        )]
        provider: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Bypass cache and refresh models from connected provider backends"
        )]
        refresh: bool,
    },
    #[command(about = "Inspect multi-account quota headroom and cache hit rates")]
    Usage {
        #[arg(
            long,
            default_value_t = false,
            help = "Actively query connected provider APIs for live 5-hour and weekly quota"
        )]
        refresh: bool,
    },
    #[command(
        visible_alias = "projects",
        about = "Organize Captains into sidebar projects"
    )]
    Project {
        #[command(subcommand)]
        action: ProjectCmd,
    },
    // why: people say "Captain", and the API and every script written so far say "mission", so both names run the same command
    #[command(
        name = "captain",
        visible_alias = "mission",
        about = "Create, list and message your Captains"
    )]
    Mission {
        #[command(subcommand)]
        action: MissionCmd,
    },
    #[command(
        name = "crewmate",
        visible_alias = "crew",
        alias = "worker",
        about = "Add, list, steer or stop the crewmates of a Captain"
    )]
    Worker {
        #[command(subcommand)]
        action: WorkerCmd,
    },
    #[command(about = "Read and send messages in a chatroom")]
    Chat {
        #[command(subcommand)]
        action: ChatCmd,
    },
    #[command(about = "Read and write the files a crew shares")]
    Workspace {
        #[command(subcommand)]
        action: WorkspaceCmd,
    },
    #[command(
        visible_alias = "skills",
        about = "Manage reusable folder-based skills and proposals"
    )]
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
    #[command(
        hide = true,
        about = "Read, post, and answer filtered human inbox items"
    )]
    Inbox {
        #[command(subcommand)]
        action: InboxCmd,
    },
    #[command(visible_alias = "pins", about = "Manage durable Captain Pins")]
    Pin {
        #[command(subcommand)]
        action: PinCmd,
    },
    #[command(
        about = "Publish, inspect, pause, or clear a mission's structured progress banner and sealed vaults"
    )]
    Progress {
        #[command(subcommand)]
        action: ProgressCmd,
    },
    #[command(
        visible_alias = "cards",
        about = "Publish, list, update, or respond to interactive chat cards"
    )]
    Card {
        #[command(subcommand)]
        action: CardCmd,
    },
    #[command(
        visible_alias = "schedules",
        alias = "timer",
        alias = "timers",
        about = "Manage daemon-owned scheduled timers"
    )]
    Schedule {
        #[command(subcommand)]
        action: ScheduleCmd,
    },
    #[command(
        visible_alias = "sandboxes",
        about = "Manage MicroVM sandbox profiles and VMs"
    )]
    Sandbox {
        #[command(subcommand)]
        action: SandboxCmd,
    },
    #[command(about = "Run stdio MCP bridge or print MCP client config")]
    Mcp {
        #[command(subcommand)]
        action: Option<McpCmd>,
    },
    #[command(about = "Run a 5-second simulated 3-crewmate walkthrough")]
    Demo {
        #[arg(
            long,
            help = "Loopback port for the demo daemon (default 7710, or any free port if that is in use)"
        )]
        port: Option<u16>,
        #[arg(
            long,
            default_value_t = false,
            help = "Print seeded demo state and exit immediately (useful for quick checks)"
        )]
        once: bool,
    },
    #[command(about = "Find out what is wrong when something does not work")]
    Doctor {
        #[arg(
            long,
            default_value_t = false,
            help = "Emit paste-ready redacted diagnostic bundle"
        )]
        bundle: bool,
    },
    #[command(about = "View or change local CLI settings")]
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    #[command(
        hide = true,
        about = "Opt-in redacted bug and friction reporting (strictly OFF by default)"
    )]
    Feedback {
        #[command(subcommand)]
        action: FeedbackCmd,
    },
    #[command(hide = true, about = "Generate shell completion scripts")]
    Completions {
        #[arg(value_enum, help = "Target shell")]
        shell: Shell,
    },
    #[command(about = "Install the newest signed release")]
    Update {
        #[arg(
            long,
            default_value_t = false,
            help = "Check for newer signed releases without modifying installed binaries"
        )]
        check: bool,
        #[arg(
            long,
            help = "Install a specific signed release version tag (e.g. v1.1.0); downgrades are always refused"
        )]
        version: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Do not restart a running local daemon after swapping binaries"
        )]
        no_restart: bool,
        #[arg(
            long,
            help = "Override release mirror base URL (https:// required off loopback)"
        )]
        base_url: Option<String>,
    },
    #[command(about = "Gracefully restart helmroomd and wait for health")]
    Restart,
    #[command(about = "Stop helmroomd and remove Helmroom binaries")]
    Uninstall {
        #[arg(
            long,
            default_value_t = false,
            help = "Also delete all Helmroom data, config, and state (Captains, chats, shared files, saved accounts)"
        )]
        purge_data: bool,
        #[arg(
            long,
            default_value_t = false,
            help = "Print files that would be removed without deleting them"
        )]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ProjectCmd {
    #[command(about = "Create a new project (optionally nested under a parent project)")]
    Create {
        #[arg(long, help = "Project display name")]
        name: String,
        #[arg(long, default_value = "", help = "Optional short description")]
        description: String,
        #[arg(long, default_value = "", help = "Optional workspace folder path")]
        workspace_dir: String,
        #[arg(long, help = "Optional parent project ID to nest this project under")]
        parent: Option<String>,
        #[arg(
            long,
            value_name = "PROFILE_ID",
            help = "Sandbox profile ID (sbx-..., or `default`) that Captains in this project run in unless they pick their own"
        )]
        sandbox: Option<String>,
    },
    #[command(about = "List projects in sidebar order")]
    List,
    #[command(
        visible_alias = "update",
        about = "Rename a project, update its description, or change its parent project"
    )]
    Rename {
        #[arg(help = "Project ID")]
        project_id: String,
        #[arg(long, help = "New project display name")]
        name: Option<String>,
        #[arg(long, help = "New project description")]
        description: Option<String>,
        #[arg(
            long,
            conflicts_with = "top_level",
            help = "Parent project ID to nest under"
        )]
        parent: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "parent",
            help = "Promote project to top-level (no parent)"
        )]
        top_level: bool,
        #[arg(
            long,
            value_name = "PROFILE_ID",
            conflicts_with = "no_sandbox",
            help = "Sandbox profile ID (sbx-..., or `default`) for Captains in this project (human operator only)"
        )]
        sandbox: Option<String>,
        #[arg(
            long = "no-sandbox",
            default_value_t = false,
            conflicts_with = "sandbox",
            help = "Remove the project's sandbox profile (human operator only)"
        )]
        no_sandbox: bool,
    },
    #[command(about = "Reorder projects at top-level or under a parent project")]
    Reorder {
        #[arg(long, help = "Optional parent project ID (omit for top-level)")]
        parent: Option<String>,
        #[arg(
            required = true,
            num_args = 1..,
            help = "Project IDs in desired order"
        )]
        project_ids: Vec<String>,
    },
    #[command(about = "Delete a project (promotes child sub-projects safely)")]
    Delete {
        #[arg(help = "Project ID")]
        project_id: String,
    },
}

#[derive(Debug, Subcommand)]
enum MissionCmd {
    #[command(about = "Create a new Captain")]
    Create {
        #[arg(long, help = "Captain display name (e.g. Nova)")]
        name: Option<String>,
        #[arg(
            long,
            help = "Captain avatar ID or emoji (e.g. nova, atlas, or emoji:🦀)"
        )]
        avatar: Option<String>,
        #[arg(long, help = "Short mission or crew title")]
        title: String,
        #[arg(long, help = "Instructions or objective for the Captain")]
        goal: String,
        #[arg(
            long,
            default_value = "",
            help = "Project folder (default: the one saved by `helmroom setup`, if any)"
        )]
        repo: String,
        #[arg(long, default_value = "", help = "Optional branch label")]
        branch: String,
        #[arg(
            long,
            default_value = "claude",
            help = "Provider (claude|codex|gemini|grok|opencode|opencode-go|openrouter)"
        )]
        provider: String,
        #[arg(long, help = "Optional model ID for the Captain")]
        model: Option<String>,
        #[arg(long, help = "Optional reasoning effort (off|low|medium|high|max)")]
        reasoning: Option<String>,
        #[arg(
            long,
            help = "Optional connected account ID (from `helmroom usage --json`) to pin this Captain to a specific seat"
        )]
        account: Option<String>,
        #[arg(
            long,
            value_name = "PROFILE_ID",
            help = "Sandbox profile ID (sbx-..., or `default`) to run this Captain and its crew in a MicroVM; omit to inherit from the project, else run on the host"
        )]
        sandbox: Option<String>,
    },
    #[command(about = "List missions in the workspace")]
    List,
    #[command(about = "Show mission details, workers, inbox items, and message history")]
    Get {
        #[arg(help = "Mission ID")]
        mission_id: String,
    },
    #[command(
        about = "Send a message to a mission's Captain (supports Human, External Agent, and Captain-to-Captain)"
    )]
    Message {
        #[arg(help = "Target mission ID")]
        mission_id: String,
        #[arg(help = "Message text")]
        body: String,
        #[arg(long, help = "Sender mission ID for Captain-to-Captain messaging")]
        from_mission: Option<String>,
        #[arg(long, help = "Correlation ID for anti-loop thread tracking")]
        correlation_id: Option<String>,
        #[arg(long, default_value_t = 0, help = "Current hop depth (0..3)")]
        hop_depth: u8,
    },
    #[command(about = "Archive a mission")]
    Archive {
        #[arg(help = "Mission ID")]
        mission_id: String,
    },
    #[command(about = "Move a Captain to a project or to Unassigned")]
    Move {
        #[arg(help = "Mission ID")]
        mission_id: String,
        #[arg(
            long,
            conflicts_with = "unassigned",
            required_unless_present = "unassigned",
            help = "Target project ID"
        )]
        project: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "project",
            required_unless_present = "project",
            help = "Move Captain to Unassigned (no project)"
        )]
        unassigned: bool,
    },
    #[command(about = "Update a Captain's project, name, or avatar icon")]
    Update {
        #[arg(help = "Mission ID")]
        mission_id: String,
        #[arg(long, conflicts_with = "unassigned", help = "Target project ID")]
        project: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "project",
            help = "Move Captain to Unassigned (no project)"
        )]
        unassigned: bool,
        #[arg(long, help = "New Captain display name")]
        name: Option<String>,
        #[arg(long, help = "New Captain avatar ID or emoji (e.g. nova or emoji:🦀)")]
        avatar: Option<String>,
        #[arg(
            long,
            value_name = "PROFILE_ID",
            conflicts_with = "no_sandbox",
            help = "Sandbox profile ID (sbx-..., or `default`) this Captain runs in from its next turn (human operator only)"
        )]
        sandbox: Option<String>,
        #[arg(
            long = "no-sandbox",
            default_value_t = false,
            conflicts_with = "sandbox",
            help = "Remove the Captain's own sandbox, so it inherits from its project (human operator only)"
        )]
        no_sandbox: bool,
    },
    #[command(about = "Reorder Captains within a project or Unassigned")]
    Reorder {
        #[arg(long, help = "Target project ID (omit for Unassigned)")]
        project: Option<String>,
        #[arg(
            required = true,
            num_args = 1..,
            help = "Captain mission IDs in desired order"
        )]
        mission_ids: Vec<String>,
    },
}

// why: boxed so one long flag list does not size every other crewmate subcommand
#[derive(Debug, Args)]
struct SpawnArgs {
    #[arg(long, help = "Captain mission ID")]
    mission: String,
    #[arg(
        long = "parent",
        alias = "parent-worker",
        help = "Optional parent crewmate ID for nested sub-crewmates"
    )]
    parent_worker: Option<String>,
    #[arg(long, help = "Optional crewmate display name")]
    name: Option<String>,
    #[arg(long, help = "Optional crewmate avatar ID")]
    avatar: Option<String>,
    #[arg(long, help = "Short task title")]
    title: String,
    #[arg(
        long,
        help = "Optional specialist role (general|scout|researcher|implementer|reviewer|evaluator)"
    )]
    role: Option<String>,
    #[arg(long, help = "Instructions for the crewmate")]
    prompt: String,
    #[arg(
        long,
        help = "Optional provider (claude|codex|gemini|grok|opencode|opencode-go|openrouter); omit to use workspace default"
    )]
    provider: Option<String>,
    #[arg(
        long,
        help = "Optional model ID; omit to use provider or workspace default"
    )]
    model: Option<String>,
    #[arg(long, help = "Optional reasoning effort (off|low|medium|high|max)")]
    reasoning: Option<String>,
    #[arg(
        long,
        help = "Optional connected account ID (from `helmroom usage --json`) to pin this crewmate to a specific seat"
    )]
    account: Option<String>,
    #[arg(
        long,
        value_name = "PROFILE_ID",
        help = "Sandbox profile ID (sbx-..., or `default`) to run this crewmate in; omit to inherit from its parent, Captain or project"
    )]
    sandbox: Option<String>,
}

#[derive(Debug, Subcommand)]
enum WorkerCmd {
    #[command(about = "Spawn a crewmate under a Captain or recursively under a parent crewmate")]
    Spawn(Box<SpawnArgs>),
    #[command(about = "List crewmates and overlap warnings")]
    List {
        #[arg(long, help = "Filter by mission ID")]
        mission: Option<String>,
    },
    #[command(about = "Show a crewmate's diff, touched files, overlaps, and logs")]
    Diff {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
    },
    #[command(about = "Resume a crewmate's persisted harness session with follow-up instructions")]
    Steer {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
        #[arg(help = "Follow-up steering message")]
        message: String,
    },
    #[command(
        visible_alias = "reassign",
        about = "Assign or move an existing crewmate (and its subtree) under a different parent crewmate or directly under the Captain"
    )]
    Assign {
        #[arg(help = "Crewmate ID to assign or move")]
        worker_id: String,
        #[arg(
            long = "parent",
            alias = "parent-worker",
            help = "New parent crewmate ID (omit to assign directly under the Captain)"
        )]
        parent_worker: Option<String>,
    },
    #[command(
        about = "Friendly waterfall spin-down: request handoff notes from a crewmate and its sub-crewmates, then stop the subtree"
    )]
    Spindown {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
        #[arg(
            long,
            help = "Optional reason passed to the crewmate for its handoff note"
        )]
        reason: Option<String>,
    },
    #[command(
        visible_alias = "kill",
        about = "Hard-kill a crewmate and all nested sub-crewmates immediately in their tracks (keeps chat history)"
    )]
    Stop {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
    },
    #[command(
        visible_alias = "rm",
        alias = "remove",
        about = "Hard-kill and permanently delete a crewmate and all nested sub-crewmates"
    )]
    Destroy {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
    },
    #[command(
        about = "Merge a ready_for_review crewmate branch into the target branch (human operator only)"
    )]
    Merge {
        #[arg(help = "Crewmate ID")]
        worker_id: String,
    },
}

#[derive(Debug, Subcommand)]
enum ChatCmd {
    #[command(about = "List messages in a Captain or Crewmate chatroom")]
    List {
        #[arg(long, help = "Captain mission ID")]
        mission: String,
        #[arg(
            long = "crewmate",
            alias = "worker",
            help = "Optional crewmate ID (omit for Captain chatroom)"
        )]
        worker: Option<String>,
    },
    #[command(about = "Send a message to a Captain or adjacent Crewmate chatroom")]
    Send {
        #[arg(long, help = "Captain mission ID")]
        mission: String,
        #[arg(
            long = "crewmate",
            alias = "worker",
            help = "Target crewmate ID (omit to message the Captain)"
        )]
        worker: Option<String>,
        #[arg(
            long = "from-crewmate",
            alias = "from-worker",
            help = "Sender crewmate ID for parent/sibling/child chat"
        )]
        from_worker: Option<String>,
        #[arg(long, help = "Sender mission ID for Captain-to-Captain chat")]
        from_mission: Option<String>,
        #[arg(
            long = "attach",
            value_name = "PATH",
            help = "Attach a local picture or file (repeatable, up to 16 files)"
        )]
        attach: Vec<PathBuf>,
        #[arg(help = "Message text (optional when --attach is provided)")]
        body: Option<String>,
    },
    #[command(
        about = "Broadcast a message to all active Captains (or a project/subset; operator only)"
    )]
    Broadcast {
        #[arg(help = "Message text to broadcast")]
        message: String,
        #[arg(
            long,
            conflicts_with = "missions",
            help = "Optional project ID to target active Captains in that project"
        )]
        project: Option<String>,
        #[arg(
            long = "mission",
            value_name = "MISSION_ID",
            help = "Optional Captain mission ID to target (repeatable)"
        )]
        missions: Vec<String>,
        #[arg(
            long = "include-crewmates",
            visible_alias = "all-agents",
            default_value_t = false,
            help = "Also deliver to all active (non-terminal) crewmates under targeted Captains"
        )]
        include_crewmates: bool,
    },
}

#[derive(Debug, Subcommand)]
enum WorkspaceCmd {
    #[command(about = "List shared files in a Captain's workspace")]
    List {
        #[arg(long, help = "Captain mission ID")]
        mission: String,
    },
    #[command(about = "Read a shared workspace file")]
    Read {
        #[arg(long, help = "Captain mission ID")]
        mission: String,
        #[arg(help = "Relative path inside the shared workspace")]
        path: String,
    },
    #[command(about = "Write or update a shared workspace file")]
    Write {
        #[arg(long, help = "Captain mission ID")]
        mission: String,
        #[arg(help = "Relative path inside the shared workspace")]
        path: String,
        #[arg(help = "UTF-8 file content")]
        content: String,
    },
}

#[derive(Debug, Subcommand)]
enum InboxCmd {
    #[command(about = "List human inbox items")]
    List {
        #[arg(long, help = "Filter by mission ID")]
        mission: Option<String>,
        #[arg(long, default_value_t = false, help = "Show only open items")]
        open: bool,
    },
    #[command(about = "Post a question or escalation to the filtered human inbox")]
    Ask {
        #[arg(long, help = "Mission ID")]
        mission: String,
        #[arg(long = "crewmate", alias = "worker", help = "Optional crewmate ID")]
        worker: Option<String>,
        #[arg(
            long,
            default_value = "question",
            help = "Kind (question|review_diff|overlap_alert|captain_escalation)"
        )]
        kind: String,
        #[arg(help = "Blocking question for the human")]
        question: String,
    },
    #[command(about = "Answer an inbox item and resume any waiting worker")]
    Reply {
        #[arg(help = "Inbox item ID")]
        inbox_id: String,
        #[arg(help = "Human answer")]
        reply: String,
    },
}

#[derive(Debug, Subcommand)]
enum McpCmd {
    #[command(about = "Print or install MCP client config for a coding harness")]
    Config {
        #[arg(
            long,
            help = "Harness name (claude-code|codex|cursor|opencode|antigravity)"
        )]
        client: String,
        #[arg(long, help = "Optional path to token file")]
        token_file: Option<String>,
        #[arg(long, help = "Optional token env var name")]
        token_env: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            help = "Atomically merge config into client config file with backup"
        )]
        write: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCmd {
    #[command(about = "Display exact active non-secret CLI settings")]
    Show,
    #[command(about = "Set the default daemon URL (local loopback or remote https://)")]
    SetUrl {
        #[arg(help = "Daemon URL")]
        url: String,
    },
}

#[derive(Debug, Subcommand)]
enum FeedbackCmd {
    #[command(about = "Opt in to sending redacted feedback reports")]
    Enable,
    #[command(about = "Disable feedback reporting (default)")]
    Disable,
    #[command(about = "Show current opt-in status")]
    Status,
    #[command(about = "Preview or send a redacted feedback report")]
    Send {
        #[arg(help = "Short issue or friction summary")]
        summary: String,
        #[arg(
            long,
            default_value = "bug",
            help = "Category (bug|ux|docs|perf|security|other)"
        )]
        category: String,
        #[arg(long, default_value = "", help = "Minimal reproduction steps")]
        repro: String,
        #[arg(
            long,
            default_value_t = false,
            help = "Print the redacted JSON payload without transmitting"
        )]
        dry_run: bool,
        #[arg(
            long,
            default_value_t = false,
            help = "Explicitly transmit this report even if persistent opt-in is off"
        )]
        send: bool,
        #[arg(long, help = "Override collector endpoint URL")]
        feedback_url: Option<String>,
    },
}

/// The token for `active_url`: the given one, or else the one that was saved for this very address.
fn resolve_token(
    cli: &Cli,
    cfg: &ClientConfig,
    active_url: &str,
) -> Result<Option<String>, CaptainError> {
    match given_token(cli)? {
        Some(token) => Ok(Some(token)),
        None => saved_token(cfg, active_url),
    }
}

/// The token from the command line or the environment.
fn given_token(cli: &Cli) -> Result<Option<String>, CaptainError> {
    if let Some(path) = &cli.token_file {
        let raw = std::fs::read_to_string(path).map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed reading token file {}: {err}", path.display()),
                "Check the path passed to --token-file.",
            )
        })?;
        let trimmed = raw.trim().to_string();
        return Ok(if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        });
    }
    if cli.token_stdin {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf).map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed reading token from stdin: {err}"),
                "Pipe a bearer token into stdin when passing --token-stdin.",
            )
        })?;
        let trimmed = buf.trim().to_string();
        return Ok(if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        });
    }
    if let Ok(tok) = std::env::var("HELMROOM_TOKEN")
        && !tok.trim().is_empty()
    {
        return Ok(Some(tok.trim().to_string()));
    }
    if let Ok(tok) = std::env::var("CAPTAIN_TOKEN")
        && !tok.trim().is_empty()
    {
        return Ok(Some(tok.trim().to_string()));
    }
    Ok(None)
}

fn print_out(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn emit_json<T: serde::Serialize>(val: &T) -> Result<(), CaptainError> {
    let rendered = serde_json::to_string_pretty(val).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("JSON serialization failed: {err}"),
            "Retry command.",
        )
    })?;
    print_out(&rendered);
    Ok(())
}

/// What a "created" line says about the sandbox an agent was given; empty when it has none of its own.
fn sandbox_suffix(profile_id: Option<&SandboxProfileId>) -> String {
    profile_id.map_or_else(String::new, |id| format!(" [sandbox {}]", id.as_str()))
}

fn use_color(mode: ColorMode) -> bool {
    match mode {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => io::stdout().is_terminal(),
    }
}

/// Stack size of the thread the CLI runs on.
// why: building the command tree takes about 1 MiB of stack in an unoptimized build, which is all the main thread of a Windows program gets, so `helmroom completions` overflowed there. Linux and macOS give their main thread 8 MiB; running on a thread of that size gives the CLI the same room on every platform, whatever the linker's default
const CLI_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let started = std::thread::Builder::new()
        .name("helmroom".to_string())
        .stack_size(CLI_STACK_BYTES)
        .spawn(|| {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(cli_main()),
                Err(err) => could_not_start(&err),
            }
        });
    match started.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // why: a panic has already printed its message; 101 is the exit code Rust itself uses for one
        Ok(Err(_)) => ExitCode::from(101),
        Err(err) => could_not_start(&err),
    }
}

fn could_not_start(err: &io::Error) -> ExitCode {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(
        stderr,
        "error [{}]: Helmroom could not start: {err}",
        ErrorCode::Internal.as_str()
    );
    let _ = writeln!(
        stderr,
        "hint: Free some memory or close other programs, then try again."
    );
    ExitCode::from(ErrorCode::Internal.cli_exit_code())
}

/// The command line of `helmroom`, with a help page that fits on one screen.
fn command() -> clap::Command {
    help::short(Cli::command())
}

/// Shows the crew card, or says as text what it would show. The number is what the person asked for on it.
fn greet(save: Option<&Path>, is_json: bool) -> io::Result<u8> {
    use moment::Scene as _;
    let mut scene = hello::Hello::new();
    if let Some(path) = save {
        hello::KIT.save_as(&mut scene, path)?;
    } else if is_json || !moment::can_play() {
        scene.finish();
    }
    if is_json {
        print_out(&json!({ "text": scene.words(), "image": save }).to_string());
        return Ok(0);
    }
    if let Some(path) = save {
        print_out(&format!("Saved {}", moment::in_home(path)));
        return Ok(0);
    }
    hello::KIT.play(&mut scene)
}

fn failed(err: &CaptainError, is_json: bool) -> ExitCode {
    let mut stderr = io::stderr().lock();
    if is_json {
        let text = serde_json::to_string(&err.envelope()).unwrap_or_default();
        let _ = writeln!(stderr, "{text}");
    } else {
        let _ = writeln!(stderr, "error [{}]: {}", err.code.as_str(), err.message);
        let _ = writeln!(stderr, "hint: {}", err.hint);
    }
    ExitCode::from(err.code.cli_exit_code())
}

/// The address in `HELMROOM_URL`, or in the name that variable had before.
fn env_url() -> Option<String> {
    ["HELMROOM_URL", "CAPTAIN_URL"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|url| url.trim().to_string())
        .find(|url| !url.is_empty())
}

/// Whether somebody set Helmroom up on this computer, or used it before there was a setup.
fn is_set_up(cli: &Cli) -> bool {
    cli.url.is_some()
        || env_url().is_some()
        || saved_config_path().is_some()
        || default_daemon_data_dir().join("helmroom.db").is_file()
}

/// `helmroom setup`. Returns what the program ends with.
async fn set_up(cli: &Cli, mut options: SetupOptions) -> Result<u8, CaptainError> {
    options.url.clone_from(&cli.url);
    options.is_json = cli.json;
    options.token = given_token(cli)?.map(|token| match &cli.token_file {
        Some(file) => Token::File(token, std::path::absolute(file).unwrap_or(file.clone())),
        None if cli.token_stdin => Token::New(token),
        None => Token::Env(token),
    });
    handle_setup(options, env_url()).await
}

async fn cli_main() -> ExitCode {
    let mut words = std::env::args_os();
    // why: two pages below are printed before clap reads the arguments, and they name the program by what it was started as, like every page that clap prints
    let started = words.next();
    let args: Vec<_> = words.collect();
    if help::asks_for_everything(&args) {
        let _ = help::named_as(help::full(Cli::command()), started.as_deref()).print_help();
        return ExitCode::SUCCESS;
    }
    let mut cli = match Cli::from_arg_matches(&command().get_matches()) {
        Ok(cli) => cli,
        Err(err) => err.exit(),
    };
    let json_mode = cli.json;
    if let Some(Commands::Hello { save }) = &cli.command {
        match greet(save.as_deref(), json_mode) {
            Ok(hello::SETUP) => {
                return match set_up(&cli, SetupOptions::default()).await {
                    Ok(code) => ExitCode::from(code),
                    Err(err) => failed(&err, json_mode),
                };
            }
            Ok(code) => return ExitCode::from(code),
            Err(err) => {
                let err = match save {
                    Some(file) => CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("The card could not be saved to {}: {err}", file.display()),
                        "Check the path passed to --save: its folder must exist and be writable.",
                    ),
                    None => CaptainError::new(
                        ErrorCode::Internal,
                        format!("The card could not be shown: {err}"),
                        "Run `helmroom setup` for the same facts as plain text.",
                    ),
                };
                return failed(&err, json_mode);
            }
        }
    }
    if cli.command.is_none() {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            // why: a bare `helmroom` does the next useful thing: the setup on a computer that is not set up, and the command room on every other day
            cli.command = Some(if is_set_up(&cli) || !is_person_here() {
                Commands::Open {
                    browser: false,
                    no_browser: false,
                    listen: None,
                    data_dir: None,
                }
            } else {
                Commands::Setup {
                    non_interactive: false,
                    project_dir: None,
                    open_with: None,
                    connect: Vec::new(),
                    installed_version: None,
                    path_hint: None,
                }
            });
        } else {
            let mut cmd = help::named_as(command(), started.as_deref());
            let _ = cmd.write_help(&mut io::stderr());
            let _ = writeln!(io::stderr());
            return ExitCode::from(2);
        }
    }
    if let Some(Commands::Setup {
        non_interactive,
        project_dir,
        open_with,
        connect,
        installed_version,
        path_hint,
    }) = &cli.command
    {
        let options = SetupOptions {
            project_dir: project_dir.clone(),
            open_with: *open_with,
            connect: connect.clone(),
            is_non_interactive: *non_interactive,
            installed_version: installed_version.clone(),
            path_hint: path_hint.clone(),
            ..SetupOptions::default()
        };
        return match Box::pin(set_up(&cli, options)).await {
            Ok(code) => ExitCode::from(code),
            Err(err) => failed(&err, json_mode),
        };
    }
    if matches!(cli.command, Some(Commands::Status)) {
        return match status(&cli).await {
            Ok(code) => ExitCode::from(code),
            Err(err) => failed(&err, json_mode),
        };
    }
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => failed(&err, json_mode),
    }
}

fn resolve_active_url(cli_url: Option<&str>, env_url: Option<&str>, cfg_url: &str) -> String {
    cli_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_url.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(cfg_url)
        .to_string()
}

/// Backs up a config file that does not parse and returns the defaults.
fn replace_broken_config(err: &CaptainError) -> Result<ClientConfig, CaptainError> {
    let path = config_path();
    if path.is_file() {
        let backup = path.with_extension("toml.bak");
        std::fs::copy(&path, &backup).map_err(|_| err.clone())?;
        eprintln!(
            "{} Saved the old file to {}.",
            err.message,
            backup.display()
        );
    }
    Ok(ClientConfig::default())
}

/// `helmroom status`. Ends with 0 while Helmroom runs, and with 1 otherwise.
async fn status(cli: &Cli) -> Result<u8, CaptainError> {
    let cfg = load_config()?;
    let url = resolve_active_url(cli.url.as_deref(), env_url().as_deref(), &cfg.url);
    let token = resolve_token(cli, &cfg, &url)?;
    let has_colour = matches!(cli.color, ColorMode::Always)
        || (matches!(cli.color, ColorMode::Auto) && is_person_here());
    status_cmd::handle_status(&status_cmd::Asked {
        url: validate_cli_url(&url)?
            .as_str()
            .trim_end_matches('/')
            .to_string(),
        token,
        is_set_up: is_set_up(cli),
        is_json: cli.json,
        has_colour,
    })
    .await
}

/// Where `helmroom open` goes: what the command line names, then `HELMROOM_URL`, then the saved address.
fn open_options(
    cli: &Cli,
    listen: Option<SocketAddr>,
    data_dir: Option<PathBuf>,
    asked: Option<OpenWith>,
) -> Result<OpenOptions, CaptainError> {
    let named = cli.url.clone().filter(|url| !url.trim().is_empty());
    let env = env_url().filter(|_| listen.is_none());
    let saved = if named.is_some() || listen.is_some() || env.is_some() {
        // why: the address is known already, so a broken config file is no reason to stop
        load_saved_config().ok().flatten()
    } else {
        load_saved_config()?
    };
    let open_with = asked.or_else(|| saved.as_ref().and_then(|saved| saved.open_with));
    let saved_url = saved.map(|saved| saved.url).filter(|_| listen.is_none());
    Ok(OpenOptions {
        url_override: named.or(env).or(saved_url),
        listen: listen.unwrap_or_else(default_open_listen),
        data_dir,
        open_with,
        json_mode: cli.json,
    })
}

async fn run(mut cli: Cli) -> Result<(), CaptainError> {
    let Some(command) = cli.command.take() else {
        return Ok(());
    };
    if let Commands::Open {
        browser,
        no_browser,
        listen,
        data_dir,
    } = command
    {
        let asked = match (browser, no_browser) {
            (true, _) => Some(OpenWith::Browser),
            (_, true) => Some(OpenWith::Terminal),
            _ => None,
        };
        let options = open_options(&cli, listen, data_dir, asked)?;
        return handle_open_cmd(options).await;
    }

    // why: these must work while config.toml is broken, or a user could never repair or remove Helmroom
    match &command {
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            generate(*shell, &mut cmd, "helmroom", &mut io::stdout());
            return Ok(());
        }
        Commands::Uninstall {
            purge_data,
            dry_run,
        } => return handle_uninstall(cli.json, *purge_data, *dry_run),
        _ => {}
    }

    let is_set_url = matches!(
        &command,
        Commands::Config {
            action: ConfigCmd::SetUrl { .. }
        }
    );
    let cfg = match load_config() {
        Err(err) if is_set_url && err.code == ErrorCode::InvalidInput => {
            replace_broken_config(&err)?
        }
        other => other?,
    };
    let active_url = resolve_active_url(cli.url.as_deref(), env_url().as_deref(), &cfg.url);
    let colored = use_color(cli.color);

    match &command {
        Commands::Config { action } => match action {
            ConfigCmd::Show => {
                let effective = json!({
                    "config_path": config_path().display().to_string(),
                    "url": active_url,
                    "project_dir": cfg.project_dir,
                    "open_with": cfg.open_with,
                    "token_file": cfg.token_file,
                    "protocol": PROTOCOL_VERSION,
                    "color": format!("{:?}", cli.color).to_ascii_lowercase(),
                    "tty": io::stdout().is_terminal(),
                    "feedback_enabled": cfg.feedback.enabled,
                    "feedback_url": cfg.feedback.url,
                    "telemetry": false,
                });
                if cli.json {
                    emit_json(&effective)?;
                } else {
                    print_out(&format!("config_path      : {}", config_path().display()));
                    print_out(&format!("url              : {active_url}"));
                    if let Some(folder) = &cfg.project_dir {
                        print_out(&format!("project_dir      : {}", folder.display()));
                    }
                    if let Some(with) = cfg.open_with {
                        let with = format!("{with:?}").to_ascii_lowercase();
                        print_out(&format!("open_with        : {with}"));
                    }
                    if let Some(file) = &cfg.token_file {
                        print_out(&format!("token_file       : {}", file.display()));
                    }
                    print_out(&format!("protocol         : {PROTOCOL_VERSION}"));
                    print_out(&format!("feedback_enabled : {}", cfg.feedback.enabled));
                    print_out("telemetry        : off");
                }
                return Ok(());
            }
            ConfigCmd::SetUrl { url } => {
                let validated = validate_cli_url(url)?;
                let mut next: ClientConfig = cfg;
                let url = validated.as_str().trim_end_matches('/').to_string();
                // why: the saved token and the project folder belong to the Helmroom at the old address
                if !is_same_url(&next.url, &url) {
                    (next.token_file, next.project_dir) = (None, None);
                }
                next.url = url;
                let saved = save_config(&next)?;
                if cli.json {
                    emit_json(&json!({ "url": next.url, "saved": saved.display().to_string() }))?;
                } else {
                    print_out(&format!(
                        "Saved daemon URL {} to {}",
                        next.url,
                        saved.display()
                    ));
                }
                return Ok(());
            }
        },
        Commands::Feedback { action } => {
            return handle_feedback(&cli, cfg, action).await;
        }
        Commands::Update {
            check,
            version,
            no_restart,
            base_url,
        } => {
            let token = resolve_token(&cli, &cfg, &active_url)?;
            return handle_update_cmd(
                &active_url,
                token,
                *check,
                version.clone(),
                *no_restart,
                base_url.clone(),
                cli.json,
            )
            .await;
        }
        Commands::Demo { port, once } => {
            return handle_demo(*port, *once, cli.json).await;
        }
        Commands::Mcp {
            action:
                Some(McpCmd::Config {
                    client,
                    token_file,
                    token_env,
                    write,
                }),
        } => {
            let (snippet, target) = render_mcp_client_config(
                client,
                &active_url,
                token_file.as_deref(),
                token_env.as_deref(),
            )?;
            if *write {
                let path = target.ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Could not resolve HOME directory for --write.",
                        "Omit --write and copy the printed JSON snippet manually.",
                    )
                })?;
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let mut merged = read_json_object(&path)?;
                if path.is_file() {
                    let backup = path.with_extension("json.helmroom-bak");
                    let _ = std::fs::copy(&path, &backup);
                }
                if let (Some(dst), Some(src)) = (merged.as_object_mut(), snippet.as_object()) {
                    for (k, v) in src {
                        if let Some(sub_src) = v.as_object() {
                            let entry = dst.entry(k.clone()).or_insert_with(|| json!({}));
                            if let Some(sub_dst) = entry.as_object_mut() {
                                for (sk, sv) in sub_src {
                                    sub_dst.insert(sk.clone(), sv.clone());
                                }
                            }
                        }
                    }
                }
                let tmp = path.with_extension("json.tmp");
                let encoded = serde_json::to_string_pretty(&merged).unwrap_or_default();
                std::fs::write(&tmp, encoded).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed writing {}: {err}", tmp.display()),
                        "Check file permissions.",
                    )
                })?;
                std::fs::rename(&tmp, &path).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed replacing {}: {err}", path.display()),
                        "Check file permissions.",
                    )
                })?;
                if cli.json {
                    emit_json(
                        &json!({ "written": path.display().to_string(), "config": snippet }),
                    )?;
                } else {
                    print_out(&format!("Updated MCP config in {}", path.display()));
                }
            } else {
                emit_json(&snippet)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let token = resolve_token(&cli, &cfg, &active_url)?;
    let api = ApiClient::new(&active_url, token)?;

    match command {
        Commands::Mcp { action: None } => run_mcp_stdio_bridge(&api).await,
        Commands::Providers => {
            let resp: ProvidersResponse = api
                .request_json::<(), _>(Method::GET, "/v1/providers", None)
                .await?;
            if cli.json {
                emit_json(&resp)?;
            } else {
                print_out(&format!("Providers (mode: {})", resp.mode));
                for p in resp.providers {
                    let badge = if p.available { "READY" } else { "MISSING" };
                    print_out(&format!(
                        "  {:<12} {:<8} harness={:<20} {}",
                        p.display_name, badge, p.harness, p.detail
                    ));
                }
            }
            Ok(())
        }
        Commands::Models { provider, refresh } => {
            let path = if refresh {
                "/v1/models?refresh=true"
            } else {
                "/v1/models"
            };
            let mut resp: ModelsResponse =
                api.request_json::<(), _>(Method::GET, path, None).await?;
            if let Some(raw_p) = provider {
                let target_plan = ProviderPlan::parse(&raw_p)?;
                resp.models.retain(|m| m.provider == target_plan);
            }
            if cli.json {
                emit_json(&resp)?;
            } else if resp.models.is_empty() {
                print_out("No runnable models found for connected providers.");
            } else {
                for m in resp.models {
                    let efforts: Vec<&str> =
                        m.supported_efforts.iter().map(|e| e.as_str()).collect();
                    print_out(&format!(
                        "  {:<12} {:<32} efforts=[{}]  ({})",
                        m.provider.id(),
                        m.id,
                        efforts.join(","),
                        m.display_name
                    ));
                }
            }
            Ok(())
        }
        Commands::Usage { refresh } => {
            let resp: PlanUsageResponse = if refresh {
                api.request_json::<(), _>(Method::POST, "/v1/usage/refresh", None)
                    .await?
            } else {
                api.request_json::<(), _>(Method::GET, "/v1/usage", None)
                    .await?
            };
            if cli.json {
                emit_json(&resp)?;
            } else {
                print_out(&format!(
                    "Default worker profile: {} / {} (reasoning: {}, autonomous selection: {})",
                    resp.worker_defaults.default_provider.display_name(),
                    resp.worker_defaults.default_model,
                    resp.worker_defaults.default_reasoning.as_str(),
                    if resp.worker_defaults.allow_agent_override {
                        "on"
                    } else {
                        "off"
                    }
                ));
                for p in resp.plans {
                    let quota = match p.pooled_weekly_left_pct.or(p.pooled_five_hour_left_pct) {
                        Some(pct) => format!("{pct:>3}% left"),
                        None => "Not read ".to_string(),
                    };
                    print_out(&format!(
                        "  {:<12} {:<10} seats={:<2} tokens={:<8} cache={:>2}%  agents={}  {}",
                        p.display_name,
                        quota,
                        p.account_count,
                        p.total_tokens,
                        p.cache_hit_pct,
                        p.active_agents,
                        if p.lowest_account_note.is_empty() {
                            &p.headroom_note
                        } else {
                            &p.lowest_account_note
                        }
                    ));
                    for acc in &p.accounts {
                        let cmd_tag = if acc.cli_command.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" [cmd: {}]", acc.cli_command)
                        };
                        if !acc.usage_buckets.is_empty() {
                            let summary = acc
                                .usage_buckets
                                .iter()
                                .map(|b| {
                                    let val = b.left_pct.map_or_else(
                                        || {
                                            if b.detail.is_empty() {
                                                "active".to_string()
                                            } else {
                                                b.detail.clone()
                                            }
                                        },
                                        |v| format!("{v}% left"),
                                    );
                                    format!("{}={val}", b.label)
                                })
                                .collect::<Vec<_>>()
                                .join("  ");
                            print_out(&format!(
                                "      {:<8} ({}){}  {}  {}",
                                acc.label,
                                acc.id.as_str(),
                                cmd_tag,
                                summary,
                                acc.status_note
                            ));
                        } else {
                            let w5 = acc
                                .five_hour_left_pct
                                .map_or_else(|| "Not read".to_string(), |v| format!("{v}% left"));
                            let w7 = acc
                                .weekly_left_pct
                                .map_or_else(|| "Not read".to_string(), |v| format!("{v}% left"));
                            print_out(&format!(
                                "      {:<8} ({}){}  5h={:<10} weekly={:<10} {}",
                                acc.label,
                                acc.id.as_str(),
                                cmd_tag,
                                w5,
                                w7,
                                acc.status_note
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
        Commands::Doctor { bundle } => {
            let asked = api.request_json::<(), _>(Method::GET, "/v1/doctor", None);
            let report: DoctorReport = match asked.await {
                Ok(report) => report,
                Err(err) => {
                    return Err(status_cmd::why_no_doctor(is_set_up(&cli), &active_url, err).await);
                }
            };
            if bundle {
                let raw = format!(
                    "helmroom_cli_version={}\nserver_version={}\nprotocol={}\nmode={}\nurl={}\ndb_integrity={}\nproviders_ready={}/{}\nfeedback_enabled={}\ntelemetry=off\n",
                    env!("CARGO_PKG_VERSION"),
                    report.version,
                    report.protocol,
                    report.mode,
                    active_url,
                    report.db_integrity,
                    report.providers_ready,
                    report.providers_total,
                    cfg.feedback.enabled
                );
                print_out(&redact_secrets(&raw));
            } else if cli.json {
                emit_json(&report)?;
            } else {
                print_out(&format!(
                    "Helmroom doctor: {} (v{}, mode={}, providers={}/{})",
                    if report.ok { "OK" } else { "DEGRADED" },
                    report.version,
                    report.mode,
                    report.providers_ready,
                    report.providers_total
                ));
                for c in report.checks {
                    print_out(&format!(
                        "  [{}] {}: {}",
                        if c.ok { "PASS" } else { "FAIL" },
                        c.name,
                        c.detail
                    ));
                }
            }
            Ok(())
        }
        Commands::Project { action } => match action {
            ProjectCmd::Create {
                name,
                description,
                workspace_dir,
                parent,
                sandbox,
            } => {
                let parent_project_id = parent.as_deref().map(ProjectId::parse).transpose()?;
                let sandbox_profile_id = resolve_sandbox_flag(&api, sandbox.as_deref()).await?;
                let payload = CreateProjectRequest {
                    name,
                    description,
                    workspace_dir,
                    parent_project_id,
                    sandbox_profile_id,
                };
                let proj: Project = api
                    .request_json(Method::POST, "/v1/projects", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&proj)?;
                } else {
                    let parent_txt = proj
                        .parent_project_id
                        .as_ref()
                        .map_or("top-level", ProjectId::as_str);
                    print_out(&format!(
                        "Project {} ({}) created [parent={}]",
                        proj.name,
                        proj.id.as_str(),
                        parent_txt
                    ));
                }
                Ok(())
            }
            ProjectCmd::List => {
                let resp: ListProjectsResponse = api
                    .request_json::<(), _>(Method::GET, "/v1/projects", None)
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else if resp.projects.is_empty() {
                    print_out(
                        "No projects yet. Create one with `helmroom project create --name <name>`.",
                    );
                } else {
                    for p in resp.projects {
                        let parent_txt =
                            p.parent_project_id.as_ref().map_or("-", ProjectId::as_str);
                        print_out(&format!(
                            "{:<12} {:<12} {:<4} {}",
                            p.id.as_str(),
                            parent_txt,
                            p.sort_order,
                            p.name
                        ));
                    }
                }
                Ok(())
            }
            ProjectCmd::Rename {
                project_id,
                name,
                description,
                parent,
                top_level,
                sandbox,
                no_sandbox,
            } => {
                let pid = ProjectId::parse(&project_id)?;
                let parent_project_id = if top_level {
                    Some(None)
                } else if let Some(raw_parent) = parent {
                    Some(Some(ProjectId::parse(&raw_parent)?))
                } else {
                    None
                };
                if name.is_none()
                    && description.is_none()
                    && parent_project_id.is_none()
                    && sandbox.is_none()
                    && !no_sandbox
                {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Specify at least one field to update (--name, --description, --parent, --top-level, --sandbox, or --no-sandbox).",
                        "Run `helmroom project rename --help` for usage.",
                    ));
                }
                let sandbox_profile_id = if no_sandbox {
                    Some(None)
                } else {
                    resolve_sandbox_flag(&api, sandbox.as_deref())
                        .await?
                        .map(Some)
                };
                let payload = UpdateProjectRequest {
                    name,
                    description,
                    parent_project_id,
                    sandbox_profile_id,
                };
                let proj: Project = api
                    .request_json(
                        Method::PATCH,
                        &format!("/v1/projects/{}", pid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&proj)?;
                } else {
                    let parent_txt = proj
                        .parent_project_id
                        .as_ref()
                        .map_or("top-level", ProjectId::as_str);
                    print_out(&format!(
                        "Updated project {} ({}) [parent={}]",
                        proj.name,
                        proj.id.as_str(),
                        parent_txt
                    ));
                }
                Ok(())
            }
            ProjectCmd::Reorder {
                parent,
                project_ids,
            } => {
                let parent_project_id = parent.as_deref().map(ProjectId::parse).transpose()?;
                let parsed_ids = project_ids
                    .iter()
                    .map(|raw| ProjectId::parse(raw))
                    .collect::<Result<Vec<_>, _>>()?;
                let payload = ReorderProjectsRequest {
                    parent_project_id,
                    project_ids: parsed_ids,
                };
                let resp: ReorderProjectsResponse = api
                    .request_json(Method::POST, "/v1/projects/reorder", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    let parent_txt = payload
                        .parent_project_id
                        .as_ref()
                        .map_or("top-level", ProjectId::as_str);
                    print_out(&format!(
                        "Reordered {} project(s) under {} ({} total in workspace)",
                        payload.project_ids.len(),
                        parent_txt,
                        resp.projects.len()
                    ));
                }
                Ok(())
            }
            ProjectCmd::Delete { project_id } => {
                let pid = ProjectId::parse(&project_id)?;
                let resp: serde_json::Value = api
                    .request_json::<(), _>(
                        Method::DELETE,
                        &format!("/v1/projects/{}", pid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!("Deleted project {}", pid.as_str()));
                }
                Ok(())
            }
        },
        Commands::Mission { action } => match action {
            MissionCmd::Create {
                name,
                avatar,
                title,
                goal,
                repo,
                branch,
                provider,
                model,
                reasoning,
                account,
                sandbox,
            } => {
                let prov = ProviderPlan::parse(&provider)?;
                let eff_reasoning = reasoning
                    .as_deref()
                    .map(ReasoningEffort::parse)
                    .transpose()?;
                let account_id = account.as_deref().map(AccountId::parse).transpose()?;
                // why: the saved folder is on the computer of the saved Helmroom, and another one may not have it
                let usual_repo = cfg
                    .project_dir
                    .as_ref()
                    .filter(|_| is_same_url(&cfg.url, &active_url))
                    .map(|folder| folder.display().to_string());
                let resolved_repo = if repo.trim().is_empty() {
                    usual_repo.unwrap_or_default()
                } else {
                    std::fs::canonicalize(&repo)
                        .map(|p| p.display().to_string())
                        .unwrap_or(repo)
                };
                let payload = CreateMissionRequest {
                    title,
                    goal,
                    repo_path: resolved_repo,
                    target_branch: if branch.trim().is_empty() {
                        None
                    } else {
                        Some(branch)
                    },
                    captain_provider: prov,
                    captain_model: model,
                    captain_reasoning: eff_reasoning,
                    captain_name: name,
                    captain_avatar: avatar,
                    project_id: None,
                    account_id,
                    sandbox_profile_id: resolve_sandbox_flag(&api, sandbox.as_deref()).await?,
                };
                let m: Mission = api
                    .request_json(Method::POST, "/v1/missions", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&m)?;
                } else {
                    print_out(&format!(
                        "Captain {} ({}) created on {} / {} ({}){}",
                        m.captain_name,
                        m.id.as_str(),
                        m.captain_provider.display_name(),
                        m.captain_model,
                        m.captain_reasoning.as_str(),
                        sandbox_suffix(m.sandbox_profile_id.as_ref())
                    ));
                }
                Ok(())
            }
            MissionCmd::List => {
                let resp: ListMissionsResponse = api
                    .request_json::<(), _>(Method::GET, "/v1/missions", None)
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else if resp.missions.is_empty() {
                    print_out(
                        "No missions yet. Start one with `helmroom mission create` or run `helmroom demo`.",
                    );
                } else {
                    for m in resp.missions {
                        print_out(&format!(
                            "{:<14} {:<10} {:<11} {}",
                            m.id.as_str(),
                            m.status.as_str(),
                            m.captain_provider.id(),
                            m.title
                        ));
                    }
                }
                Ok(())
            }
            MissionCmd::Get { mission_id } => {
                let mid = MissionId::parse(&mission_id)?;
                let resp: MissionDetailResponse = api
                    .request_json::<(), _>(
                        Method::GET,
                        &format!("/v1/missions/{}", mid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!(
                        "Mission {} [{}]: {} ({})",
                        resp.mission.id.as_str(),
                        resp.mission.status.as_str(),
                        resp.mission.title,
                        resp.mission.captain_provider.display_name()
                    ));
                    print_out(&format!(
                        "  workers={} inbox={} messages={}",
                        resp.workers.len(),
                        resp.inbox.len(),
                        resp.messages.len()
                    ));
                }
                Ok(())
            }
            MissionCmd::Message {
                mission_id,
                body,
                from_mission,
                correlation_id,
                hop_depth,
            } => {
                let mid = MissionId::parse(&mission_id)?;
                let from_mid = from_mission.as_deref().map(MissionId::parse).transpose()?;
                let payload = SendMissionMessageRequest {
                    body,
                    from_mission_id: from_mid,
                    correlation_id,
                    hop_depth: Some(hop_depth),
                };
                let msg: MissionMessage = api
                    .request_json(
                        Method::POST,
                        &format!("/v1/missions/{}/messages", mid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&msg)?;
                } else {
                    print_out(&format!(
                        "Delivered message {} to {} (hop={}, corr={})",
                        msg.id,
                        msg.to_mission_id.as_str(),
                        msg.hop_depth,
                        msg.correlation_id
                    ));
                }
                Ok(())
            }
            MissionCmd::Archive { mission_id } => {
                let mid = MissionId::parse(&mission_id)?;
                let m: Mission = api
                    .request_json::<(), _>(
                        Method::POST,
                        &format!("/v1/missions/{}/archive", mid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&m)?;
                } else {
                    print_out(&format!("Archived mission {}", m.id.as_str()));
                }
                Ok(())
            }
            MissionCmd::Move {
                mission_id,
                project,
                unassigned,
            } => {
                let mid = MissionId::parse(&mission_id)?;
                let project_id = if unassigned {
                    Some(None)
                } else if let Some(raw_pid) = project {
                    Some(Some(ProjectId::parse(&raw_pid)?))
                } else {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Specify either --project <project_id> or --unassigned.",
                        "Run `helmroom mission move --help` for usage.",
                    ));
                };
                let payload = UpdateMissionRequest {
                    project_id,
                    captain_name: None,
                    captain_avatar: None,
                    sandbox_profile_id: None,
                };
                let m: Mission = api
                    .request_json(
                        Method::PATCH,
                        &format!("/v1/missions/{}", mid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&m)?;
                } else {
                    let target = m
                        .project_id
                        .as_ref()
                        .map_or("unassigned", ProjectId::as_str);
                    print_out(&format!(
                        "Moved Captain {} ({}) to project {}",
                        m.captain_name,
                        m.id.as_str(),
                        target
                    ));
                }
                Ok(())
            }
            MissionCmd::Update {
                mission_id,
                project,
                unassigned,
                name,
                avatar,
                sandbox,
                no_sandbox,
            } => {
                let mid = MissionId::parse(&mission_id)?;
                let project_id = if unassigned {
                    Some(None)
                } else if let Some(raw_pid) = project {
                    Some(Some(ProjectId::parse(&raw_pid)?))
                } else {
                    None
                };
                if project_id.is_none()
                    && name.is_none()
                    && avatar.is_none()
                    && sandbox.is_none()
                    && !no_sandbox
                {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Specify at least one field to update (--project, --unassigned, --name, --avatar, --sandbox, or --no-sandbox).",
                        "Run `helmroom mission update --help` for usage.",
                    ));
                }
                let sandbox_profile_id = if no_sandbox {
                    Some(None)
                } else {
                    resolve_sandbox_flag(&api, sandbox.as_deref())
                        .await?
                        .map(Some)
                };
                let payload = UpdateMissionRequest {
                    project_id,
                    captain_name: name,
                    captain_avatar: avatar,
                    sandbox_profile_id,
                };
                let m: Mission = api
                    .request_json(
                        Method::PATCH,
                        &format!("/v1/missions/{}", mid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&m)?;
                } else {
                    let target = m
                        .project_id
                        .as_ref()
                        .map_or("unassigned", ProjectId::as_str);
                    print_out(&format!(
                        "Updated Captain {} ({}) [project={}, avatar={}]",
                        m.captain_name,
                        m.id.as_str(),
                        target,
                        m.captain_avatar
                    ));
                }
                Ok(())
            }
            MissionCmd::Reorder {
                project,
                mission_ids,
            } => {
                let project_id = project.as_deref().map(ProjectId::parse).transpose()?;
                let parsed_ids = mission_ids
                    .iter()
                    .map(|raw| MissionId::parse(raw))
                    .collect::<Result<Vec<_>, _>>()?;
                let payload = ReorderMissionsRequest {
                    project_id,
                    mission_ids: parsed_ids,
                };
                let resp: ReorderMissionsResponse = api
                    .request_json(Method::POST, "/v1/missions/reorder", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    let target = payload
                        .project_id
                        .as_ref()
                        .map_or("unassigned", ProjectId::as_str);
                    print_out(&format!(
                        "Reordered {} Captain(s) in {} ({} total in workspace)",
                        payload.mission_ids.len(),
                        target,
                        resp.missions.len()
                    ));
                }
                Ok(())
            }
        },
        Commands::Worker { action } => match action {
            WorkerCmd::Spawn(args) => {
                let SpawnArgs {
                    mission,
                    parent_worker,
                    name,
                    avatar,
                    title,
                    role,
                    prompt,
                    provider,
                    model,
                    reasoning,
                    account,
                    sandbox,
                } = *args;
                let mid = MissionId::parse(&mission)?;
                let parent_wid = parent_worker.as_deref().map(WorkerId::parse).transpose()?;
                let parsed_role = role.as_deref().map(WorkerRole::parse).transpose()?;
                let prov = provider.as_deref().map(ProviderPlan::parse).transpose()?;
                let eff_reasoning = reasoning
                    .as_deref()
                    .map(ReasoningEffort::parse)
                    .transpose()?;
                let account_id = account.as_deref().map(AccountId::parse).transpose()?;
                let payload = SpawnWorkerRequest {
                    mission_id: mid,
                    parent_worker_id: parent_wid,
                    name,
                    avatar,
                    title,
                    role: parsed_role,
                    prompt,
                    provider: prov,
                    model,
                    reasoning_effort: eff_reasoning,
                    account_id,
                    sandbox_profile_id: resolve_sandbox_flag(&api, sandbox.as_deref()).await?,
                };
                let w: Worker = api
                    .request_json(Method::POST, "/v1/workers", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&w)?;
                } else {
                    print_out(&format!(
                        "Crewmate {} ({}) [depth {}, {}] spawned on {} / {} ({}){}",
                        w.name,
                        w.id.as_str(),
                        w.depth,
                        w.state.as_str(),
                        w.provider.display_name(),
                        w.model,
                        w.reasoning_effort.as_str(),
                        sandbox_suffix(w.sandbox_profile_id.as_ref())
                    ));
                }
                Ok(())
            }
            WorkerCmd::List { mission } => {
                let path = match mission {
                    Some(m) => {
                        let mid = MissionId::parse(&m)?;
                        format!("/v1/workers?mission_id={}", mid.as_str())
                    }
                    None => "/v1/workers".to_string(),
                };
                let resp: ListWorkersResponse =
                    api.request_json::<(), _>(Method::GET, &path, None).await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    for w in resp.workers {
                        let state_label = if colored && w.state.as_str() == "needs_human" {
                            format!("\x1b[33m{}\x1b[0m", w.state.as_str())
                        } else {
                            w.state.as_str().to_string()
                        };
                        let role_tag = if w.role != WorkerRole::General {
                            format!(" [{}]", w.role.as_str())
                        } else {
                            String::new()
                        };
                        print_out(&format!(
                            "{:<12} d{:<2} {:<10} {:<16} {:<11} {}{}",
                            w.id.as_str(),
                            w.depth,
                            w.name,
                            state_label,
                            w.provider.display_name(),
                            w.title,
                            role_tag
                        ));
                    }
                }
                Ok(())
            }
            WorkerCmd::Diff { worker_id } => {
                let wid = WorkerId::parse(&worker_id)?;
                let resp: WorkerDiffResponse = api
                    .request_json::<(), _>(
                        Method::GET,
                        &format!("/v1/workers/{}/diff", wid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!(
                        "Worker {} ({}) +{} -{} ({} files)",
                        resp.worker_id.as_str(),
                        resp.branch,
                        resp.lines_added,
                        resp.lines_removed,
                        resp.files_changed
                    ));
                    if !resp.diff.is_empty() {
                        print_out(&resp.diff);
                    }
                }
                Ok(())
            }
            WorkerCmd::Steer { worker_id, message } => {
                let wid = WorkerId::parse(&worker_id)?;
                let payload = SteerWorkerRequest { message };
                let w: Worker = api
                    .request_json(
                        Method::POST,
                        &format!("/v1/workers/{}/steer", wid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&w)?;
                } else {
                    print_out(&format!(
                        "Steered worker {} -> {}",
                        w.id.as_str(),
                        w.state.as_str()
                    ));
                }
                Ok(())
            }
            WorkerCmd::Assign {
                worker_id,
                parent_worker,
            } => {
                let wid = WorkerId::parse(&worker_id)?;
                let parent_wid = parent_worker.as_deref().map(WorkerId::parse).transpose()?;
                let payload = ReassignWorkerRequest {
                    parent_worker_id: parent_wid,
                };
                let resp: ReassignWorkerResponse = api
                    .request_json(
                        Method::POST,
                        &format!("/v1/workers/{}/assign", wid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    let parent_label = resp
                        .worker
                        .parent_worker_id
                        .as_ref()
                        .map_or("Captain", WorkerId::as_str);
                    print_out(&format!(
                        "Assigned {} ({}) under {} at depth {} ({} node(s) updated)",
                        resp.worker.name,
                        resp.worker.id.as_str(),
                        parent_label,
                        resp.worker.depth,
                        resp.updated_subtree_count
                    ));
                }
                Ok(())
            }
            WorkerCmd::Spindown { worker_id, reason } => {
                let wid = WorkerId::parse(&worker_id)?;
                let payload = SpindownWorkerRequest { reason };
                let resp: SpindownWorkerResponse = api
                    .request_json(
                        Method::POST,
                        &format!("/v1/workers/{}/spindown", wid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!(
                        "Spun down {} ({} crewmate(s) stopped, {} handoff(s))",
                        resp.worker.name,
                        resp.stopped_ids.len(),
                        resp.handoffs.len()
                    ));
                    for h in &resp.handoffs {
                        print_out(&format!("  [{} (d{})] {}", h.name, h.depth, h.summary));
                    }
                }
                Ok(())
            }
            WorkerCmd::Stop { worker_id } => {
                let wid = WorkerId::parse(&worker_id)?;
                let w: Worker = api
                    .request_json::<(), _>(
                        Method::POST,
                        &format!("/v1/workers/{}/stop", wid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&w)?;
                } else {
                    print_out(&format!(
                        "Hard-killed crewmate {} ({})",
                        w.name,
                        w.id.as_str()
                    ));
                }
                Ok(())
            }
            WorkerCmd::Destroy { worker_id } => {
                let wid = WorkerId::parse(&worker_id)?;
                let resp: DestroyWorkerResponse = api
                    .request_json::<(), _>(
                        Method::DELETE,
                        &format!("/v1/workers/{}", wid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!(
                        "Destroyed {} crewmate(s): {}",
                        resp.count,
                        resp.deleted_ids
                            .iter()
                            .map(WorkerId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                Ok(())
            }
            WorkerCmd::Merge { worker_id } => {
                let wid = WorkerId::parse(&worker_id)?;
                let w: Worker = api
                    .request_json::<(), _>(
                        Method::POST,
                        &format!("/v1/workers/{}/merge", wid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&w)?;
                } else {
                    print_out(&format!(
                        "Merged worker {} ({}) cleanly.",
                        w.id.as_str(),
                        w.branch
                    ));
                }
                Ok(())
            }
        },
        Commands::Chat { action } => match action {
            ChatCmd::List { mission, worker } => {
                let mid = MissionId::parse(&mission)?;
                let path = match worker {
                    Some(w) => {
                        let wid = WorkerId::parse(&w)?;
                        format!(
                            "/v1/chat?mission_id={}&worker_id={}",
                            mid.as_str(),
                            wid.as_str()
                        )
                    }
                    None => format!("/v1/chat?mission_id={}", mid.as_str()),
                };
                let resp: ListChatResponse =
                    api.request_json::<(), _>(Method::GET, &path, None).await?;
                if cli.json {
                    emit_json(&resp)?;
                } else if resp.messages.is_empty() {
                    print_out("No messages in this chatroom yet.");
                } else {
                    for m in resp.messages {
                        if m.attachments.is_empty() {
                            print_out(&format!(
                                "[{}] {}: {}",
                                m.relation.as_str(),
                                m.sender_name,
                                m.body
                            ));
                        } else {
                            let names: Vec<&str> =
                                m.attachments.iter().map(|a| a.name.as_str()).collect();
                            let att_tag = format!("[attachments: {}]", names.join(", "));
                            if m.body.trim().is_empty() {
                                print_out(&format!(
                                    "[{}] {}: {}",
                                    m.relation.as_str(),
                                    m.sender_name,
                                    att_tag
                                ));
                            } else {
                                print_out(&format!(
                                    "[{}] {}: {} {}",
                                    m.relation.as_str(),
                                    m.sender_name,
                                    m.body,
                                    att_tag
                                ));
                            }
                        }
                    }
                }
                Ok(())
            }
            ChatCmd::Send {
                mission,
                worker,
                from_worker,
                from_mission,
                attach,
                body,
            } => {
                let mid = MissionId::parse(&mission)?;
                let target_wid = worker.as_deref().map(WorkerId::parse).transpose()?;
                let from_wid = from_worker.as_deref().map(WorkerId::parse).transpose()?;
                let from_mid = from_mission.as_deref().map(MissionId::parse).transpose()?;
                let body_text = body.unwrap_or_default();
                if body_text.trim().is_empty() && attach.is_empty() {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Provide a message body or at least one --attach file.",
                        "Pass a message string or `--attach <path>` to `helmroom chat send`.",
                    ));
                }
                if attach.len() > MAX_CHAT_ATTACHMENTS {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "A chat message supports at most {MAX_CHAT_ATTACHMENTS} attachments."
                        ),
                        format!("Pass at most {MAX_CHAT_ATTACHMENTS} `--attach` flags."),
                    ));
                }
                let upload_mid = from_mid.as_ref().unwrap_or(&mid);
                let mut uploaded_paths = Vec::with_capacity(attach.len());
                for local_path in &attach {
                    let meta = std::fs::metadata(local_path).map_err(|err| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Failed reading attachment '{}': {err}",
                                local_path.display()
                            ),
                            "Verify the local file path exists and is readable.",
                        )
                    })?;
                    if !meta.is_file() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Attachment '{}' is not a regular file.",
                                local_path.display()
                            ),
                            "Attach individual files rather than directories.",
                        ));
                    }
                    if meta.len() > u64::try_from(MAX_ATTACHMENT_UPLOAD_BYTES).unwrap_or(u64::MAX) {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Attachment '{}' exceeds 25 MiB upload limit.",
                                local_path.display()
                            ),
                            "Attach a file of 25 MiB or smaller.",
                        ));
                    }
                    let bytes = std::fs::read(local_path).map_err(|err| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Failed reading attachment '{}': {err}",
                                local_path.display()
                            ),
                            "Verify file permissions and try again.",
                        )
                    })?;
                    let filename = local_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("attachment.bin");
                    let uploaded = api
                        .upload_workspace_attachment(
                            upload_mid,
                            filename,
                            "application/octet-stream",
                            bytes,
                        )
                        .await?;
                    uploaded_paths.push(uploaded.rel_path);
                }
                let payload = SendChatRequest {
                    mission_id: mid,
                    target_worker_id: target_wid,
                    from_worker_id: from_wid,
                    from_mission_id: from_mid,
                    body: body_text,
                    attachments: uploaded_paths,
                };
                let msg: ChatMessage = api
                    .request_json(Method::POST, "/v1/chat", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&msg)?;
                } else {
                    print_out(&format!("Sent {} [{}]", msg.id, msg.relation.as_str()));
                }
                Ok(())
            }
            ChatCmd::Broadcast {
                message,
                project,
                missions,
                include_crewmates,
            } => {
                let project_id = project.as_deref().map(ProjectId::parse).transpose()?;
                let mission_ids = if missions.is_empty() {
                    None
                } else {
                    let mut parsed = Vec::with_capacity(missions.len());
                    for raw in missions {
                        parsed.push(MissionId::parse(&raw)?);
                    }
                    Some(parsed)
                };
                let payload = BroadcastChatRequest {
                    body: message,
                    mission_ids,
                    project_id,
                    include_crewmates,
                };
                let resp: BroadcastChatResponse = api
                    .request_json(Method::POST, "/v1/chat/broadcast", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    let crew_total = resp
                        .results
                        .iter()
                        .filter(|r| r.worker_id.is_some())
                        .count();
                    if include_crewmates || crew_total > 0 {
                        let cap_total = resp.total_targeted.saturating_sub(crew_total);
                        let cap_delivered = resp
                            .results
                            .iter()
                            .filter(|r| r.worker_id.is_none() && r.delivered)
                            .count();
                        let crew_delivered = resp
                            .results
                            .iter()
                            .filter(|r| r.worker_id.is_some() && r.delivered)
                            .count();
                        let cap_noun = if cap_total == 1 {
                            "Captain"
                        } else {
                            "Captains"
                        };
                        let crew_noun = if crew_total == 1 {
                            "Crewmate"
                        } else {
                            "Crewmates"
                        };
                        print_out(&format!(
                            "Broadcast delivered to {}/{} active recipients ({cap_delivered}/{cap_total} {cap_noun}, {crew_delivered}/{crew_total} {crew_noun}).",
                            resp.delivered_count, resp.total_targeted
                        ));
                    } else {
                        let noun = if resp.total_targeted == 1 {
                            "Captain"
                        } else {
                            "Captains"
                        };
                        print_out(&format!(
                            "Broadcast delivered to {}/{} active {noun}.",
                            resp.delivered_count, resp.total_targeted
                        ));
                    }
                    for item in resp.results.iter().filter(|r| !r.delivered) {
                        let reason = item.error.as_deref().unwrap_or("delivery failed");
                        if let Some(ref wid) = item.worker_id {
                            let wname = item.worker_name.as_deref().unwrap_or(wid.as_str());
                            print_out(&format!(
                                "  FAILED  {wname} (crewmate under {}, {}): {reason}",
                                item.captain_name,
                                wid.as_str()
                            ));
                        } else {
                            print_out(&format!(
                                "  FAILED  {} ({}): {reason}",
                                item.captain_name,
                                item.mission_id.as_str()
                            ));
                        }
                    }
                }
                Ok(())
            }
        },
        Commands::Skill { action } => handle_skill_cmd(&api, action, cli.json).await,
        Commands::Workspace { action } => match action {
            WorkspaceCmd::List { mission } => {
                let mid = MissionId::parse(&mission)?;
                let resp: ListWorkspaceResponse = api
                    .request_json::<(), _>(
                        Method::GET,
                        &format!("/v1/missions/{}/workspace", mid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else if resp.files.is_empty() {
                    print_out("Shared workspace is empty.");
                } else {
                    for f in resp.files {
                        print_out(&format!(
                            "{:<32} {:>7} B  by {}",
                            f.path, f.size_bytes, f.updated_by
                        ));
                    }
                }
                Ok(())
            }
            WorkspaceCmd::Read { mission, path } => {
                let mid = MissionId::parse(&mission)?;
                let file: SharedFile = api
                    .request_json::<(), _>(
                        Method::GET,
                        &format!("/v1/missions/{}/workspace/file?path={path}", mid.as_str()),
                        None,
                    )
                    .await?;
                if cli.json {
                    emit_json(&file)?;
                } else {
                    print_out(&file.content);
                }
                Ok(())
            }
            WorkspaceCmd::Write {
                mission,
                path,
                content,
            } => {
                let mid = MissionId::parse(&mission)?;
                let payload = WriteWorkspaceFileRequest { path, content };
                let file: SharedFile = api
                    .request_json(
                        Method::PUT,
                        &format!("/v1/missions/{}/workspace/file", mid.as_str()),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&file)?;
                } else {
                    print_out(&format!("Saved {} ({} bytes)", file.path, file.size_bytes));
                }
                Ok(())
            }
        },
        Commands::Inbox { action } => match action {
            InboxCmd::List { mission, open } => {
                let mut query = Vec::new();
                if let Some(m) = mission {
                    let mid = MissionId::parse(&m)?;
                    query.push(format!("mission_id={}", mid.as_str()));
                }
                if open {
                    query.push("only_open=true".to_string());
                }
                let path = if query.is_empty() {
                    "/v1/inbox".to_string()
                } else {
                    format!("/v1/inbox?{}", query.join("&"))
                };
                let resp: ListInboxResponse =
                    api.request_json::<(), _>(Method::GET, &path, None).await?;
                if cli.json {
                    emit_json(&resp)?;
                } else if resp.items.is_empty() {
                    print_out("Inbox clear.");
                } else {
                    for it in resp.items {
                        print_out(&format!(
                            "{:<12} {:<9} {:<10} {}",
                            it.id.as_str(),
                            it.status.as_str(),
                            it.kind.as_str(),
                            it.question
                        ));
                    }
                }
                Ok(())
            }
            InboxCmd::Ask {
                mission,
                worker,
                kind,
                question,
            } => {
                let mid = MissionId::parse(&mission)?;
                let wid = worker.as_deref().map(WorkerId::parse).transpose()?;
                let k = InboxKind::parse(&kind)?;
                let payload = AskInboxRequest {
                    mission_id: mid,
                    worker_id: wid,
                    kind: Some(k),
                    question,
                };
                let item: InboxItem = api
                    .request_json(Method::POST, "/v1/inbox", Some(&payload))
                    .await?;
                if cli.json {
                    emit_json(&item)?;
                } else {
                    print_out(&format!("Inbox item {} opened.", item.id.as_str()));
                }
                Ok(())
            }
            InboxCmd::Reply { inbox_id, reply } => {
                let payload = ReplyInboxRequest { reply };
                let resp: InboxReplyResponse = api
                    .request_json(
                        Method::POST,
                        &format!("/v1/inbox/{inbox_id}/reply"),
                        Some(&payload),
                    )
                    .await?;
                if cli.json {
                    emit_json(&resp)?;
                } else {
                    print_out(&format!("Answered inbox item {}", resp.inbox_id.as_str()));
                }
                Ok(())
            }
        },
        Commands::Pin { action } => handle_pin_cmd(&api, cli.json, action).await,
        Commands::Progress { action } => handle_progress_cmd(&api, cli.json, action).await,
        Commands::Card { action } => handle_card_cmd(&api, cli.json, action).await,
        Commands::Schedule { action } => handle_schedule(&api, action, cli.json).await,
        Commands::Sandbox { action } => {
            handle_sandbox_cmd(&api, action, cli.json, cli.token_stdin).await
        }
        Commands::Restart => handle_restart_cmd(&api, cli.json).await,
        Commands::Open { .. }
        | Commands::Status
        | Commands::Setup { .. }
        | Commands::Hello { .. }
        | Commands::Completions { .. }
        | Commands::Config { .. }
        | Commands::Feedback { .. }
        | Commands::Uninstall { .. }
        | Commands::Update { .. }
        | Commands::Demo { .. }
        | Commands::Mcp { action: Some(_) } => Ok(()),
    }
}

/// Reads a JSON config object. A missing or blank file is an empty object.
// why: treating an unreadable file as empty would replace the user's own settings, and harness configs may contain comments
fn read_json_object(path: &Path) -> Result<serde_json::Value, CaptainError> {
    let refuse = |detail: String| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{} was left unchanged: {detail}", path.display()),
            "Omit --write and copy the printed JSON snippet into the file by hand.",
        )
    };
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(err) => return Err(refuse(err.to_string())),
    };
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(val) if val.is_object() => Ok(val),
        Ok(_) => Err(refuse("it is not a JSON object".to_string())),
        Err(err) => Err(refuse(format!("it is not plain JSON ({err})"))),
    }
}

async fn handle_feedback(
    cli: &Cli,
    mut cfg: ClientConfig,
    action: &FeedbackCmd,
) -> Result<(), CaptainError> {
    match action {
        FeedbackCmd::Enable => {
            cfg.feedback.enabled = true;
            let saved = save_config(&cfg)?;
            if cli.json {
                emit_json(
                    &json!({ "feedback_enabled": true, "config": saved.display().to_string() }),
                )?;
            } else {
                print_out(
                    "Opt-in feedback enabled. Reports remain redacted and require explicit invocation.",
                );
            }
            Ok(())
        }
        FeedbackCmd::Disable => {
            cfg.feedback.enabled = false;
            let saved = save_config(&cfg)?;
            if cli.json {
                emit_json(
                    &json!({ "feedback_enabled": false, "config": saved.display().to_string() }),
                )?;
            } else {
                print_out("Feedback reporting disabled.");
            }
            Ok(())
        }
        FeedbackCmd::Status => {
            if cli.json {
                emit_json(&json!({
                    "feedback_enabled": cfg.feedback.enabled,
                    "feedback_url": cfg.feedback.url
                }))?;
            } else {
                print_out(&format!(
                    "Feedback reporting: {} ({})",
                    if cfg.feedback.enabled {
                        "ENABLED"
                    } else {
                        "DISABLED (default)"
                    },
                    cfg.feedback.url
                ));
            }
            Ok(())
        }
        FeedbackCmd::Send {
            summary,
            category,
            repro,
            dry_run,
            send,
            feedback_url,
        } => {
            let payload = build_redacted_feedback(category, summary, repro, Vec::new(), "");
            if *dry_run {
                emit_json(&payload)?;
                return Ok(());
            }
            if !cfg.feedback.enabled && !*send {
                return Err(CaptainError::feedback_disabled());
            }
            let target_url = feedback_url.as_deref().unwrap_or(&cfg.feedback.url);
            let reply = submit_feedback(target_url, &payload).await?;
            if cli.json {
                emit_json(&reply)?;
            } else {
                print_out("Redacted feedback report submitted. Thank you.");
            }
            Ok(())
        }
    }
}

/// A demo daemon that stops, and takes its temporary files with it, when dropped.
struct DemoDaemon {
    child: Child,
    // why: a killed daemon cannot delete its own temporary directory, so the CLI owns the parent of it
    _temp: TempUpdateDir,
}

impl Drop for DemoDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Picks the demo port. Without `--port`, a busy default port falls back to a free one.
fn resolve_demo_port(requested: Option<u16>, default: u16) -> Result<u16, CaptainError> {
    let wanted = requested.unwrap_or(default);
    let free_port = |port: u16| {
        TcpListener::bind(("127.0.0.1", port))
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
    };
    free_port(wanted)
        .or_else(|err| {
            if requested.is_some() {
                Err(err)
            } else {
                free_port(0)
            }
        })
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Conflict,
                format!("Port {wanted} is not available for the demo: {err}"),
                "Omit --port to use any free port.",
            )
        })
}

async fn wait_for_stop_signal() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn handle_demo(port: Option<u16>, once: bool, json_mode: bool) -> Result<(), CaptainError> {
    let daemon_bin = resolve_helmroomd_binary().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::NotFound,
            "Could not find `helmroomd` next to `helmroom` or on PATH.",
            "Install the Helmroom daemon bundle: curl -fsSL https://helmroom.dev/install.sh | sh",
        )
    })?;

    let listen = format!("127.0.0.1:{}", resolve_demo_port(port, DEFAULT_APP_PORT)?);
    let base_url = format!("http://{listen}");
    let temp = TempUpdateDir::new("helmroom-demo")?;
    let child = Command::new(&daemon_bin)
        .args(["demo", "--listen", &listen])
        .env("TMPDIR", temp.path())
        .env("TMP", temp.path())
        .env("TEMP", temp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed starting `helmroomd demo`: {err}"),
                "Check binary permissions on `helmroomd`.",
            )
        })?;
    let mut daemon = DemoDaemon { child, _temp: temp };

    let api = ApiClient::new(&base_url, None)?;
    let deadline = Instant::now() + DEMO_START_TIMEOUT;
    loop {
        if api
            .request_json::<(), HealthResponse>(Method::GET, "/healthz", None)
            .await
            .is_ok_and(|h| h.mode == "simulated-demo")
        {
            break;
        }
        let exited = daemon.child.try_wait().ok().flatten();
        if exited.is_some() || Instant::now() >= deadline {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                match exited {
                    Some(status) => format!("Demo daemon exited early with {status}."),
                    None => format!("Demo daemon did not become healthy on {base_url}."),
                },
                "Try a different loopback port with `helmroom demo --port 7711`.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    let missions: ListMissionsResponse = api
        .request_json::<(), _>(Method::GET, "/v1/missions", None)
        .await?;
    let workers: ListWorkersResponse = api
        .request_json::<(), _>(Method::GET, "/v1/workers", None)
        .await?;
    let inbox: ListInboxResponse = api
        .request_json::<(), _>(Method::GET, "/v1/inbox?only_open=true", None)
        .await?;

    if json_mode {
        emit_json(&json!({
            "url": base_url,
            "mode": "simulated-demo",
            "missions": missions.missions,
            "workers": workers.workers,
            "inbox_open": inbox.items
        }))?;
    } else {
        print_out(&format!(
            "Helmroom demo ready at {base_url} (simulated-demo mode)"
        ));
        print_out(&format!(
            "  Captains: {}  |  Workers: {}  |  Open Inbox: {}",
            missions.missions.len(),
            workers.workers.len(),
            inbox.items.len()
        ));
        for w in &workers.workers {
            let indent = "  ".repeat(usize::try_from(w.depth).unwrap_or(1));
            print_out(&format!(
                "{indent}- {:<8} {:<16} {:<11} {}",
                w.name,
                w.state.as_str(),
                w.provider.display_name(),
                w.title
            ));
        }
        if let Some(m) = missions.missions.first() {
            print_out(&format!(
                "  Next: open {base_url} or run `helmroom --url {base_url} chat list --mission {}`",
                m.id.as_str()
            ));
        }
    }

    if !once {
        eprintln!("Demo running on {base_url}. Press Ctrl-C to stop.");
        wait_for_stop_signal().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{
        ChatCmd, Cli, Commands, MissionCmd, PinCmd, ProjectCmd, WorkerCmd, resolve_active_url,
        resolve_demo_port, sandbox_suffix,
    };
    use crate::sandbox_cmd::{SandboxCmd, SandboxProfileCmd};
    use helmroom_core::sandbox::SandboxProfileId;

    #[test]
    fn pin_cli_subcommands_parse_cleanly() {
        let parsed = Cli::try_parse_from([
            "helmroom",
            "pin",
            "list",
            "--scope",
            "mission",
            "--mission",
            "m-1",
            "--tag",
            "ops",
            "--query",
            "deploy",
            "--json",
        ])
        .expect("parse pin list");
        assert!(parsed.json);
        assert!(matches!(
            parsed.command,
            Some(Commands::Pin {
                action: PinCmd::List { .. }
            })
        ));

        let add = Cli::try_parse_from([
            "helmroom",
            "pin",
            "add",
            "--title",
            "Build cmd",
            "--body",
            "cargo test",
            "--scope",
            "global",
            "--tag",
            "ci",
            "--tag",
            "rust",
            "--agent-context",
            "--json",
        ])
        .expect("parse pin add");
        match add.command {
            Some(Commands::Pin {
                action:
                    PinCmd::Add {
                        title,
                        body,
                        tags,
                        agent_context,
                        ..
                    },
            }) => {
                assert_eq!(title, "Build cmd");
                assert_eq!(body.as_deref(), Some("cargo test"));
                assert_eq!(tags, vec!["ci", "rust"]);
                assert!(agent_context);
            }
            _ => panic!("expected pin add"),
        }

        let edit = Cli::try_parse_from([
            "helmroom",
            "pin",
            "edit",
            "pin-12345678",
            "--title",
            "Updated",
            "--agent-context",
            "false",
        ])
        .expect("parse pin edit");
        match edit.command {
            Some(Commands::Pin {
                action:
                    PinCmd::Edit {
                        pin_id,
                        title,
                        agent_context,
                        ..
                    },
            }) => {
                assert_eq!(pin_id, "pin-12345678");
                assert_eq!(title.as_deref(), Some("Updated"));
                assert_eq!(agent_context, Some(false));
            }
            _ => panic!("expected pin edit"),
        }

        let show = Cli::try_parse_from(["helmroom", "pin", "show", "pin-12345678", "--json"])
            .expect("parse pin show");
        assert!(matches!(
            show.command,
            Some(Commands::Pin {
                action: PinCmd::Show { .. }
            })
        ));

        let del = Cli::try_parse_from(["helmroom", "pin", "delete", "pin-12345678", "--json"])
            .expect("parse pin delete");
        assert!(matches!(
            del.command,
            Some(Commands::Pin {
                action: PinCmd::Delete { .. }
            })
        ));
    }

    #[test]
    fn open_and_up_cli_subcommands_parse_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let bare = Cli::try_parse_from(["helmroom"])?;
        assert!(bare.command.is_none());

        let open_default = Cli::try_parse_from(["helmroom", "open"])?;
        match open_default.command {
            Some(Commands::Open {
                browser,
                no_browser,
                listen,
                data_dir,
            }) => {
                assert!(!browser);
                assert!(!no_browser);
                assert_eq!(listen, None);
                assert!(data_dir.is_none());
            }
            _ => return Err("expected open command".into()),
        }

        let up_alias = Cli::try_parse_from([
            "helmroom",
            "up",
            "--no-browser",
            "--listen",
            "127.0.0.1:17710",
            "--data-dir",
            "/tmp/hr-data",
            "--json",
        ])?;
        assert!(up_alias.json);
        match up_alias.command {
            Some(Commands::Open {
                browser,
                no_browser,
                listen,
                data_dir,
            }) => {
                assert!(!browser);
                assert!(no_browser);
                assert_eq!(listen, Some("127.0.0.1:17710".parse()?));
                assert_eq!(
                    data_dir.as_deref(),
                    Some(std::path::Path::new("/tmp/hr-data"))
                );
            }
            _ => return Err("expected open command via up alias".into()),
        }

        let browser_flag = Cli::try_parse_from(["helmroom", "open", "--browser"])?;
        assert!(matches!(
            browser_flag.command,
            Some(Commands::Open {
                browser: true,
                no_browser: false,
                ..
            })
        ));

        assert!(Cli::try_parse_from(["helmroom", "open", "--browser", "--no-browser"]).is_err());
        Ok(())
    }

    #[test]
    fn update_and_restart_cli_subcommands_parse_cleanly() -> Result<(), Box<dyn std::error::Error>>
    {
        let check = Cli::try_parse_from(["helmroom", "update", "--check", "--json"])?;
        assert!(check.json);
        match check.command {
            Some(Commands::Update {
                check,
                version,
                no_restart,
                base_url,
            }) => {
                assert!(check);
                assert!(version.is_none());
                assert!(!no_restart);
                assert!(base_url.is_none());
            }
            _ => return Err("expected update command".into()),
        }

        let apply = Cli::try_parse_from([
            "helmroom",
            "update",
            "--version",
            "v1.2.0",
            "--no-restart",
            "--base-url",
            "http://127.0.0.1:9999",
        ])?;
        match apply.command {
            Some(Commands::Update {
                check,
                version,
                no_restart,
                base_url,
            }) => {
                assert!(!check);
                assert_eq!(version.as_deref(), Some("v1.2.0"));
                assert!(no_restart);
                assert_eq!(base_url.as_deref(), Some("http://127.0.0.1:9999"));
            }
            _ => return Err("expected update command".into()),
        }

        let restart = Cli::try_parse_from(["helmroom", "restart", "--json"])?;
        assert!(restart.json);
        assert!(matches!(restart.command, Some(Commands::Restart)));
        Ok(())
    }

    #[test]
    fn demo_port_falls_back_only_when_the_user_did_not_choose_one()
    -> Result<(), Box<dyn std::error::Error>> {
        let busy = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = busy.local_addr()?.port();
        assert!(resolve_demo_port(Some(port), port).is_err());
        assert_ne!(resolve_demo_port(None, port)?, port);
        drop(busy);
        assert_eq!(resolve_demo_port(None, port)?, port);
        Ok(())
    }

    #[test]
    fn active_url_prefers_cli_flag_then_env_then_config() {
        assert_eq!(
            resolve_active_url(
                Some("http://127.0.0.1:9001"),
                Some("http://127.0.0.1:9002"),
                "http://127.0.0.1:7710"
            ),
            "http://127.0.0.1:9001"
        );
        assert_eq!(
            resolve_active_url(
                None,
                Some(" http://127.0.0.1:9002 "),
                "http://127.0.0.1:7710"
            ),
            "http://127.0.0.1:9002"
        );
        assert_eq!(
            resolve_active_url(None, Some("   "), "http://127.0.0.1:7710"),
            "http://127.0.0.1:7710"
        );
        assert_eq!(
            resolve_active_url(None, None, "http://127.0.0.1:7710"),
            "http://127.0.0.1:7710"
        );
    }

    #[test]
    fn chat_broadcast_cli_subcommand_parses_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let all = Cli::try_parse_from(["helmroom", "chat", "broadcast", "Standup in 5m"])?;
        match all.command {
            Some(Commands::Chat {
                action:
                    ChatCmd::Broadcast {
                        message,
                        project,
                        missions,
                        include_crewmates,
                    },
            }) => {
                assert_eq!(message, "Standup in 5m");
                assert!(project.is_none());
                assert!(missions.is_empty());
                assert!(!include_crewmates);
            }
            _ => return Err("expected chat broadcast command".into()),
        }

        let by_project = Cli::try_parse_from([
            "helmroom",
            "chat",
            "broadcast",
            "Freeze release",
            "--project",
            "p-core",
            "--include-crewmates",
            "--json",
        ])?;
        assert!(by_project.json);
        match by_project.command {
            Some(Commands::Chat {
                action:
                    ChatCmd::Broadcast {
                        message,
                        project,
                        missions,
                        include_crewmates,
                    },
            }) => {
                assert_eq!(message, "Freeze release");
                assert_eq!(project.as_deref(), Some("p-core"));
                assert!(missions.is_empty());
                assert!(include_crewmates);
            }
            _ => return Err("expected chat broadcast command".into()),
        }

        let by_missions = Cli::try_parse_from([
            "helmroom",
            "chat",
            "broadcast",
            "Ping subset",
            "--mission",
            "m-alpha",
            "--mission",
            "m-beta",
            "--all-agents",
        ])?;
        match by_missions.command {
            Some(Commands::Chat {
                action:
                    ChatCmd::Broadcast {
                        message,
                        project,
                        missions,
                        include_crewmates,
                    },
            }) => {
                assert_eq!(message, "Ping subset");
                assert!(project.is_none());
                assert_eq!(missions, vec!["m-alpha", "m-beta"]);
                assert!(include_crewmates);
            }
            _ => return Err("expected chat broadcast command".into()),
        }

        assert!(
            Cli::try_parse_from([
                "helmroom",
                "chat",
                "broadcast",
                "Conflict",
                "--project",
                "p-1",
                "--mission",
                "m-1",
            ])
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn sandbox_flags_and_subcommands_parse_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        const PROFILE: &str = "sbx-0123456789abcdef0123456789abcdef";

        let create = Cli::try_parse_from([
            "helmroom",
            "mission",
            "create",
            "--title",
            "Crew",
            "--goal",
            "Ship",
            "--sandbox",
            PROFILE,
        ])?;
        match create.command {
            Some(Commands::Mission {
                action: MissionCmd::Create { sandbox, .. },
            }) => assert_eq!(sandbox.as_deref(), Some(PROFILE)),
            _ => return Err("expected mission create".into()),
        }
        let plain = Cli::try_parse_from([
            "helmroom", "mission", "create", "--title", "T", "--goal", "G",
        ])?;
        assert!(matches!(
            plain.command,
            Some(Commands::Mission {
                action: MissionCmd::Create { sandbox: None, .. }
            })
        ));

        let spawn = Cli::try_parse_from([
            "helmroom",
            "crewmate",
            "spawn",
            "--mission",
            "m-1",
            "--title",
            "Scout",
            "--prompt",
            "Look around",
            "--sandbox",
            "default",
        ])?;
        match spawn.command {
            Some(Commands::Worker {
                action: WorkerCmd::Spawn(args),
            }) => {
                assert_eq!(args.sandbox.as_deref(), Some("default"));
                assert_eq!(args.mission, "m-1");
                assert_eq!(args.title, "Scout");
            }
            _ => return Err("expected crewmate spawn".into()),
        }

        let project = Cli::try_parse_from([
            "helmroom",
            "project",
            "create",
            "--name",
            "Lab",
            "--sandbox",
            PROFILE,
        ])?;
        assert!(matches!(
            project.command,
            Some(Commands::Project {
                action: ProjectCmd::Create {
                    sandbox: Some(_),
                    ..
                }
            })
        ));

        let update = Cli::try_parse_from(["helmroom", "mission", "update", "m-1", "--no-sandbox"])?;
        match update.command {
            Some(Commands::Mission {
                action:
                    MissionCmd::Update {
                        sandbox,
                        no_sandbox,
                        ..
                    },
            }) => {
                assert!(sandbox.is_none());
                assert!(no_sandbox);
            }
            _ => return Err("expected mission update".into()),
        }
        let rename =
            Cli::try_parse_from(["helmroom", "project", "update", "p-1", "--sandbox", PROFILE])?;
        assert!(matches!(
            rename.command,
            Some(Commands::Project {
                action: ProjectCmd::Rename {
                    sandbox: Some(_),
                    no_sandbox: false,
                    ..
                }
            })
        ));
        for clash in [["mission", "update", "m-1"], ["project", "rename", "p-1"]] {
            let mut argv = vec!["helmroom"];
            argv.extend_from_slice(&clash);
            argv.extend_from_slice(&["--sandbox", PROFILE, "--no-sandbox"]);
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "setting and clearing a sandbox at once is refused"
            );
        }

        let list = Cli::try_parse_from(["helmroom", "sandbox", "profile", "list", "--json"])?;
        assert!(list.json);
        assert!(matches!(
            list.command,
            Some(Commands::Sandbox {
                action: SandboxCmd::Profile {
                    action: SandboxProfileCmd::List
                }
            })
        ));
        let aliased = Cli::try_parse_from(["helmroom", "sandboxes", "list", "--mission", "m-1"])?;
        assert!(matches!(
            aliased.command,
            Some(Commands::Sandbox {
                action: SandboxCmd::List { .. }
            })
        ));
        let probe = Cli::try_parse_from(["helmroom", "sandbox", "profiles", "probe", PROFILE])?;
        assert!(matches!(
            probe.command,
            Some(Commands::Sandbox {
                action: SandboxCmd::Profile {
                    action: SandboxProfileCmd::Probe { .. }
                }
            })
        ));

        let id = SandboxProfileId::parse(PROFILE)?;
        assert_eq!(sandbox_suffix(Some(&id)), format!(" [sandbox {PROFILE}]"));
        assert_eq!(sandbox_suffix(None), "");
        Ok(())
    }
}
