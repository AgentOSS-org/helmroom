//! Helmroom daemon library exposing the HTTP router, MCP adapter, and agent supervisor.
#![forbid(unsafe_code)]

pub mod auth_flows;
mod events;
pub mod http;
pub mod live_probe;
pub mod maintenance;
pub mod mcp;
pub mod pins_api;
pub mod progress_api;
mod run_paths;
pub mod sandbox;
pub mod sandbox_api;
pub mod scheduler;
pub mod skills_api;
mod stdout_frame;
pub mod supervisor;
mod terminal;
#[cfg(windows)]
pub use terminal::run_pty_child;
mod terminal_api;
pub mod updater;

pub use auth_flows::AuthFlowManager;
pub use http::{AppConfig, AppState, build_router};
pub use supervisor::{RuntimeMode, Supervisor};
pub use updater::UpdaterConfig;
