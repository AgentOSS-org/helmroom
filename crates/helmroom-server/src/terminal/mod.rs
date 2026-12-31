//! Private, ephemeral operator shells. The registry never holds terminal bytes
//! while doing I/O. Lock order is registry, then one session.
mod host;
#[cfg(windows)]
pub use host::run_pty_child;
pub(crate) mod protocol;
mod ring;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use helmroom_core::{
    auth::Principal,
    clock::{Clock, SystemClock},
    error::{CaptainError, ErrorCode},
    types::{MissionId, MissionStatus},
};
use helmroom_store::{CaptainStore, random_hex};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use uuid::Uuid;

const MISSION_LIMIT: usize = 4;
const DAEMON_LIMIT: usize = 12;
const EXIT_HISTORY: usize = 4;
const EXIT_TTL: Duration = Duration::from_secs(600);
const IDLE: Duration = Duration::from_secs(8 * 3600);
const DETACHED: Duration = Duration::from_secs(24 * 3600);
const TICKET_TTL: Duration = Duration::from_secs(10);
pub(crate) const PROTOCOL: &str = "helmroom.pty.v1";

type Result<T> = std::result::Result<T, CaptainError>;

pub(crate) fn error(code: ErrorCode) -> CaptainError {
    let message = match code {
        ErrorCode::Forbidden => "Local operator console required.",
        ErrorCode::Unauthorized => "Operator session required.",
        ErrorCode::NotFound => "Terminal or mission not found.",
        ErrorCode::Conflict => "Terminal busy, changed or conflicting request.",
        ErrorCode::ProviderUnavailable => "Host shell or directory unavailable.",
        ErrorCode::RateLimited => "Terminal limit reached.",
        ErrorCode::Overloaded => "Terminal service unavailable.",
        _ => "Invalid terminal request.",
    };
    CaptainError::new(
        code,
        message,
        "Refresh the local console and check the terminal request.",
    )
}

fn conflict() -> CaptainError {
    error(ErrorCode::Conflict)
}
fn missing() -> CaptainError {
    error(ErrorCode::NotFound)
}
fn unavailable() -> CaptainError {
    error(ErrorCode::ProviderUnavailable)
}
fn limited() -> CaptainError {
    error(ErrorCode::RateLimited)
}
pub(crate) fn invalid() -> CaptainError {
    error(ErrorCode::InvalidInput)
}

#[derive(Clone)]
pub(crate) struct Access {
    pub principal: Principal,
    pub owner: String,
    pub session: Option<String>,
    pub origin: String,
    pub expires: Option<Instant>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Root {
    Shared,
    Repo,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub(crate) struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    pub fn check(self) -> Result<Self> {
        if !(20..=400).contains(&self.cols) || !(4..=160).contains(&self.rows) {
            return Err(invalid());
        }
        Ok(self)
    }
}

pub(crate) struct Roots {
    shared: Option<PathBuf>,
    repo: Option<PathBuf>,
}

impl Roots {
    pub fn load(store: &CaptainStore, principal: &Principal, id: &MissionId) -> Result<Self> {
        let mission = store.get_mission(principal, id)?;
        if mission.status == MissionStatus::Archived {
            return Err(missing());
        }
        let shared = store.shared_workspace_dir(id);
        let repo = Path::new(&mission.repo_path);
        let directory = |path: &Path| {
            if path.symlink_metadata().ok()?.file_type().is_symlink() {
                return None;
            }
            let real = path.canonicalize().ok()?;
            (real.is_dir() && real.to_str().is_some()).then_some(real)
        };
        let shared = shared
            .parent()
            .filter(|base| !base.is_symlink())
            .and_then(|_| directory(&shared));
        Ok(Self {
            shared,
            repo: repo.is_absolute().then(|| directory(repo)).flatten(),
        })
    }
    fn resolve(self, root: Root) -> Result<PathBuf> {
        match root {
            Root::Shared => self.shared,
            Root::Repo => self.repo,
        }
        .ok_or_else(unavailable)
    }
}

pub(crate) struct Launch {
    pub key: Uuid,
    pub body: [u8; 32],
    pub restart: Option<String>,
    pub target: Option<(MissionId, Root)>,
    pub size: Size,
}

type Action = (String, Option<String>, Uuid);
struct Receipt {
    body: [u8; 32],
    response: Value,
    at: Instant,
}

struct Ticket {
    id: String,
    generation: String,
    mission: MissionId,
    owner: String,
    session: Option<String>,
    origin: String,
    resume: Option<u64>,
    deadline: Instant,
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<String, Arc<Session>>,
    receipts: HashMap<Action, Receipt>,
    tickets: HashMap<[u8; 32], Ticket>,
    stopping: bool,
}

#[derive(Default)]
pub struct TerminalManager {
    registry: Mutex<Registry>,
    // Serialize only the short OS launch/receipt transaction. Dropping the
    // HTTP future cannot strand a child between spawn and registration.
    launch: Arc<tokio::sync::Mutex<()>>,
    #[cfg(windows)]
    pub helper: std::sync::OnceLock<PathBuf>,
}

impl std::fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalManager").finish_non_exhaustive()
    }
}

struct Session {
    id: String,
    generation: String,
    mission: MissionId,
    owner: String,
    root: Root,
    cwd: PathBuf,
    shell: PathBuf,
    created: String,
    data: Mutex<Data>,
    changed: watch::Sender<()>,
}

struct Data {
    ring: ring::Ring,
    size: Size,
    input: Option<mpsc::SyncSender<(u64, Vec<u8>)>>,
    resize: Option<(u64, Size)>,
    resized: u64,
    lease: Option<(u64, Option<String>)>,
    serial: u64,
    detached: Instant,
    activity: Instant,
    closing: Option<&'static str>,
    exited: Option<(Instant, Value)>,
    discard: bool,
    issued: Vec<Instant>,
}

impl Data {
    fn new(size: Size, now: Instant) -> Self {
        Self {
            ring: ring::Ring::default(),
            size,
            input: None,
            resize: None,
            resized: 0,
            lease: None,
            serial: 0,
            detached: now,
            activity: now,
            closing: None,
            exited: None,
            discard: false,
            issued: Vec::new(),
        }
    }

    fn deadline(&self) -> Instant {
        if let Some((at, _)) = &self.exited {
            return *at + EXIT_TTL;
        }
        (self.detached + DETACHED).min(self.detached.max(self.activity) + IDLE)
    }
    fn idle(&self, now: Instant) -> bool {
        self.lease.is_none() && now >= self.deadline()
    }

    fn attached(&self, serial: u64) -> bool {
        matches!(self.lease,Some((current,_)) if current==serial)
    }
    fn detach(&mut self) {
        self.lease = None;
        self.resize = None;
        self.detached = Instant::now();
    }
    fn close(&mut self, reason: &'static str) {
        self.closing.get_or_insert(reason);
        self.input = None;
        self.resize = None;
    }
}

impl Session {
    fn describe(&self) -> Value {
        let d = self.data.lock();
        let state = if d.exited.is_some() {
            "exited"
        } else if d.closing.is_some() {
            "closing"
        } else if d.input.is_some() {
            "running"
        } else {
            "starting"
        };
        let reap = if d.lease.is_some() && d.exited.is_none() {
            None
        } else {
            let seconds = d
                .deadline()
                .saturating_duration_since(Instant::now())
                .as_secs();
            SystemClock
                .now()
                .checked_add_secs(i64::try_from(seconds).unwrap_or_default())
                .map(|t| t.to_rfc3339())
        };
        json!({"id":self.id,"generation":self.generation,"mission_id":self.mission,
               "target":{"kind":"host","root":self.root},"initial_cwd":self.cwd,
               "shell":self.shell.file_stem().and_then(|v|v.to_str()),"state":state,"cols":d.size.cols,"rows":d.size.rows,
               "attached":d.lease.is_some(),"created_at":self.created,"reap_at":reap,
               "first":d.ring.first.to_string(),"next":d.ring.next.to_string(),
               "exit":d.exited.as_ref().map(|(_,exit)|exit)})
    }
    fn dispose(&self) {
        let mut d = self.data.lock();
        d.discard = true;
        d.detach();
        d.ring = ring::Ring::default();
        self.changed.send_replace(());
    }
}

impl Registry {
    fn owned(&self, id: &str, access: &Access) -> Result<Arc<Session>> {
        self.sessions
            .get(id)
            .filter(|s| s.owner == access.owner && !s.data.lock().discard)
            .cloned()
            .ok_or_else(missing)
    }
    fn prune(&mut self) {
        self.receipts
            .retain(|_, r| r.at.elapsed() < Duration::from_secs(60));
        self.tickets.retain(|_, t| t.deadline > Instant::now());
        let mut exited = Vec::new();
        for (id, s) in &self.sessions {
            let d = s.data.lock();
            if let Some((at, _)) = &d.exited {
                exited.push((*at, id.clone(), d.discard));
            }
        }
        exited.sort_by_key(|e| e.0);
        let excess = exited.len().saturating_sub(EXIT_HISTORY);
        for (i, (at, id, discard)) in exited.into_iter().enumerate() {
            if (discard || i < excess || at.elapsed() >= EXIT_TTL)
                && let Some(s) = self.sessions.remove(&id)
            {
                s.dispose();
                self.tickets.retain(|_, t| t.id != id);
            }
        }
    }
}

impl TerminalManager {
    pub(crate) fn list(&self, access: &Access, mission: &MissionId, roots: &Roots) -> Value {
        let mut r = self.registry.lock();
        r.prune();
        let mut sessions: Vec<_> = r
            .sessions
            .values()
            .filter(|s| s.owner == access.owner && s.mission == *mission && !s.data.lock().discard)
            .collect();
        sessions.sort_by_key(|s| (&s.created, &s.id));
        let items: Vec<_> = sessions.iter().map(|s| s.describe()).collect();
        json!({"enabled":true,"terminals":items,"limits":{"mission":MISSION_LIMIT,"daemon":DAEMON_LIMIT},
          "roots":{"shared":{"available":roots.shared.is_some(),"path":roots.shared},
                   "repo":{"available":roots.repo.is_some(),"path":roots.repo}}})
    }

    pub(crate) async fn start(
        self: &Arc<Self>,
        store: Arc<CaptainStore>,
        access: Access,
        request: Launch,
    ) -> Result<Value> {
        let guard = Arc::clone(&self.launch).lock_owned().await;
        let manager = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            manager.launch_sync(&store, &access, request)
        })
        .await
        .map_err(|_| unavailable())?
    }

    fn launch_sync(
        self: &Arc<Self>,
        store: &CaptainStore,
        access: &Access,
        request: Launch,
    ) -> Result<Value> {
        // A slow HTTP body or a queued launch can outlive a login.
        let current =
            crate::terminal_api::authenticate(store, access.session.clone(), String::new())?;
        if current.owner != access.owner {
            return Err(error(ErrorCode::Unauthorized));
        }
        let key = (access.owner.clone(), request.restart, request.key);
        let old = {
            let mut r = self.registry.lock();
            r.prune();
            if r.stopping {
                return Err(error(ErrorCode::Overloaded));
            }
            if let Some(receipt) = r.receipts.get(&key) {
                if receipt.body != request.body {
                    return Err(conflict());
                }
                return Ok(receipt.response.clone());
            }
            if r.receipts.len() >= 256 {
                return Err(limited());
            }
            key.1.as_ref().map(|id| r.owned(id, access)).transpose()?
        };
        let (mission, root) = if let Some(s) = &old {
            if s.data.lock().exited.is_none() {
                return Err(conflict());
            }
            (s.mission.clone(), s.root)
        } else {
            request.target.ok_or_else(invalid)?
        };
        let cwd = Roots::load(store, &access.principal, &mission)?.resolve(root)?;
        if old.as_ref().is_some_and(|s| s.cwd != cwd) {
            return Err(conflict());
        }
        let now = Instant::now();
        let session = Arc::new(Session {
            id: match &key.1 {
                Some(id) => id.clone(),
                None => format!("t_{}", random_hex(16)?),
            },
            generation: format!("g_{}", random_hex(16)?),
            mission,
            root,
            cwd,
            owner: access.owner.clone(),
            shell: host::shell().ok_or_else(unavailable)?,
            created: SystemClock.now().to_rfc3339(),
            data: Mutex::new(Data::new(request.size.check()?, now)),
            changed: watch::channel(()).0,
        });
        {
            let mut r = self.registry.lock();
            if r.stopping {
                return Err(error(ErrorCode::Overloaded));
            }
            if let Some(s) = &old
                && !Arc::ptr_eq(&r.owned(&s.id, access)?, s)
            {
                return Err(conflict());
            }
            let active = r
                .sessions
                .values()
                .filter(|s| s.data.lock().exited.is_none());
            if active.clone().count() >= DAEMON_LIMIT
                || active.filter(|s| s.mission == session.mission).count() >= MISSION_LIMIT
            {
                return Err(limited());
            }
            r.tickets.retain(|_, t| t.id != session.id);
            r.sessions.insert(session.id.clone(), Arc::clone(&session));
        }
        // Recheck after registration so concurrent archive/delete either
        // closes this reservation or is observed before spawn.
        let launched = Roots::load(store, &access.principal, &session.mission)
            .and_then(|roots| roots.resolve(root))
            .and_then(|path| {
                if access.session.is_none()
                    && store
                        .has_any_operator(&access.principal.workspace_id)
                        .map_err(|_| error(ErrorCode::Overloaded))?
                {
                    return Err(error(ErrorCode::Unauthorized));
                }
                if path != session.cwd || session.data.lock().closing.is_some() {
                    return Err(conflict());
                }
                host::start(&session, Arc::downgrade(self))
            });
        let mut r = self.registry.lock();
        if let Err(err) = launched {
            r.sessions.remove(&session.id);
            // A failed restart must not erase an operator's exited transcript.
            if !session.data.lock().discard
                && !r.stopping
                && let Some(previous) = old
            {
                r.sessions.insert(previous.id.clone(), previous);
                r.prune();
            }
            session.dispose();
            return Err(err);
        }
        if let Some(previous) = old {
            previous.dispose();
        }
        if session.data.lock().discard {
            return Err(missing());
        }
        let response = json!({"terminal":session.describe()});
        r.receipts.insert(
            key,
            Receipt {
                body: request.body,
                response: response.clone(),
                at: Instant::now(),
            },
        );
        Ok(response)
    }

    pub(crate) fn delete(&self, access: &Access, id: &str) -> Result<bool> {
        let mut r = self.registry.lock();
        let s = r.owned(id, access)?;
        r.tickets.retain(|_, t| t.id != id);
        let mut d = s.data.lock();
        if d.exited.is_some() {
            drop(d);
            s.dispose();
            r.sessions.remove(id);
            return Ok(true);
        }
        d.close("killed");
        Ok(false)
    }

    pub(crate) fn ticket(
        &self,
        access: &Access,
        id: &str,
        generation: &str,
        resume: Option<u64>,
    ) -> Result<Value> {
        let mut raw = [0; 32];
        getrandom::fill(&mut raw).map_err(|_| unavailable())?;
        let ticket = URL_SAFE_NO_PAD.encode(raw);
        let mut r = self.registry.lock();
        r.prune();
        let s = r.owned(id, access)?;
        let mut d = s.data.lock();
        if r.stopping
            || s.generation != generation
            || d.lease.is_some()
            || (d.exited.is_none() && d.input.is_none())
        {
            return Err(conflict());
        }
        if resume.is_some_and(|n| n > d.ring.next) {
            return Err(invalid());
        }
        d.issued.retain(|at| at.elapsed() < Duration::from_secs(60));
        if d.issued.len() >= 12 {
            return Err(limited());
        }
        r.tickets
            .retain(|_, t| t.id != id || t.session != access.session);
        if r.tickets.len() >= 32 {
            return Err(limited());
        }
        d.issued.push(Instant::now());
        r.tickets.insert(
            Sha256::digest(ticket.as_bytes()).into(),
            Ticket {
                id: id.to_owned(),
                generation: generation.to_owned(),
                mission: s.mission.clone(),
                session: access.session.clone(),
                owner: access.owner.clone(),
                origin: access.origin.clone(),
                resume,
                deadline: Instant::now() + TICKET_TTL,
            },
        );
        Ok(json!({"ticket":ticket,"protocol":PROTOCOL,"expires_in_ms":TICKET_TTL.as_millis()}))
    }

    pub(crate) fn attach(&self, access: &Access, id: &str, ticket: &str) -> Result<Lease> {
        let mut r = self.registry.lock();
        let s = r.owned(id, access)?;
        let digest: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        let t = r
            .tickets
            .get(&digest)
            .filter(|t| {
                !r.stopping
                    && t.id == id
                    && t.generation == s.generation
                    && t.mission == s.mission
                    && t.owner == access.owner
                    && t.session == access.session
                    && t.origin == access.origin
                    && t.deadline > Instant::now()
            })
            .ok_or_else(|| error(ErrorCode::Forbidden))?;
        let resume = t.resume;
        r.tickets.remove(&digest);
        let mut d = s.data.lock();
        if d.lease.is_some() || (d.input.is_none() && d.exited.is_none()) {
            return Err(conflict());
        }
        d.serial += 1;
        let serial = d.serial;
        d.lease = Some((serial, access.session.clone()));
        drop(d);
        Ok(Lease {
            session: s,
            serial,
            resume,
        })
    }

    pub(crate) fn revoke(&self, digest: &str) {
        let mut r = self.registry.lock();
        r.tickets
            .retain(|_, t| t.session.as_deref() != Some(digest));
        for s in r.sessions.values() {
            let mut d = s.data.lock();
            if matches!(&d.lease,Some((_,Some(hash))) if hash==digest) {
                d.detach();
                s.changed.send_replace(());
            }
        }
    }

    pub(crate) fn bootstrapped(&self) {
        let mut r = self.registry.lock();
        r.tickets.retain(|_, t| t.session.is_some());
        r.receipts.retain(|(owner, _, _), _| owner != "local");
        for s in r.sessions.values().filter(|s| s.owner == "local") {
            s.data.lock().close("killed");
            s.dispose();
        }
        r.prune();
    }

    pub fn begin_shutdown(&self) {
        let mut r = self.registry.lock();
        r.stopping = true;
        r.tickets.clear();
        for s in r.sessions.values() {
            s.data.lock().close("shutdown");
        }
    }

    pub async fn shutdown(&self) {
        self.begin_shutdown();
        self.drain(None).await;
    }

    pub(crate) async fn stop_mission(&self, mission: &MissionId) {
        {
            let mut r = self.registry.lock();
            r.tickets.retain(|_, t| t.mission != *mission);
            r.receipts.retain(|_, receipt| {
                receipt.response["terminal"]["mission_id"] != mission.as_str()
            });
            for s in r.sessions.values().filter(|s| s.mission == *mission) {
                s.data.lock().close("killed");
                s.dispose();
            }
            r.prune();
        }
        self.drain(Some(mission)).await;
    }

    async fn drain(&self, mission: Option<&MissionId>) {
        if tokio::time::timeout(Duration::from_millis(2600), async {
            while self
                .registry
                .lock()
                .sessions
                .values()
                .any(|s| mission.is_none_or(|m| s.mission == *m) && s.data.lock().exited.is_none())
            {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .is_err()
        {
            tracing::warn!("Terminal cleanup exceeded its drain deadline");
        }
    }

    fn finished(&self, s: &Session, code: Option<i32>, signal: Option<&str>) {
        let mut r = self.registry.lock();
        {
            let mut d = s.data.lock();
            d.input = None;
            let reason = d.closing.unwrap_or("process");
            d.exited = Some((
                Instant::now(),
                json!({"code":code,"signal":signal,"reason":reason}),
            ));
        }
        r.prune();
        s.changed.send_replace(());
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.begin_shutdown();
    }
}

pub(crate) struct Lease {
    session: Arc<Session>,
    serial: u64,
    resume: Option<u64>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut d = self.session.data.lock();
        if d.attached(self.serial) {
            d.detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_reap_deadlines_exclude_attached_tabs() {
        let now = Instant::now();
        let mut d = Data::new(Size { cols: 80, rows: 25 }, now);
        assert!(!d.idle(now + IDLE - Duration::from_secs(1)));
        assert!(d.idle(now + IDLE));
        d.activity = now + DETACHED - Duration::from_secs(1);
        assert_eq!(d.deadline(), now + DETACHED);
        d.lease = Some((1, None));
        assert!(!d.idle(now + DETACHED));
    }

    #[test]
    fn retain_only_four_exited_rings_then_expire() -> Result<()> {
        let mut registry = Registry::default();
        let now = Instant::now();
        for n in 0..5 {
            let id = format!("t_{n}");
            let mut data = Data::new(Size { cols: 80, rows: 25 }, now);
            data.exited = Some((now - Duration::from_secs(5 - n), Value::Null));
            registry.sessions.insert(
                id.clone(),
                Arc::new(Session {
                    id,
                    generation: "generation".into(),
                    mission: MissionId::parse("m-12345678")?,
                    owner: "local".into(),
                    root: Root::Shared,
                    cwd: PathBuf::new(),
                    shell: PathBuf::new(),
                    created: String::new(),
                    data: Mutex::new(data),
                    changed: watch::channel(()).0,
                }),
            );
        }
        registry.prune();
        assert_eq!(registry.sessions.len(), 4);
        assert!(!registry.sessions.contains_key("t_0"));
        for s in registry.sessions.values() {
            s.data.lock().exited = Some((now - EXIT_TTL, Value::Null));
        }
        registry.prune();
        assert!(registry.sessions.is_empty());
        Ok(())
    }
}
