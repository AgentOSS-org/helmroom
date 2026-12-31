use std::env;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use webkit2gtk::{LoadEvent, WebProcessTerminationReason, WebViewExt, glib};

use super::{Event, Launch, Probe, Stack, Status, configure, select};

fn gpu_driver() -> String {
    let mut drivers = Vec::new();
    if let Ok(version) = fs::read_to_string("/proc/driver/nvidia/version")
        && let Some(line) = version.lines().next()
    {
        drivers.push(line.to_owned());
    }
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .strip_prefix("card")
                .is_some_and(|id| id.parse::<u32>().is_ok())
                && let Ok(device) = fs::read_to_string(entry.path().join("device/uevent"))
                && let Some(driver) = device.lines().find_map(|line| line.strip_prefix("DRIVER="))
            {
                drivers.push(driver.to_owned());
            }
        }
    }
    if drivers.is_empty() {
        return "unknown".into();
    }
    // In-tree DRM drivers change with the kernel.
    if let Ok(release) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        drivers.push(release.trim().to_owned());
    }
    drivers.sort();
    drivers.join(", ")
}

impl Probe {
    fn current() -> Self {
        // Mirror Tauri's Linux app_data_dir before an app handle exists.
        let dir = crate::data_dir_override().unwrap_or_else(|| {
            env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
                .map(|dir| dir.join("org.agentoss.helmroom"))
                .unwrap_or_else(|| PathBuf::from("./helmroom-data"))
        });
        Self {
            dir,
            stack: Stack {
                webkit: tauri::webview_version().unwrap_or_else(|_| "unknown".into()),
                gpu: gpu_driver(),
            },
        }
    }
}

// exec replaces the environment before GTK initialization without mutating
// process-global variables. Only the second invocation attaches the callbacks.
pub(crate) fn launch() -> io::Result<Option<Monitor>> {
    let command = || -> io::Result<Command> {
        let mut command = Command::new(env::current_exe()?);
        command.args(env::args_os().skip(1));
        Ok(command)
    };
    let mut command = match select(|key| env::var_os(key)) {
        Launch::Inherit => return Ok(None),
        Launch::Monitor(status) => {
            return Ok(Some(Monitor {
                probe: Probe::current(),
                status,
            }));
        }
        Launch::Explicit(mode) => configure(command()?, mode, "1"),
        Launch::Auto => Probe::current().automatic(command()?),
    };
    Err(command.exec())
}

pub(crate) struct Monitor {
    probe: Probe,
    status: Status,
}

impl Monitor {
    pub(crate) fn attach(self, window: &tauri::WebviewWindow) -> tauri::Result<()> {
        let main = window.clone();
        window.with_webview(move |platform| {
            let view = platform.inner();
            let on_crash = self.probe.clone();
            view.connect_web_process_terminated(move |_, reason| {
                if reason != WebProcessTerminationReason::TerminatedByApi
                    && let Err(err) = on_crash.transition(Event::Crash)
                {
                    eprintln!("Cannot record WebKit crash: {err}");
                }
            });
            if self.status != Status::Trying {
                return;
            }
            let pending = Arc::new(AtomicBool::new(true));
            view.connect_load_changed(move |view, event| {
                if event == LoadEvent::Finished
                    && view.uri().as_deref() == Some(crate::local_daemon_url())
                    && pending.load(Ordering::Relaxed)
                {
                    check_console(main.clone(), self.probe.clone(), Arc::clone(&pending));
                }
            });
        })
    }
}

fn check_console(window: tauri::WebviewWindow, probe: Probe, pending: Arc<AtomicBool>) {
    // Check the actual document's age too: a reload can supersede this timer.
    glib::timeout_add_local_once(Duration::from_secs(10), move || {
        let script = format!(
            r#"(() => {{
            const root = document.getElementById('root');
            return location.origin + '/' === {:?} && performance.now() >= 10000
                && document.readyState === 'complete' && !!root?.childElementCount
                && root.offsetWidth > 0 && root.offsetHeight > 0;
        }})()"#,
            crate::local_daemon_url()
        );
        let _ = window.eval_with_callback(script, move |result| {
            if result == "true" && pending.swap(false, Ordering::Relaxed) {
                let probe = probe.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(err) = probe.transition(Event::Healthy) {
                        eprintln!("Cannot confirm WebKit startup: {err}");
                    }
                });
            }
        });
    });
}
