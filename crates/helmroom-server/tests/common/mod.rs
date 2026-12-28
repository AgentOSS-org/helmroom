use std::path::Path;
use std::process::Command;

/// Builds a CLI command that ignores the Helmroom session the tests were started from.
// why: agents run these tests with HELMROOM_URL and HELMROOM_TOKEN set, which would point the CLI at the user's live daemon
pub fn cli_command(bin: impl AsRef<Path>) -> Command {
    let mut cmd = Command::new(bin.as_ref());
    for prefix in ["HELMROOM", "CAPTAIN"] {
        for name in [
            "URL",
            "TOKEN",
            "MISSION_ID",
            "CREWMATE_ID",
            "WORKER_ID",
            "DATA_DIR",
        ] {
            cmd.env_remove(format!("{prefix}_{name}"));
        }
    }
    cmd
}
