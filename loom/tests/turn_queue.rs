// why: stands for `AgentInbox`, `InboxDrainerGuard`, `upsert_inbox_item`, `pop_coalesced_batch`, `merge_crew_report`, the stop count, the two inbox drainers, `queue_captain_crew_report`, `fold_pending_crew_reports_into_inbox`, `cancel_captain_turn` and `compose_coalesced_batch` in `crates/helmroom-server/src/supervisor.rs`

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Mutex as Notes;
use std::sync::atomic::{AtomicUsize as Count, Ordering::SeqCst};

use helmroom_loom_models::{fails_with, lines_with, switches};
use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread::{self, JoinHandle};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Human,
    AdminInterject,
    PeerMessage,
    CrewReport,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Report {
    ExplicitMessage,
    TurnCompleted,
    Failed,
}

// why: `Internal` behaves like `Human` in every line this model stands for
#[derive(Clone, Copy, PartialEq, Debug)]
enum Dest {
    Human,
    Agent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    StopAll,
    DeliverQueued,
    DeliverHumanOnly,
    ClearAutoBacklog,
}

// why: `id` stands for the text of a message, so a report that replaces an older one takes over its place under a new id
#[derive(Clone, Copy, PartialEq, Debug)]
struct Item {
    id: u8,
    kind: Kind,
    dest: Dest,
    dedupe_key: Option<u8>,
    report: Option<Report>,
}

const fn human(id: u8) -> Item {
    Item {
        id,
        kind: Kind::Human,
        dest: Dest::Human,
        dedupe_key: None,
        report: None,
    }
}

const fn admin(id: u8) -> Item {
    Item {
        kind: Kind::AdminInterject,
        ..human(id)
    }
}

const fn peer(id: u8) -> Item {
    Item {
        kind: Kind::PeerMessage,
        ..human(id)
    }
}

const fn from_agent(id: u8) -> Item {
    Item {
        kind: Kind::PeerMessage,
        dest: Dest::Agent,
        ..human(id)
    }
}

const fn crew(id: u8, worker: u8, report: Report) -> Item {
    Item {
        id,
        kind: Kind::CrewReport,
        dest: Dest::Human,
        dedupe_key: Some(worker),
        report: Some(report),
    }
}

#[derive(Default)]
struct AgentInbox {
    items: Vec<Item>,
    draining: bool,
}

#[derive(Debug, Clone)]
struct Batch {
    items: Vec<Item>,
    allow_silent: bool,
    reply_dest: Dest,
    /// The agent's stop count when this batch left the queue.
    stop_epoch: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Code {
    AsItIs,
    DrainingClearedInASecondStep,
    SilenceDecidedBeforeThePop,
    ReportsRemovedAfterTheFold,
    NoTurnLock,
    StopCountReadAfterThePop,
}

#[derive(Default)]
struct Seen {
    batches: Vec<Batch>,
    replaced: Vec<u8>,
    dropped: Vec<u8>,
    // why: a batch that left the queue and was stopped before its turn began
    stopped: Vec<u8>,
    lost_in_a_panic: Vec<u8>,
    queued_so_far: Vec<u8>,
    // why: for every stop of everything, the stop count after it and what had been queued until then
    stops_of_everything: Vec<(u64, Vec<u8>)>,
}

struct Supervisor {
    agent_inboxes: Mutex<Option<AgentInbox>>,
    stop_epochs: Mutex<u64>,
    pending_crew_reports: Mutex<Option<Vec<Item>>>,
    turn_lock: Mutex<()>,
    // why: a turn takes minutes, so every other thread must get its chance while one runs
    turn_steps: AtomicUsize,
    is_captain: bool,
    code: Code,
    turns_now: Count,
    seen: Notes<Seen>,
    drainers: Notes<Vec<JoinHandle<()>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum CrewReportMerge {
    Drop,
    Append,
    Replace(usize),
}

fn merge_crew_report(waiting: &[(usize, Option<Report>)], new: Option<Report>) -> CrewReportMerge {
    let find = |kind: Report| {
        waiting
            .iter()
            .find(|(_, k)| *k == Some(kind))
            .map(|(idx, _)| CrewReportMerge::Replace(*idx))
    };
    let completed = find(Report::TurnCompleted);
    match new {
        Some(Report::TurnCompleted) if completed.is_none() && !waiting.is_empty() => {
            CrewReportMerge::Drop
        }
        Some(Report::TurnCompleted | Report::ExplicitMessage) => {
            completed.unwrap_or(CrewReportMerge::Append)
        }
        Some(Report::Failed) => find(Report::Failed)
            .or(completed)
            .unwrap_or(CrewReportMerge::Append),
        None => waiting.first().map_or(CrewReportMerge::Append, |(idx, _)| {
            CrewReportMerge::Replace(*idx)
        }),
    }
}

fn compose_coalesced_batch(items: &[Item], is_captain: bool) -> Batch {
    let has = |kind: Kind| items.iter().any(|i| i.kind == kind);
    let has_failures = items
        .iter()
        .any(|i| i.kind == Kind::CrewReport && i.report == Some(Report::Failed));
    let allow_silent = is_captain
        && !has(Kind::Human)
        && !has(Kind::AdminInterject)
        && !has_failures
        && (has(Kind::CrewReport) || has(Kind::PeerMessage));
    let admin_to_agent = items
        .iter()
        .any(|i| i.kind == Kind::AdminInterject && i.dest == Dest::Agent);
    let reply_dest = if admin_to_agent {
        Dest::Agent
    } else if has(Kind::Human) || has(Kind::CrewReport) || is_captain {
        Dest::Human
    } else {
        items.first().map_or(Dest::Human, |i| i.dest)
    };
    Batch {
        items: items.to_vec(),
        allow_silent,
        reply_dest,
        stop_epoch: 0,
    }
}

struct InboxDrainerGuard<'a> {
    sup: &'a Supervisor,
    released: bool,
}

impl Drop for InboxDrainerGuard<'_> {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let mut inboxes = self.sup.agent_inboxes.lock().unwrap();
        if let Some(inbox) = inboxes.as_mut() {
            inbox.draining = false;
            if inbox.items.is_empty() {
                *inboxes = None;
            }
        }
    }
}

impl Supervisor {
    fn new(is_captain: bool, code: Code) -> Self {
        Self {
            agent_inboxes: Mutex::new(None),
            stop_epochs: Mutex::new(0),
            pending_crew_reports: Mutex::new(None),
            turn_lock: Mutex::new(()),
            turn_steps: AtomicUsize::new(0),
            is_captain,
            code,
            turns_now: Count::new(0),
            seen: Notes::default(),
            drainers: Notes::default(),
        }
    }

    fn note(&self, write: impl FnOnce(&mut Seen)) {
        write(&mut self.seen.lock().unwrap());
    }

    fn stop_epoch(&self) -> u64 {
        *self.stop_epochs.lock().unwrap()
    }

    fn bump_stop_epoch(&self) -> u64 {
        let mut epoch = self.stop_epochs.lock().unwrap();
        *epoch += 1;
        *epoch
    }

    fn upsert_inbox_item(&self, item: Item) -> bool {
        let mut inboxes = self.agent_inboxes.lock().unwrap();
        let inbox = inboxes.get_or_insert_with(AgentInbox::default);
        let same_key: Vec<(usize, Option<Report>)> = inbox
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.kind == item.kind && e.dedupe_key == item.dedupe_key && item.dedupe_key.is_some()
            })
            .map(|(idx, e)| (idx, e.report))
            .collect();
        self.note(|seen| seen.queued_so_far.push(item.id));
        match merge_crew_report(&same_key, item.report) {
            CrewReportMerge::Drop => self.note(|seen| seen.replaced.push(item.id)),
            CrewReportMerge::Append => inbox.items.push(item),
            CrewReportMerge::Replace(idx) => {
                let old = std::mem::replace(&mut inbox.items[idx], item).id;
                self.note(|seen| seen.replaced.push(old));
            }
        }
        if inbox.draining {
            false
        } else {
            inbox.draining = true;
            true
        }
    }

    fn pop_coalesced_batch(&self) -> Option<Batch> {
        let (popped, stop_epoch): (Vec<Item>, Option<u64>) = {
            let mut inboxes = self.agent_inboxes.lock().unwrap();
            let inbox = inboxes.as_mut()?;
            if inbox.items.is_empty() {
                if self.code != Code::DrainingClearedInASecondStep {
                    inbox.draining = false;
                    *inboxes = None;
                }
                return None;
            }
            let has_non_agent = inbox.items.iter().any(|i| i.dest != Dest::Agent);
            let items = if has_non_agent {
                let (take, keep) = inbox.items.drain(..).partition(|i| i.dest != Dest::Agent);
                inbox.items = keep;
                take
            } else {
                vec![inbox.items.remove(0)]
            };
            // why: read under the inbox lock, which stops also hold, so a stop counts either before or after this batch
            let in_the_lock = self.code != Code::StopCountReadAfterThePop;
            (items, in_the_lock.then(|| self.stop_epoch()))
        };
        let mut batch = compose_coalesced_batch(&popped, self.is_captain);
        batch.stop_epoch = stop_epoch.unwrap_or_else(|| self.stop_epoch());
        Some(batch)
    }

    fn next_batch(&self) -> Option<Batch> {
        if self.code != Code::SilenceDecidedBeforeThePop {
            return self.pop_coalesced_batch();
        }
        let early = {
            let inboxes = self.agent_inboxes.lock().unwrap();
            let items = inboxes.as_ref().map(|inbox| inbox.items.clone());
            items.map(|items| compose_coalesced_batch(&items, self.is_captain).allow_silent)
        };
        let mut batch = self.pop_coalesced_batch()?;
        batch.allow_silent = early.unwrap_or(batch.allow_silent);
        Some(batch)
    }

    fn run_single_batch(&self, batch: Batch, panics: bool) {
        let ids = || batch.items.iter().map(|i| i.id);
        let kinds = |kind: Kind| batch.items.iter().filter(move |i| i.kind == kind);
        let to_a_person = kinds(Kind::Human)
            .chain(kinds(Kind::AdminInterject))
            .count()
            > 0;
        assert!(
            !(to_a_person && batch.allow_silent),
            "a human message got a turn that may stay silent: {batch:?}"
        );
        let failed = kinds(Kind::CrewReport).any(|i| i.report == Some(Report::Failed));
        assert!(!(failed && batch.allow_silent), "a failure may stay silent");
        assert!(self.is_captain || !batch.allow_silent);
        if batch.items.iter().any(|i| i.dest == Dest::Agent) {
            assert_eq!(batch.items.len(), 1, "a reply for an agent was mixed in");
            assert!(batch.reply_dest == Dest::Agent || self.is_captain);
        }
        // why: a note that a crewmate is done is only told when nothing else of that crewmate waits, and failures fold into the newest
        for report in kinds(Kind::CrewReport) {
            let same = |kind: Report| {
                let of_this = |i: &&Item| i.dedupe_key == report.dedupe_key;
                kinds(Kind::CrewReport)
                    .filter(of_this)
                    .filter(|i| i.report == Some(kind))
                    .count()
            };
            let all =
                same(Report::TurnCompleted) + same(Report::Failed) + same(Report::ExplicitMessage);
            assert!(same(Report::Failed) <= 1, "two failures of one crewmate");
            assert!(
                same(Report::TurnCompleted) == 0 || all == 1,
                "a crewmate is told as done beside another report of it"
            );
        }

        // why: a stop pressed after the message left the queue found no run to cancel, so it is honored here
        if self.stop_epoch() != batch.stop_epoch {
            self.note(|seen| seen.stopped.extend(ids()));
            return;
        }
        let running = self.turns_now.fetch_add(1, SeqCst) + 1;
        assert_eq!(running, 1, "two turns of one agent at once");
        self.turn_steps.fetch_add(1, Ordering::SeqCst);
        self.turns_now.fetch_sub(1, SeqCst);
        if panics {
            self.note(|seen| seen.lost_in_a_panic.extend(ids()));
            resume_unwind(Box::new(()));
        }
        self.note(|seen| seen.batches.push(batch));
    }

    fn drain(&self, first_turn_panics: bool) {
        let mut drainer_guard = InboxDrainerGuard {
            sup: self,
            released: false,
        };
        let turn_guard = (self.code != Code::NoTurnLock).then(|| self.turn_lock.lock().unwrap());
        let mut panics = first_turn_panics;
        // why: a panic would poison Loom's locks but not Tokio's or parking_lot's, so it is held back until both guards are gone
        let done = catch_unwind(AssertUnwindSafe(|| {
            loop {
                let Some(batch) = self.next_batch() else {
                    if self.code == Code::DrainingClearedInASecondStep {
                        let mut inboxes = self.agent_inboxes.lock().unwrap();
                        if let Some(inbox) = inboxes.as_mut() {
                            inbox.draining = false;
                            if inbox.items.is_empty() {
                                *inboxes = None;
                            }
                        }
                    }
                    drainer_guard.released = true;
                    break;
                };
                self.run_single_batch(batch, std::mem::take(&mut panics));
            }
        }));
        drop(turn_guard);
        drop(drainer_guard);
        if let Err(panic) = done {
            resume_unwind(panic);
        }
    }

    // why: an enqueue that is not the last step of its thread starts the drainer beside it, as `tokio::spawn` does
    fn spawn_drainer(this: &Arc<Self>) {
        let sup = Arc::clone(this);
        let drainer = thread::spawn(move || sup.drain(false));
        this.drainers.lock().unwrap().push(drainer);
    }

    fn enqueue_turn(this: &Arc<Self>, item: Item) {
        if this.upsert_inbox_item(item) {
            Self::spawn_drainer(this);
        }
    }

    // why: a thread that only starts the drainer and ends is the same as a thread that becomes the drainer
    fn enqueue_last_turn(&self, item: Item, first_turn_panics: bool) {
        if self.upsert_inbox_item(item) {
            self.drain(first_turn_panics);
        }
    }

    fn is_captain_busy(&self) -> bool {
        let inboxes = self.agent_inboxes.lock().unwrap();
        inboxes.as_ref().is_some_and(|inbox| inbox.draining)
    }

    fn fold_pending_crew_reports_into_inbox(this: &Arc<Self>) {
        let entries = if this.code == Code::ReportsRemovedAfterTheFold {
            let seen = this.pending_crew_reports.lock().unwrap().clone();
            seen.unwrap_or_default()
        } else {
            let wake = this.pending_crew_reports.lock().unwrap().take();
            wake.unwrap_or_default()
        };
        for entry in entries {
            Self::enqueue_turn(this, entry);
        }
        if this.code == Code::ReportsRemovedAfterTheFold {
            this.pending_crew_reports.lock().unwrap().take();
        }
    }

    fn queue_captain_crew_report(this: &Arc<Self>, report: Item) {
        if this.is_captain_busy() {
            Self::fold_pending_crew_reports_into_inbox(this);
            this.enqueue_last_turn(report, false);
            return;
        }
        let should_spawn = {
            let mut map = this.pending_crew_reports.lock().unwrap();
            if let Some(entries) = map.as_mut() {
                let same_worker: Vec<(usize, Option<Report>)> = entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.dedupe_key == report.dedupe_key)
                    .map(|(idx, e)| (idx, e.report))
                    .collect();
                match merge_crew_report(&same_worker, report.report) {
                    CrewReportMerge::Drop => this.note(|seen| seen.replaced.push(report.id)),
                    CrewReportMerge::Append => entries.push(report),
                    CrewReportMerge::Replace(idx) => {
                        let old = std::mem::replace(&mut entries[idx], report).id;
                        this.note(|seen| seen.replaced.push(old));
                    }
                }
                false
            } else {
                *map = Some(vec![report]);
                true
            }
        };
        if should_spawn {
            Self::wait_and_fold(this);
        }
    }

    // why: the sleeps and the time limits of the real task only decide when it runs, and Loom tries every moment
    fn wait_and_fold(this: &Arc<Self>) {
        if this.is_captain_busy() {
            Self::fold_pending_crew_reports_into_inbox(this);
            return;
        }
        if this.pending_crew_reports.lock().unwrap().is_none() {
            return;
        }
        Self::fold_pending_crew_reports_into_inbox(this);
    }

    fn drop_pending(&self) {
        let dropped = self.pending_crew_reports.lock().unwrap().take();
        let ids = dropped.unwrap_or_default().into_iter().map(|i| i.id);
        self.note(|seen| seen.dropped.extend(ids));
    }

    fn keep_only_human(&self, inbox: &mut AgentInbox) {
        let (keep, gone): (Vec<_>, Vec<_>) = inbox
            .items
            .drain(..)
            .partition(|i| matches!(i.kind, Kind::Human | Kind::AdminInterject));
        inbox.items = keep;
        self.note(|seen| seen.dropped.extend(gone.iter().map(|i| i.id)));
    }

    fn cancel_captain_turn(this: &Arc<Self>, mode: Mode) {
        if mode == Mode::ClearAutoBacklog {
            this.drop_pending();
            let mut inboxes = this.agent_inboxes.lock().unwrap();
            if let Some(inbox) = inboxes.as_mut() {
                this.keep_only_human(inbox);
                if inbox.items.is_empty() && !inbox.draining {
                    *inboxes = None;
                }
            }
            return;
        }
        match mode {
            Mode::StopAll => {
                this.drop_pending();
                let mut inboxes = this.agent_inboxes.lock().unwrap();
                let epoch = this.bump_stop_epoch();
                this.note(|seen| {
                    let until_now = seen.queued_so_far.clone();
                    seen.stops_of_everything.push((epoch, until_now));
                });
                if let Some(inbox) = inboxes.as_mut() {
                    let gone: Vec<_> = inbox.items.drain(..).map(|i| i.id).collect();
                    this.note(|seen| seen.dropped.extend(gone));
                    if !inbox.draining {
                        *inboxes = None;
                    }
                }
            }
            Mode::DeliverHumanOnly => {
                this.drop_pending();
                let mut inboxes = this.agent_inboxes.lock().unwrap();
                this.bump_stop_epoch();
                if let Some(inbox) = inboxes.as_mut() {
                    this.keep_only_human(inbox);
                }
            }
            Mode::DeliverQueued => {
                Self::fold_pending_crew_reports_into_inbox(this);
                let _inboxes = this.agent_inboxes.lock().unwrap();
                this.bump_stop_epoch();
            }
            Mode::ClearAutoBacklog => unreachable!(),
        }
        // why: killing the process only ends the turn that runs, which is a step the drainer takes anyway
        let should_spawn_drainer = {
            let mut inboxes = this.agent_inboxes.lock().unwrap();
            inboxes.as_mut().is_some_and(|inbox| {
                let spawn = !inbox.items.is_empty() && !inbox.draining;
                if spawn {
                    inbox.draining = true;
                }
                spawn
            })
        };
        if should_spawn_drainer {
            this.drain(false);
        }
    }

    // why: stands for a run that was found alive after a restart and holds the turn lock from before any message
    fn finish_adopted_run(&self, turn_guard: loom::sync::MutexGuard<'_, ()>) {
        let running = self.turns_now.fetch_add(1, SeqCst) + 1;
        assert_eq!(running, 1, "two turns of one agent at once");
        self.turn_steps.fetch_add(1, Ordering::SeqCst);
        self.turns_now.fetch_sub(1, SeqCst);
        drop(turn_guard);
    }
}

#[derive(Clone, Copy)]
enum Does {
    Sends(Item),
    SendsAndTheTurnPanics(Item),
    Reports(Item),
    Cancels(Mode),
}

fn act(sup: &Arc<Supervisor>, does: Does) {
    match does {
        Does::Sends(item) => sup.enqueue_last_turn(item, false),
        Does::SendsAndTheTurnPanics(item) => {
            // why: Tokio catches a panic in a task, and the daemon goes on
            let done = catch_unwind(AssertUnwindSafe(|| sup.enqueue_last_turn(item, true)));
            drop(done);
        }
        Does::Reports(item) => Supervisor::queue_captain_crew_report(sup, item),
        Does::Cancels(mode) => Supervisor::cancel_captain_turn(sup, mode),
    }
}

fn run_all(sup: &Arc<Supervisor>, threads: &[Does]) {
    let others: Vec<_> = threads[1..]
        .iter()
        .map(|does| {
            let (sup, does) = (Arc::clone(sup), *does);
            thread::spawn(move || act(&sup, does))
        })
        .collect();
    act(sup, threads[0]);
    for other in others {
        other.join().unwrap();
    }
    loop {
        let drainer = sup.drainers.lock().unwrap().pop();
        let Some(drainer) = drainer else { break };
        drainer.join().unwrap();
    }
}

fn sent(threads: &[Does]) -> Vec<Item> {
    threads
        .iter()
        .filter_map(|does| match does {
            Does::Sends(item) | Does::SendsAndTheTurnPanics(item) | Does::Reports(item) => {
                Some(*item)
            }
            Does::Cancels(_) => None,
        })
        .collect()
}

// why: when every thread has ended, a message that still waits has nobody left to deliver it
fn nothing_waits(sup: &Supervisor) {
    let inboxes = sup.agent_inboxes.lock().unwrap();
    if let Some(inbox) = inboxes.as_ref() {
        assert!(
            inbox.items.is_empty(),
            "a queued message has no drainer: {:?}",
            inbox.items
        );
        panic!("an empty inbox stayed behind, draining: {}", inbox.draining);
    }
    let pending = sup.pending_crew_reports.lock().unwrap();
    assert!(pending.is_none(), "a crew report waits and no timer runs");
}

fn every_message_is_accounted_for(sup: &Supervisor, threads: &[Does]) {
    let seen = sup.seen.lock().unwrap();
    let cancel = threads.iter().find_map(|does| match does {
        Does::Cancels(mode) => Some(*mode),
        _ => None,
    });
    for item in sent(threads) {
        let id = item.id;
        let delivered = seen
            .batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter(|i| i.id == id)
            .count();
        let replaced = seen.replaced.iter().filter(|r| **r == id).count();
        let dropped = seen.dropped.iter().filter(|d| **d == id).count();
        let stopped = seen.stopped.iter().filter(|d| **d == id).count();
        let lost = seen.lost_in_a_panic.iter().filter(|l| **l == id).count();
        assert_eq!(
            delivered + replaced + dropped + stopped + lost,
            1,
            "message {id} was lost or delivered twice: {delivered} {replaced} {dropped} {stopped} {lost}"
        );
        if matches!(item.kind, Kind::Human | Kind::AdminInterject) {
            assert_eq!(replaced, 0);
            assert!(
                dropped == 0 || cancel == Some(Mode::StopAll),
                "a human message was dropped"
            );
        }
        // why: a message a crewmate sent on purpose is never merged away
        if item.report == Some(Report::ExplicitMessage) {
            assert_eq!(replaced, 0, "a message of a crewmate was merged away");
        }
        if cancel.is_none() {
            assert_eq!(dropped, 0, "message {id} was dropped and nobody cancelled");
        }
        // why: only a stop ends a turn that has not begun, and clearing the backlog is no stop
        if matches!(cancel, None | Some(Mode::ClearAutoBacklog)) {
            assert_eq!(
                stopped, 0,
                "message {id} was stopped and nobody pressed stop"
            );
        }
        if item.report == Some(Report::Failed) && cancel.is_none() {
            let newer_failure = sent(threads).iter().any(|other| {
                other.id != id
                    && other.dedupe_key == item.dedupe_key
                    && other.report == Some(Report::Failed)
            });
            assert!(delivered == 1 || newer_failure, "a failure was replaced");
        }
    }
    for (count_after, queued_before) in &seen.stops_of_everything {
        for batch in &seen.batches {
            let from_before = batch.items.iter().any(|i| queued_before.contains(&i.id));
            assert!(
                batch.stop_epoch < *count_after || !from_before,
                "a message from before a stop got a turn after it: {batch:?}"
            );
        }
    }
}

fn check(is_captain: bool, threads: &[Does], code: Code, preemptions: Option<usize>) {
    let threads = threads.to_vec();
    let mut model = loom::model::Builder::new();
    model.preemption_bound = preemptions;
    model.check(move || {
        let sup = Arc::new(Supervisor::new(is_captain, code));
        run_all(&sup, &threads);
        nothing_waits(&sup);
        every_message_is_accounted_for(&sup, &threads);
    });
}

const CAPTAIN: bool = true;
const CREWMATE: bool = false;

#[test]
fn a_human_message_and_a_crew_report_arrive_together() {
    let threads = &[
        Does::Sends(human(1)),
        Does::Sends(crew(2, 7, Report::TurnCompleted)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    check(CREWMATE, threads, Code::AsItIs, None);
}

#[test]
fn three_senders_never_leave_a_message_behind() {
    let threads = &[
        Does::Sends(human(1)),
        Does::Sends(admin(2)),
        Does::Sends(crew(3, 7, Report::ExplicitMessage)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    let threads = &[
        Does::Sends(human(1)),
        Does::Sends(peer(2)),
        Does::Sends(crew(3, 7, Report::Failed)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
}

#[test]
fn four_senders_never_leave_a_message_behind() {
    let threads = &[
        Does::Sends(human(1)),
        Does::Sends(human(2)),
        Does::Sends(crew(3, 7, Report::TurnCompleted)),
        Does::Sends(peer(4)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, switches(3));
}

#[test]
fn a_reply_for_an_agent_gets_a_turn_of_its_own() {
    let threads = &[
        Does::Sends(from_agent(1)),
        Does::Sends(human(2)),
        Does::Sends(from_agent(3)),
    ];
    check(CREWMATE, threads, Code::AsItIs, None);
}

#[test]
fn a_note_that_a_crewmate_is_done_gives_way_and_its_failure_and_its_message_stay() {
    let threads = &[
        Does::Sends(crew(1, 7, Report::TurnCompleted)),
        Does::Sends(crew(2, 7, Report::Failed)),
        Does::Sends(crew(3, 7, Report::ExplicitMessage)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    let threads = &[
        Does::Sends(crew(1, 7, Report::ExplicitMessage)),
        Does::Sends(crew(2, 7, Report::ExplicitMessage)),
        Does::Sends(crew(3, 7, Report::TurnCompleted)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    let threads = &[
        Does::Sends(crew(1, 7, Report::Failed)),
        Does::Sends(crew(2, 7, Report::Failed)),
        Does::Sends(crew(3, 8, Report::TurnCompleted)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
}

#[test]
fn a_stop_of_everything_lets_no_earlier_message_start_a_turn() {
    let threads = &[
        Does::Sends(human(1)),
        Does::Sends(human(2)),
        Does::Cancels(Mode::StopAll),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    check(CREWMATE, threads, Code::AsItIs, None);
}

#[test]
fn a_report_for_an_idle_captain_waits_for_its_timer_and_still_arrives() {
    let threads = &[
        Does::Reports(crew(1, 7, Report::TurnCompleted)),
        Does::Reports(crew(2, 8, Report::Failed)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, None);
    let threads = &[
        Does::Reports(crew(1, 7, Report::TurnCompleted)),
        Does::Reports(crew(2, 7, Report::Failed)),
        Does::Sends(human(3)),
    ];
    check(CAPTAIN, threads, Code::AsItIs, switches(3));
}

#[test]
fn every_way_to_cancel_keeps_its_promise_about_the_queue() {
    for threads in [
        &[
            Does::Sends(human(1)),
            Does::Sends(crew(2, 7, Report::TurnCompleted)),
            Does::Cancels(Mode::StopAll),
        ],
        &[
            Does::Sends(human(1)),
            Does::Sends(crew(2, 7, Report::TurnCompleted)),
            Does::Cancels(Mode::DeliverQueued),
        ],
        &[
            Does::Sends(human(1)),
            Does::Sends(crew(2, 7, Report::TurnCompleted)),
            Does::Cancels(Mode::DeliverHumanOnly),
        ],
        &[
            Does::Sends(human(1)),
            Does::Sends(crew(2, 7, Report::TurnCompleted)),
            Does::Cancels(Mode::ClearAutoBacklog),
        ],
    ] as [&[Does]; 4]
    {
        check(CAPTAIN, threads, Code::AsItIs, None);
    }
}

#[test]
fn a_cancel_beside_waiting_reports_and_a_human_message() {
    for mode in [
        &[
            Does::Reports(crew(1, 7, Report::TurnCompleted)),
            Does::Sends(human(2)),
            Does::Cancels(Mode::DeliverQueued),
        ],
        &[
            Does::Reports(crew(1, 7, Report::TurnCompleted)),
            Does::Sends(human(2)),
            Does::Cancels(Mode::DeliverHumanOnly),
        ],
        &[
            Does::Reports(crew(1, 7, Report::Failed)),
            Does::Sends(human(2)),
            Does::Cancels(Mode::ClearAutoBacklog),
        ],
    ] as [&[Does]; 3]
    {
        check(CAPTAIN, mode, Code::AsItIs, switches(4));
    }
}

#[test]
fn a_message_waits_for_a_run_that_was_adopted_after_a_restart() {
    loom::model(|| {
        let sup = Arc::new(Supervisor::new(CAPTAIN, Code::AsItIs));
        let adopted = sup.turn_lock.lock().unwrap();
        let sender = {
            let sup = Arc::clone(&sup);
            thread::spawn(move || sup.enqueue_last_turn(human(1), false))
        };
        sup.finish_adopted_run(adopted);
        sender.join().unwrap();
        nothing_waits(&sup);
        assert_eq!(sup.seen.lock().unwrap().batches.len(), 1);
    });
}

#[test]
fn after_a_panic_in_a_turn_the_next_message_starts_a_new_drainer() {
    loom::model(|| {
        let sup = Arc::new(Supervisor::new(CAPTAIN, Code::AsItIs));
        let threads = &[Does::SendsAndTheTurnPanics(human(1)), Does::Sends(human(2))];
        run_all(&sup, threads);
        assert!(
            sup.turn_lock.try_lock().is_ok(),
            "the turn lock stayed taken"
        );
        let stranded = sup.agent_inboxes.lock().unwrap().is_some();
        if stranded {
            assert!(!sup.is_captain_busy(), "no drainer runs and none can start");
        }
        sup.enqueue_last_turn(human(3), false);
        nothing_waits(&sup);
        let seen = sup.seen.lock().unwrap();
        let delivered: Vec<u8> = seen
            .batches
            .iter()
            .flat_map(|batch| batch.items.iter().map(|i| i.id))
            .collect();
        // why: a message that was folded into the turn that panicked is gone with it, and nothing tells the sender
        assert!(delivered.contains(&3), "the new drainer delivered nothing");
        assert!(delivered.contains(&2) != seen.lost_in_a_panic.contains(&2));
        assert_eq!(delivered.len() + seen.lost_in_a_panic.len(), 3);
    });
}

#[test]
fn a_panic_in_a_turn_leaves_what_is_queued_until_the_next_message() {
    // why: this is how the real code behaves today, see the README beside this crate
    fails_with(
        "as_it_is_a_panic_in_a_turn_leaves_the_queue_without_a_drainer",
        "a queued message has no drainer",
    );
}

#[test]
#[ignore = "shows a gap in the real code, and the test above expects that"]
fn as_it_is_a_panic_in_a_turn_leaves_the_queue_without_a_drainer() {
    loom::model(|| {
        let sup = Arc::new(Supervisor::new(CAPTAIN, Code::AsItIs));
        let threads = &[Does::SendsAndTheTurnPanics(human(1)), Does::Sends(human(2))];
        run_all(&sup, threads);
        nothing_waits(&sup);
    });
}

#[test]
fn the_model_notices_a_wake_up_that_gets_lost() {
    fails_with(
        "broken_by_clearing_draining_in_a_second_step",
        "a queued message has no drainer",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_clearing_draining_in_a_second_step() {
    let threads = &[Does::Sends(human(1)), Does::Sends(human(2))];
    check(CAPTAIN, threads, Code::DrainingClearedInASecondStep, None);
}

#[test]
fn the_model_notices_a_human_turn_that_may_stay_silent() {
    fails_with(
        "broken_by_deciding_on_silence_before_the_pop",
        "a human message got a turn that may stay silent",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_deciding_on_silence_before_the_pop() {
    let threads = &[
        Does::Sends(crew(1, 7, Report::TurnCompleted)),
        Does::Sends(crew(2, 8, Report::TurnCompleted)),
        Does::Sends(human(3)),
    ];
    check(CAPTAIN, threads, Code::SilenceDecidedBeforeThePop, None);
}

#[test]
fn the_model_notices_a_crew_report_that_gets_lost() {
    fails_with(
        "broken_by_removing_the_reports_after_the_fold",
        "was lost or delivered twice",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_removing_the_reports_after_the_fold() {
    let threads = &[
        Does::Reports(crew(1, 7, Report::TurnCompleted)),
        Does::Reports(crew(2, 8, Report::Failed)),
    ];
    check(CAPTAIN, threads, Code::ReportsRemovedAfterTheFold, None);
}

#[test]
fn the_model_notices_a_turn_that_starts_after_a_stop() {
    fails_with(
        "broken_by_reading_the_stop_count_after_the_pop",
        "a message from before a stop got a turn after it",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_reading_the_stop_count_after_the_pop() {
    let threads = &[Does::Sends(human(1)), Does::Cancels(Mode::StopAll)];
    check(CAPTAIN, threads, Code::StopCountReadAfterThePop, None);
}

#[test]
fn the_model_notices_a_second_turn_beside_an_adopted_run() {
    fails_with(
        "broken_by_a_drainer_without_the_turn_lock",
        "two turns of one agent at once",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_a_drainer_without_the_turn_lock() {
    loom::model(|| {
        let sup = Arc::new(Supervisor::new(CAPTAIN, Code::NoTurnLock));
        let adopted = sup.turn_lock.lock().unwrap();
        let sender = {
            let sup = Arc::clone(&sup);
            thread::spawn(move || sup.enqueue_last_turn(human(1), false))
        };
        sup.finish_adopted_run(adopted);
        sender.join().unwrap();
    });
}

#[test]
fn the_code_is_still_the_one_this_model_stands_for() {
    let file = "crates/helmroom-server/src/supervisor.rs";
    let words = ["draining", "items", "released", "inboxes", "stop_epoch"];
    let part = (
        "struct AgentInbox",
        "const MAX_CONSECUTIVE_PEER_CAPTAIN_WAKES",
    );
    let guard = lines_with(file, part, &words);
    let known = [
        "items: Vec<QueuedInboxItem>,",
        "draining: bool,",
        "stop_epoch: u64,",
        "inboxes: Arc<Mutex<HashMap<String, AgentInbox>>>,",
        "released: bool,",
        "self.released = true;",
        "if self.released {",
        "let mut guard = self.inboxes.lock();",
        "inbox.draining = false;",
        "if inbox.items.is_empty() {",
    ];
    assert_eq!(guard, known, "the drainer guard changed");

    let part = ("fn upsert_inbox_item", "fn enrich_run_status");
    let words = [
        "draining",
        "inboxes",
        "items",
        "CrewReportMerge",
        "has_non_agent",
        "stop_epoch",
    ];
    let inbox = lines_with(file, part, &words);
    let known = [
        "let mut inboxes = self.agent_inboxes.lock();",
        "let inbox = inboxes.entry(key).or_default();",
        ".items",
        "CrewReportMerge::Drop => {}",
        "CrewReportMerge::Append => inbox.items.push(item),",
        "CrewReportMerge::Replace(idx) => {",
        "let existing = &mut inbox.items[idx];",
        "if inbox.draining {",
        "inbox.draining = true;",
        "let (popped, stop_epoch): (Vec<QueuedInboxItem>, u64) = {",
        "let mut inboxes = self.agent_inboxes.lock();",
        "let inbox = inboxes.get_mut(&key)?;",
        "if inbox.items.is_empty() {",
        "inbox.draining = false;",
        "inboxes.remove(&key);",
        "let has_non_agent = inbox",
        ".items",
        "let items = if has_non_agent {",
        "for item in inbox.items.drain(..) {",
        "inbox.items = keep;",
        "let first = inbox.items.remove(0);",
        "(items, self.stop_epoch(&key))",
        "batch.stop_epoch = stop_epoch;",
    ];
    assert_eq!(inbox, known, "the inbox changed");

    let part = ("fn merge_crew_report", "/// How a persisted run remembers");
    let words = ["CrewReportMerge", "CrewReportKind", "completed", "waiting"];
    let merge = lines_with(file, part, &words);
    let known = [
        "waiting: &[(usize, Option<CrewReportKind>)],",
        "new: Option<CrewReportKind>,",
        ") -> CrewReportMerge {",
        "let find = |kind: CrewReportKind| {",
        "waiting",
        ".map(|(idx, _)| CrewReportMerge::Replace(*idx))",
        "let completed = find(CrewReportKind::TurnCompleted);",
        "Some(CrewReportKind::TurnCompleted) if completed.is_none() && !waiting.is_empty() => {",
        "CrewReportMerge::Drop",
        "Some(CrewReportKind::TurnCompleted | CrewReportKind::ExplicitMessage) => {",
        "completed.unwrap_or(CrewReportMerge::Append)",
        "Some(CrewReportKind::Failed) => find(CrewReportKind::Failed)",
        ".or(completed)",
        ".unwrap_or(CrewReportMerge::Append),",
        "None => waiting.first().map_or(CrewReportMerge::Append, |(idx, _)| {",
        "CrewReportMerge::Replace(*idx)",
    ];
    assert_eq!(
        merge, known,
        "how reports of one crewmate are merged changed"
    );

    let words = [
        "drainer_guard",
        "turn_lock",
        "pop_coalesced_batch",
        "run_single",
    ];
    for (from, to) in [
        (
            "fn spawn_captain_inbox_drainer",
            "async fn run_single_captain_batch",
        ),
        (
            "fn spawn_worker_inbox_drainer",
            "async fn run_single_worker_batch",
        ),
    ] {
        let drainer = lines_with(file, (from, to), &words);
        assert_eq!(drainer.len(), 6, "a drainer changed: {drainer:?}");
        assert!(drainer[0].starts_with("let mut drainer_guard = InboxDrainerGuard {"));
        assert!(drainer[1].starts_with("let turn_lock = sup.agent_turn_lock("));
        assert_eq!(drainer[2], "let _turn_guard = turn_lock.lock().await;");
        assert!(drainer[3].contains("sup.pop_coalesced_batch("));
        assert_eq!(drainer[4], "drainer_guard.release();");
        assert!(drainer[5].starts_with("sup.run_single_"));
    }

    // why: a turn is given up when the stop count moved since its batch left the queue
    let part = (
        "async fn run_single_captain_batch",
        "fn spawn_worker_inbox_drainer",
    );
    let captain_turn = lines_with(file, part, &["stop_epoch"]);
    let known = ["if self.stop_epoch(&run_state_key(mission_id, None)) != batch.stop_epoch {"];
    assert_eq!(
        captain_turn, known,
        "the stop check of a captain's turn changed"
    );
    let part = ("async fn run_single_worker_batch", "fn record_cache_turn");
    let worker_turn = lines_with(file, part, &["stop_epoch"]);
    let known = [
        "&|| self.stop_epoch(&agent_key) != batch.stop_epoch,",
        "if self.stop_epoch(&agent_key) != batch.stop_epoch {",
    ];
    assert_eq!(
        worker_turn, known,
        "the stop check of a crewmate's turn changed"
    );

    let part = (
        "pub async fn cancel_captain_turn",
        "pub async fn cancel_worker_turn",
    );
    let words = [
        "draining",
        "inbox.items",
        "has_items",
        "should_spawn_drainer) =",
        "pending_crew_reports",
        "CancelTurnMode::",
        "bump_stop_epoch",
        "let _inboxes",
    ];
    let cancel = lines_with(file, part, &words);
    let known = [
        "if mode == CancelTurnMode::ClearAutoBacklog {",
        "self.pending_crew_reports.lock().remove(&mission.id);",
        "inbox.items.retain(|i| {",
        "if inbox.items.is_empty() && !inbox.draining {",
        "CancelTurnMode::StopAll => {",
        "self.pending_crew_reports.lock().remove(&mission.id);",
        "self.bump_stop_epoch(&key);",
        "inbox.items.clear();",
        "if !inbox.draining {",
        "CancelTurnMode::DeliverHumanOnly => {",
        "self.pending_crew_reports.lock().remove(&mission.id);",
        "self.bump_stop_epoch(&key);",
        "inbox.items.retain(|i| {",
        "CancelTurnMode::DeliverQueued => {",
        "self.fold_pending_crew_reports_into_inbox(&mission.workspace_id, &mission.id);",
        "let _inboxes = self.agent_inboxes.lock();",
        "self.bump_stop_epoch(&key);",
        "CancelTurnMode::ClearAutoBacklog => unreachable!(),",
        "let (has_kept_items, should_spawn_drainer) = {",
        "let has_items = !inbox.items.is_empty();",
        "let spawn = has_items && !inbox.draining;",
        "inbox.draining = true;",
        "(has_items, spawn)",
    ];
    assert_eq!(cancel, known, "cancelling a captain's turn changed");

    let part = ("fn is_captain_busy", "pub async fn interject_pair_chat");
    let words = [
        "pending_crew_reports",
        "is_captain_busy",
        "fold_pending_crew_reports_into_inbox",
        "draining",
        "enqueue_captain_turn_at",
        "should_spawn",
        "merge_crew_report",
        "CrewReportMerge",
    ];
    let reports = lines_with(file, part, &words);
    let known = [
        "fn is_captain_busy(&self, mission_id: &MissionId) -> bool {",
        ".is_some_and(|inbox| inbox.draining)",
        "fn fold_pending_crew_reports_into_inbox(",
        "let wake = self.pending_crew_reports.lock().remove(mission_id);",
        "self.enqueue_captain_turn_at(",
        "if self.is_captain_busy(&mission_id) {",
        "self.fold_pending_crew_reports_into_inbox(&workspace_id, &mission_id);",
        "self.enqueue_captain_turn_at(",
        "let should_spawn = {",
        "let mut map = self.pending_crew_reports.lock();",
        "match merge_crew_report(&same_worker, Some(kind)) {",
        "CrewReportMerge::Drop => {}",
        "CrewReportMerge::Append => wake.entries.push(entry),",
        "CrewReportMerge::Replace(idx) => wake.entries[idx] = entry,",
        "if !should_spawn {",
        "if sup.is_captain_busy(&mission_id) {",
        "sup.fold_pending_crew_reports_into_inbox(&workspace_id, &mission_id);",
        "let map = sup.pending_crew_reports.lock();",
        "sup.fold_pending_crew_reports_into_inbox(&workspace_id, &mission_id);",
    ];
    assert_eq!(
        reports, known,
        "how crew reports wait for the captain changed"
    );

    let part = ("pub fn compose_coalesced_batch", "if items.len() == 1");
    let words = ["allow_silent", "is_captain", "is_empty()", "has_failures"];
    let silent = lines_with(file, part, &words);
    let known = [
        "is_captain: bool,",
        "let has_failures = crew_items",
        "let allow_silent = is_captain",
        "&& human_items.is_empty()",
        "&& admin_items.is_empty()",
        "&& !has_failures",
        "&& (!crew_items.is_empty() || !peer_items.is_empty());",
        "} else if !human_items.is_empty() || !crew_items.is_empty() || is_captain {",
    ];
    assert_eq!(silent, known, "the rule for a silent turn changed");

    // why: the gap that `a_panic_in_a_turn_leaves_what_is_queued_until_the_next_message` shows is only there while nothing catches a panic
    let whole = ("use std::collections", "\nmod tests {");
    let caught = lines_with(file, whole, &["catch_unwind"]);
    assert!(
        caught.is_empty(),
        "a panic in a turn is caught now: {caught:?}"
    );
}
