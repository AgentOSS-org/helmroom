//! Decide on the renderer before GTK starts. Only automatic launches own a
//! probe. Neither an explicit override nor the second half of exec starts one.
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::launch;

pub(super) const LAUNCHED: &str = "HELMROOM_COMPOSITOR_LAUNCHED";
const DISABLE: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
const FORCE: &str = "WEBKIT_FORCE_DMABUF_RENDERER";
const SHM: &str = "WEBKIT_DMABUF_RENDERER_FORCE_SHM";
const CPU: &str = "WEBKIT_SKIA_ENABLE_CPU_RENDERING";
const THREADS: &str = "WEBKIT_SKIA_CPU_PAINTING_THREADS";
const RENDERER_VARS: [&str; 6] = [
    DISABLE,
    FORCE,
    SHM,
    CPU,
    THREADS,
    "WEBKIT_DISABLE_COMPOSITING_MODE",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Software,
    Cpu,
    Gpu,
}

#[derive(Debug, PartialEq, Eq)]
enum Launch {
    Inherit,
    Explicit(Mode),
    Auto,
    Monitor(Status),
}

fn select(get: impl Fn(&str) -> Option<OsString>) -> Launch {
    if let Some(marker) = get(LAUNCHED) {
        return match marker.to_str() {
            Some("trying") => Launch::Monitor(Status::Trying),
            Some("ok") => Launch::Monitor(Status::Ok),
            _ => Launch::Inherit,
        };
    }
    match get("HELMROOM_COMPOSITOR") {
        Some(value) => match value.to_str() {
            Some("off" | "software" | "0") => Launch::Explicit(Mode::Software),
            Some("cpu") => Launch::Explicit(Mode::Cpu),
            Some("gpu") => Launch::Explicit(Mode::Gpu),
            Some("auto") => Launch::Auto,
            _ => Launch::Inherit,
        },
        None if RENDERER_VARS.iter().any(|name| get(name).is_some()) => Launch::Inherit,
        None => Launch::Auto,
    }
}

pub(super) fn scrub_child(mut command: Command) -> Command {
    command.env_remove(LAUNCHED);
    for key in RENDERER_VARS {
        command.env_remove(key);
    }
    command
}

fn configure(command: Command, mode: Mode, marker: &str) -> Command {
    let mut command = scrub_child(command);
    command.env(LAUNCHED, marker);
    if mode == Mode::Software {
        command.env(DISABLE, "1");
    } else {
        // Debian/Ubuntu disable DMA-BUF on NVIDIA by default. Force the
        // compositor but transfer frames through shared memory.
        command.env(DISABLE, "0").env(FORCE, "1").env(SHM, "1");
        if mode == Mode::Cpu {
            command.env(CPU, "1").env(THREADS, "2");
        }
    }
    command
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Trying,
    Ok,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stack {
    webkit: String,
    gpu: String,
}

#[derive(Serialize, Deserialize)]
struct Record {
    mode: Mode,
    #[serde(flatten)]
    stack: Stack,
    status: Status,
    updated_at: u64,
}

enum Event {
    Start,
    Healthy,
    Crash,
}

#[derive(Clone)]
struct Probe {
    dir: PathBuf,
    stack: Stack,
}

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

impl Probe {
    fn path(&self) -> PathBuf {
        self.dir.join("compositor-probe.json")
    }

    fn read(&self) -> io::Result<Option<Status>> {
        let file = match File::open(self.path()) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let mut bytes = Vec::new();
        file.take(8192).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice::<Record>(&bytes)
            .ok()
            .filter(|record| record.mode == Mode::Cpu && record.stack == self.stack)
            .map(|record| record.status))
    }

    fn write(&self, status: Status) -> io::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let record = Record {
            mode: Mode::Cpu,
            stack: self.stack.clone(),
            status,
            updated_at: now.as_secs(),
        };
        let temp = self.dir.join(format!(
            ".compositor-{}-{}.tmp",
            std::process::id(),
            now.as_nanos()
        ));
        let bytes = serde_json::to_vec(&record)?;
        let mut file = private_file().create_new(true).open(&temp)?;
        let result = file.write_all(&bytes);
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, self.path()));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    // Serialize the read/modify/rename across desktop instances. A late DOM
    // result must never undo a crash or overwrite another stack's probe.
    fn transition(&self, event: Event) -> io::Result<Option<Status>> {
        fs::create_dir_all(&self.dir)?;
        let lock = private_file()
            .create(true)
            .truncate(false)
            .open(self.dir.join("compositor-probe.lock"))?;
        lock.lock()?;
        let next = match (event, self.read()?) {
            (Event::Start, None) => Status::Trying,
            (Event::Start, Some(Status::Trying)) => Status::Failed,
            (Event::Healthy, Some(Status::Trying)) => Status::Ok,
            (Event::Crash, Some(Status::Trying | Status::Ok)) => Status::Failed,
            (_, current) => return Ok(current),
        };
        self.write(next)?;
        Ok(Some(next))
    }

    fn automatic(&self, command: Command) -> Command {
        // Never try acceleration without a persisted crash guard.
        match self.transition(Event::Start) {
            Ok(Some(Status::Trying)) => configure(command, Mode::Cpu, "trying"),
            Ok(Some(Status::Ok)) => configure(command, Mode::Cpu, "ok"),
            _ => configure(command, Mode::Software, "1"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempTestDir;
    use std::collections::HashMap;
    use std::ffi::OsStr;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fixture(dir: &TempTestDir) -> Probe {
        Probe {
            dir: dir.path().to_owned(),
            stack: Stack {
                webkit: "2.50.0".into(),
                gpu: "driver-1".into(),
            },
        }
    }

    fn command() -> Command {
        let mut command = Command::new("helmroom-desktop");
        for key in RENDERER_VARS {
            command.env(key, "conflict");
        }
        command
    }

    fn check_env(command: &Command, mode: Mode, marker: &str) {
        let settings: HashMap<_, _> = command.get_envs().collect();
        let compositing = mode != Mode::Software;
        let cpu = mode == Mode::Cpu;
        for (key, value) in [
            (LAUNCHED, Some(marker)),
            (DISABLE, Some(if compositing { "0" } else { "1" })),
            (FORCE, compositing.then_some("1")),
            (SHM, compositing.then_some("1")),
            (CPU, cpu.then_some("1")),
            (THREADS, cpu.then_some("2")),
            ("WEBKIT_DISABLE_COMPOSITING_MODE", None),
        ] {
            assert_eq!(
                settings.get(OsStr::new(key)),
                Some(&value.map(OsStr::new)),
                "{key}"
            );
        }
    }

    #[test]
    fn fresh_launch_persists_a_private_cpu_probe_before_exec() -> TestResult {
        let dir = TempTestDir::new("probe")?;
        let probe = fixture(&dir);
        check_env(&probe.automatic(command()), Mode::Cpu, "trying");
        let record: serde_json::Value = serde_json::from_slice(&fs::read(probe.path())?)?;
        assert_eq!(record["mode"], "cpu");
        assert_eq!(record["status"], "trying");
        assert_eq!(record["webkit"], "2.50.0");
        assert_eq!(record["gpu"], "driver-1");
        assert!(record["updated_at"].is_u64());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(probe.path())?.permissions().mode() & 0o777,
                0o600
            );
        }
        Ok(())
    }

    #[test]
    fn interrupted_startup_falls_back_and_stays_failed() -> TestResult {
        let dir = TempTestDir::new("fallback")?;
        let probe = fixture(&dir);
        probe.transition(Event::Start)?;
        check_env(&probe.automatic(command()), Mode::Software, "1");
        assert_eq!(probe.read()?, Some(Status::Failed));
        // Whitespace makes an accidental rewrite detectable even in the same second.
        let mut bytes = fs::read(probe.path())?;
        bytes.push(b'\n');
        fs::write(probe.path(), &bytes)?;
        check_env(&probe.automatic(command()), Mode::Software, "1");
        assert_eq!(fs::read(probe.path())?, bytes);
        Ok(())
    }

    #[test]
    fn healthy_restarts_use_cpu_until_a_live_crash() -> TestResult {
        let dir = TempTestDir::new("healthy")?;
        let probe = fixture(&dir);
        probe.transition(Event::Start)?;
        probe.transition(Event::Healthy)?;
        check_env(&probe.automatic(command()), Mode::Cpu, "ok");
        assert_eq!(probe.read()?, Some(Status::Ok));
        probe.transition(Event::Crash)?;
        assert_eq!(probe.read()?, Some(Status::Failed));
        check_env(&probe.automatic(command()), Mode::Software, "1");
        Ok(())
    }

    #[test]
    fn late_health_confirmation_cannot_undo_a_crash() -> TestResult {
        let dir = TempTestDir::new("crash")?;
        let probe = fixture(&dir);
        probe.transition(Event::Start)?;
        probe.transition(Event::Crash)?;
        probe.transition(Event::Healthy)?;
        assert_eq!(probe.read()?, Some(Status::Failed));
        Ok(())
    }

    #[test]
    fn either_version_change_retries_and_ignores_old_callbacks() -> TestResult {
        let dir = TempTestDir::new("versions")?;
        let mut probe = fixture(&dir);
        probe.transition(Event::Start)?;
        for webkit in [true, false] {
            probe.transition(Event::Crash)?;
            assert_eq!(probe.read()?, Some(Status::Failed));
            let old = probe.clone();
            if webkit {
                probe.stack.webkit = "2.50.1".into();
            } else {
                probe.stack.gpu = "driver-2".into();
            }
            check_env(&probe.automatic(command()), Mode::Cpu, "trying");
            old.transition(Event::Healthy)?;
            old.transition(Event::Crash)?;
            assert_eq!(probe.read()?, Some(Status::Trying));
        }
        Ok(())
    }

    #[test]
    fn corrupt_or_truncated_records_are_replaced() -> TestResult {
        let dir = TempTestDir::new("corrupt")?;
        let probe = fixture(&dir);
        for bad in ["", "{\"mode\":", "garbage", "{\"status\":\"ok\"}"] {
            fs::write(probe.path(), bad)?;
            check_env(&probe.automatic(command()), Mode::Cpu, "trying");
            assert_eq!(probe.read()?, Some(Status::Trying));
        }
        Ok(())
    }

    #[test]
    fn unavailable_storage_never_runs_an_unguarded_probe() -> TestResult {
        let dir = TempTestDir::new("unavailable")?;
        let probe = fixture(&dir);
        fs::create_dir(probe.path())?;
        check_env(&probe.automatic(command()), Mode::Software, "1");
        Ok(())
    }

    #[test]
    fn user_renderer_settings_skip_exec_even_when_empty() {
        assert_eq!(select(|_| None), Launch::Auto);
        for var in RENDERER_VARS {
            assert_eq!(
                select(|key| (key == var).then(OsString::new)),
                Launch::Inherit
            );
        }
    }

    #[test]
    fn explicit_choices_override_conflicting_webkit_settings() {
        for (value, mode) in [
            ("off", Mode::Software),
            ("software", Mode::Software),
            ("0", Mode::Software),
            ("cpu", Mode::Cpu),
            ("gpu", Mode::Gpu),
        ] {
            let launch = select(|key| match key {
                "HELMROOM_COMPOSITOR" => Some(value.into()),
                DISABLE => Some("1".into()),
                _ => None,
            });
            assert_eq!(launch, Launch::Explicit(mode));
            check_env(&configure(command(), mode, "1"), mode, "1");
        }
        assert_eq!(
            select(|key| match key {
                "HELMROOM_COMPOSITOR" => Some("auto".into()),
                FORCE => Some("1".into()),
                _ => None,
            }),
            Launch::Auto
        );
    }

    #[test]
    fn sentinel_prevents_exec_even_for_explicit_auto() {
        for (value, expected) in [
            ("1", Launch::Inherit),
            ("", Launch::Inherit),
            ("trying", Launch::Monitor(Status::Trying)),
            ("ok", Launch::Monitor(Status::Ok)),
        ] {
            assert_eq!(
                select(|key| match key {
                    LAUNCHED => Some(value.into()),
                    "HELMROOM_COMPOSITOR" => Some("auto".into()),
                    _ => None,
                }),
                expected
            );
        }
    }

    #[test]
    fn child_commands_strip_launcher_and_renderer_but_retain_other_settings() {
        let mut command = configure(command(), Mode::Cpu, "trying");
        command.env("UNRELATED", "keep");
        let child = scrub_child(command);
        let settings: HashMap<_, _> = child.get_envs().collect();
        for key in RENDERER_VARS.into_iter().chain([LAUNCHED]) {
            assert_eq!(settings.get(OsStr::new(key)), Some(&None), "{key}");
        }
        assert_eq!(
            settings.get(OsStr::new("UNRELATED")),
            Some(&Some(OsStr::new("keep")))
        );
    }
}
