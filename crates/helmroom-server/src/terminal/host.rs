//! Blocking PTY handles stay on dedicated threads, including ConPTY close.
//! The lifecycle thread owns the child independently of the writer queue.
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use std::{
    env,
    io::{Read, Write},
    thread,
};

use super::{
    Arc, Duration, Instant, PathBuf, Result, Session, Size, TerminalManager, Weak, mpsc,
    unavailable,
};

#[cfg(unix)]
pub(super) fn shell() -> Option<PathBuf> {
    use nix::unistd::{AccessFlags, access};
    env::var_os("SHELL")
        .map(PathBuf::from)
        .into_iter()
        .chain(["/bin/zsh", "/bin/bash", "/bin/sh"].map(PathBuf::from))
        .find(|path| {
            path.is_absolute() && path.is_file() && access(path, AccessFlags::X_OK).is_ok()
        })
}

#[cfg(windows)]
pub(super) fn shell() -> Option<PathBuf> {
    let system = PathBuf::from(env::var_os("SystemRoot")?).join("System32");
    let pwsh = env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("pwsh.exe"))
            .find(|p| p.is_file())
    });
    pwsh.into_iter()
        .chain([
            system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            system.join("cmd.exe"),
        ])
        .find(|p| p.is_absolute() && p.is_file())
}

fn command(s: &Session, #[cfg(windows)] helper: &std::path::Path) -> CommandBuilder {
    #[cfg(unix)]
    let mut cmd = {
        // portable-pty may substitute HOME if cwd disappeared. Verify the
        // actual directory before exec. Neither path is shell source.
        let mut c = CommandBuilder::new("/bin/sh");
        c.args([
            "-c",
            r#"test . -ef "$1" || exit 126; exec "$2" -i"#,
            "helmroom-pty",
        ]);
        c.arg(&s.cwd);
        c.arg(&s.shell);
        c.cwd(&s.cwd);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = CommandBuilder::new(helper);
        c.arg("--internal-pty-child");
        c.arg(&s.cwd);
        c.cwd(helper.parent().unwrap_or(helper));
        c
    };
    cmd.env_clear();
    for key in [
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "LC_TIME",
        "LC_NUMERIC",
        "LC_COLLATE",
        "LC_MONETARY",
        "TZ",
        "TMPDIR",
        #[cfg(windows)]
        "SystemRoot",
        #[cfg(windows)]
        "USERPROFILE",
        #[cfg(windows)]
        "APPDATA",
        #[cfg(windows)]
        "LOCALAPPDATA",
        #[cfg(windows)]
        "TEMP",
        #[cfg(windows)]
        "TMP",
        #[cfg(windows)]
        "PATHEXT",
        #[cfg(windows)]
        "COMSPEC",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if let Some(paths) = env::var_os("PATH")
        && let Ok(safe) = env::join_paths(env::split_paths(&paths).filter(|p| p.is_absolute()))
    {
        cmd.env("PATH", safe);
    }
    #[cfg(unix)]
    cmd.env("SHELL", &s.shell);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd
}

#[cfg(windows)]
pub async fn run_pty_child() -> std::process::ExitCode {
    // Only the daemon writes the initial carriage return. The helper starts
    // in the daemon's directory and waits for successful job assignment.
    let Some(cwd) = env::args_os().nth(2).map(PathBuf::from) else {
        return std::process::ExitCode::FAILURE;
    };
    let Some(exe) = shell() else {
        return std::process::ExitCode::FAILURE;
    };
    let mut line = String::new();
    if !matches!(std::io::stdin().read_line(&mut line), Ok(1..))
        || !matches!(line.trim(), "" | "\x1b[1;1R")
        || cwd.canonicalize().ok().as_ref() != Some(&cwd)
    {
        return std::process::ExitCode::FAILURE;
    }
    let flag = if exe.ends_with("cmd.exe") {
        "/D"
    } else {
        "-NoLogo"
    };
    let Ok(mut shell) = tokio::process::Command::new(exe)
        .arg(flag)
        .current_dir(cwd)
        .spawn()
    else {
        return std::process::ExitCode::FAILURE;
    };
    // Ctrl+C is for the foreground program, not the waiting helper.
    loop {
        tokio::select! {
            status=shell.wait()=>return status.ok().and_then(|s|s.code()).and_then(|n|u8::try_from(n).ok()).map_or(std::process::ExitCode::FAILURE,std::process::ExitCode::from),
            signal=tokio::signal::ctrl_c()=>if signal.is_err(){return std::process::ExitCode::FAILURE},
        }
    }
}

impl From<Size> for PtySize {
    fn from(size: Size) -> Self {
        Self {
            cols: size.cols,
            rows: size.rows,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

struct Process {
    child: Box<dyn Child + Send + Sync>,
    #[cfg(windows)]
    job: Option<win32job::Job>,
    #[cfg(unix)]
    sid: nix::unistd::Pid,
    done: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.done {
            #[cfg(windows)]
            drop(self.job.take());
            #[cfg(unix)]
            signal_session(self.sid, nix::sys::signal::Signal::SIGKILL, None);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) fn start(session: &Arc<Session>, manager: Weak<TerminalManager>) -> Result<()> {
    #[cfg(windows)]
    let helper = manager
        .upgrade()
        .and_then(|m| m.helper.get().cloned())
        .ok_or_else(unavailable)?;
    let cmd = command(
        session,
        #[cfg(windows)]
        &helper,
    );
    let size = session.data.lock().size;
    let pair = native_pty_system()
        .openpty(size.into())
        .map_err(|_| unavailable())?;
    let master = pair.master;
    let reader = master.try_clone_reader().map_err(|_| unavailable())?;
    let mut writer = master.take_writer().map_err(|_| unavailable())?;
    let child = pair.slave.spawn_command(cmd).map_err(|_| unavailable())?;
    drop(pair.slave);
    let mut process = Process {
        #[cfg(unix)]
        sid: nix::unistd::Pid::from_raw(
            child
                .process_id()
                .and_then(|p| i32::try_from(p).ok())
                .unwrap_or_default(),
        ),
        #[cfg(windows)]
        job: None,
        child,
        done: false,
    };
    #[cfg(unix)]
    if process.sid.as_raw() <= 1 {
        return Err(unavailable());
    }
    #[cfg(windows)]
    {
        let mut limits = win32job::ExtendedLimitInfo::default();
        limits.limit_kill_on_job_close();
        let job = win32job::Job::create_with_limit_info(&limits).map_err(|_| unavailable())?;
        let handle = process.child.as_raw_handle().ok_or_else(unavailable)?;
        job.assign_process(handle as isize)
            .map_err(|_| unavailable())?;
        process.job = Some(job);
        // portable-pty requests inherited cursor position. Answer ConPTY's
        // initial DSR here even if the UI has not attached to this tab.
        writer
            .write_all(b"\x1b[1;1R\r")
            .map_err(|_| unavailable())?;
    }
    let (tx, rx) = mpsc::sync_channel::<(u64, Vec<u8>)>(16);
    let read_session = Arc::clone(session);
    let reader = thread::Builder::new()
        .name("pty-read".into())
        .spawn(move || read_output(&read_session, reader))
        .map_err(|_| unavailable())?;
    let write_session = Arc::clone(session);
    let writer = thread::Builder::new()
        .name("pty-write".into())
        .spawn(move || {
            for (serial, buf) in rx {
                {
                    let d = write_session.data.lock();
                    if d.closing.is_some() {
                        break;
                    }
                    if !d.attached(serial) {
                        continue;
                    }
                }
                if writer.write_all(&buf).is_err() {
                    break;
                }
            }
        })
        .map_err(|_| unavailable())?;
    {
        let mut d = session.data.lock();
        if d.closing.is_some() {
            return Err(unavailable());
        }
        d.input = Some(tx);
    }
    let s = Arc::clone(session);
    let runtime = tokio::runtime::Handle::current();
    thread::Builder::new()
        .name("pty-owner".into())
        .spawn(move || {
            let status = process.monitor(&s, master.as_ref());
            s.data.lock().input = None;
            // Close ConPTY while the independent pipe reader is still draining.
            drop(process);
            drop(master);
            let until = Instant::now() + Duration::from_millis(400);
            for thread in [reader, writer] {
                while !thread.is_finished() && Instant::now() < until {
                    thread::sleep(Duration::from_millis(5));
                }
                if thread.is_finished() {
                    let _ = thread.join();
                }
            }
            if let Some(m) = manager.upgrade() {
                let signal = status.as_ref().and_then(ExitStatus::signal);
                let code = status
                    .as_ref()
                    .filter(|_| signal.is_none())
                    .and_then(|v| i32::try_from(v.exit_code()).ok());
                m.finished(&s, code, signal);
                runtime.spawn(async move {
                    tokio::time::sleep(super::EXIT_TTL).await;
                    if let Some(m) = manager.upgrade() {
                        m.registry.lock().prune();
                    }
                });
            }
        })
        .map_err(|_| {
            session.data.lock().input = None;
            unavailable()
        })?;
    Ok(())
}

fn read_output(s: &Session, mut reader: Box<dyn Read + Send>) {
    let mut buf = [0; 16 * 1024];
    let mut budget = Instant::now();
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        {
            let mut d = s.data.lock();
            if d.exited.is_some() {
                break;
            }
            if !d.discard {
                d.ring.append(&buf[..n]);
                d.activity = Instant::now();
                s.changed.send_replace(());
            }
        }
        // 2 MiB/s sustained, 256 KiB burst. Throttle the producer in the kernel.
        budget = budget.max(Instant::now()) + Duration::from_secs_f64(n as f64 / 2_097_152.0);
        let pause = budget
            .saturating_duration_since(Instant::now())
            .saturating_sub(Duration::from_millis(125));
        if !pause.is_zero() {
            thread::sleep(pause);
        }
    }
}

impl Process {
    fn monitor(&mut self, s: &Session, master: &dyn MasterPty) -> Option<ExitStatus> {
        loop {
            let (closing, resize) = {
                let mut d = s.data.lock();
                if d.idle(Instant::now()) {
                    d.close("killed");
                }
                (d.closing.is_some(), d.resize.take())
            };
            if closing {
                break;
            }
            if let Some((serial, size)) = resize
                && s.data.lock().attached(serial)
                && master.resize(size.into()).is_ok()
            {
                let mut d = s.data.lock();
                d.size = size;
                d.resized += 1;
                s.changed.send_replace(());
            }
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.done = true;
                    #[cfg(unix)]
                    self.stop_groups(master);
                    return Some(status);
                }
                Err(_) => break,
                Ok(None) => thread::sleep(Duration::from_millis(25)),
            }
        }
        #[cfg(unix)]
        self.stop_groups(master);
        #[cfg(windows)]
        drop(self.job.take());
        let status = self.child.wait().ok();
        self.done = status.is_some();
        status
    }

    #[cfg(unix)]
    fn stop_groups(&self, master: &dyn MasterPty) {
        use nix::sys::signal::Signal::*;
        let start = Instant::now();
        for (ms, signal) in [(0, SIGHUP), (350, SIGTERM), (1200, SIGKILL)] {
            thread::sleep(Duration::from_millis(ms).saturating_sub(start.elapsed()));
            if !signal_session(self.sid, signal, master.process_group_leader()) {
                break;
            }
        }
    }
}

// Interactive shells put foreground, stopped and background jobs in distinct
// groups. Verify each representative still belongs to this PTY's session.
#[cfg(unix)]
fn signal_session(
    sid: nix::unistd::Pid,
    signal: nix::sys::signal::Signal,
    foreground: Option<i32>,
) -> bool {
    use nix::{
        sys::signal::killpg,
        unistd::{Pid, getpgid, getsid},
    };
    if sid.as_raw() <= 1 || getsid(None) == Ok(sid) {
        return false;
    }
    #[cfg(target_os = "linux")]
    let pids = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|item| item.ok()?.file_name().to_str()?.parse::<i32>().ok());
    #[cfg(not(target_os = "linux"))]
    let pids = std::process::Command::new("/bin/ps")
        .env_clear()
        .args(["-axo", "pid="])
        .output()
        .ok()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .filter_map(|s| s.parse::<i32>().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter();
    let mut groups = std::collections::HashSet::new();
    for raw in foreground.into_iter().chain(pids).chain([sid.as_raw()]) {
        let pid = Pid::from_raw(raw);
        if raw > 1
            && getsid(Some(pid)) == Ok(sid)
            && let Ok(group) = getpgid(Some(pid))
            && group.as_raw() > 1
            && groups.insert(group)
            && getsid(Some(pid)) == Ok(sid)
        {
            let _ = killpg(group, signal);
        }
    }
    !groups.is_empty()
}
