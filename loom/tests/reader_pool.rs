// why: stands for `read_pool`, `read_cursor`, `conn`, `read_conn` and `lock_conn` of `CaptainStore` in `crates/helmroom-store/src/db.rs`, and for `refresh_planner_statistics` in `hygiene.rs` beside it

use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize as Count, Ordering::SeqCst};

use helmroom_loom_models::{fails_with, lines_with, switches};
use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::sync::{Arc, Mutex, MutexGuard};
use loom::thread;

const READ_POOL_SIZE: usize = 4;

// why: the real readers are opened with SQLITE_OPEN_NO_MUTEX, so SQLite itself no longer stops two threads inside one of them
#[derive(Default)]
struct Connection {
    in_use: AtomicBool,
}

#[derive(Clone, Copy, PartialEq)]
enum Read {
    Works,
    QueryFails,
    Panics,
    ReadsAgainInside,
}

#[derive(Clone, Copy, PartialEq)]
enum Code {
    AsItIs,
    SlotKeptAfterError,
    OpensOneMoreWhenAllAreBusy,
    ReadsBackBeforeTheWriteLockIsDropped,
}

enum Held<'a> {
    Pooled(MutexGuard<'a, Connection>),
    Writer(MutexGuard<'a, Connection>),
    OneMore(Connection),
}

struct Store {
    read_pool: Vec<Mutex<Connection>>,
    read_cursor: AtomicUsize,
    conn: Mutex<Connection>,
    // why: a query is where another thread gets its turn while this one still holds a connection
    queries: AtomicUsize,
    reading: Count,
    most_reading: Count,
    code: Code,
}

struct Use<'a> {
    store: &'a Store,
    conn: &'a Connection,
    counted: bool,
}

impl Drop for Use<'_> {
    fn drop(&mut self) {
        self.conn.in_use.store(false, SeqCst);
        if self.counted {
            self.store.reading.fetch_sub(1, SeqCst);
        }
    }
}

// why: parking_lot's lock has no poison state, so a panic in one reader never spoils the connection for the next
fn lock(mutex: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    fn new(pool: usize, code: Code) -> Self {
        Self {
            read_pool: (0..pool).map(|_| Mutex::default()).collect(),
            read_cursor: AtomicUsize::new(0),
            conn: Mutex::default(),
            queries: AtomicUsize::new(0),
            reading: Count::new(0),
            most_reading: Count::new(0),
            code,
        }
    }

    fn lock_conn(&self) -> MutexGuard<'_, Connection> {
        lock(&self.conn)
    }

    fn read_conn(&self) -> Held<'_> {
        let size = self.read_pool.len();
        if size == 0 {
            return Held::Writer(self.lock_conn());
        }
        let start = self.read_cursor.fetch_add(1, Ordering::Relaxed) % size;
        let free = self.read_pool[start..]
            .iter()
            .chain(&self.read_pool[..start])
            .find_map(|slot| slot.try_lock().ok());
        match free {
            Some(conn) => Held::Pooled(conn),
            None if self.code == Code::OpensOneMoreWhenAllAreBusy => {
                Held::OneMore(Connection::default())
            }
            None => Held::Pooled(lock(&self.read_pool[start])),
        }
    }

    fn enter<'a>(&'a self, conn: &'a Connection, counted: bool) -> Use<'a> {
        assert!(
            !conn.in_use.swap(true, SeqCst),
            "two threads inside one connection"
        );
        if counted {
            let reading = self.reading.fetch_add(1, SeqCst) + 1;
            self.most_reading.fetch_max(reading, SeqCst);
            let most = self.read_pool.len();
            assert!(reading <= most, "too many open readers: {reading}");
        }
        Use {
            store: self,
            conn,
            counted,
        }
    }

    fn query(&self) {
        self.queries.fetch_add(1, Ordering::SeqCst);
    }

    fn read(&self, read: Read) -> Result<(), ()> {
        let held = self.read_conn();
        // why: a panic would poison Loom's lock but not parking_lot's, so it is held back until the connection is returned
        let done = catch_unwind(AssertUnwindSafe(|| self.use_connection(&held, read)));
        if self.code == Code::SlotKeptAfterError && matches!(done, Ok(Err(()))) {
            mem::forget(held);
            return Err(());
        }
        drop(held);
        done.unwrap_or_else(|panic| resume_unwind(panic))
    }

    fn use_connection(&self, held: &Held<'_>, read: Read) -> Result<(), ()> {
        let (conn, counted) = match held {
            Held::Pooled(conn) => (&**conn, true),
            Held::Writer(conn) => (&**conn, false),
            Held::OneMore(conn) => (conn, true),
        };
        let _in_use = self.enter(conn, counted);
        self.query();
        match read {
            Read::Works => Ok(()),
            Read::QueryFails => Err(()),
            Read::Panics => resume_unwind(Box::new(())),
            Read::ReadsAgainInside => self.read(Read::Works),
        }
    }

    // why: stands for the writers that end with `tx.commit()`, `drop(conn)` and a read of the row they wrote, such as `set_worker_state`
    fn write_and_read_back(&self) -> Result<(), ()> {
        let conn = self.lock_conn();
        let in_use = self.enter(&conn, false);
        self.query();
        if self.code == Code::ReadsBackBeforeTheWriteLockIsDropped {
            return self.read(Read::Works);
        }
        drop(in_use);
        drop(conn);
        self.read(Read::Works)
    }

    // why: stands for `refresh_planner_statistics`, which works on the writer first and then puts a fresh connection into every place of the pool
    fn refresh_planner_statistics(&self) {
        {
            let conn = self.lock_conn();
            let _in_use = self.enter(&conn, false);
            self.query();
        }
        for reader in &self.read_pool {
            let mut place = lock(reader);
            self.query();
            assert!(
                !place.in_use.load(SeqCst),
                "a connection was replaced under a reader"
            );
            *place = Connection::default();
        }
    }
}

#[derive(Clone, Copy)]
enum Does {
    Reads(Read),
    Writes,
    Refreshes,
}

fn run(store: &Store, does: Does) {
    // why: the daemon reads on Tokio's threads, which catch a panic and stay alive
    let done = catch_unwind(AssertUnwindSafe(|| match does {
        Does::Reads(read) => store.read(read),
        Does::Writes => store.write_and_read_back(),
        Does::Refreshes => {
            store.refresh_planner_statistics();
            Ok(())
        }
    }));
    match does {
        Does::Reads(Read::Panics) => assert!(done.is_err()),
        Does::Reads(Read::QueryFails) => assert!(matches!(done, Ok(Err(())))),
        _ => assert!(matches!(done, Ok(Ok(()))), "a thread got no turn"),
    }
}

// why: Loom reports a deadlock when a thread waits for a connection that nobody is left to give back
fn check(pool: usize, threads: &'static [Does], code: Code, preemptions: Option<usize>) {
    let mut model = loom::model::Builder::new();
    model.preemption_bound = preemptions;
    model.check(move || {
        let store = Arc::new(Store::new(pool, code));
        let others: Vec<_> = threads[1..]
            .iter()
            .map(|does| {
                let (store, does) = (Arc::clone(&store), *does);
                thread::spawn(move || run(&store, does))
            })
            .collect();
        run(&store, threads[0]);
        for other in others {
            other.join().unwrap();
        }
        assert_eq!(store.reading.load(SeqCst), 0);
        for slot in store.read_pool.iter().chain([&store.conn]) {
            let free = slot.try_lock();
            assert!(free.is_ok(), "a connection never came back");
            assert!(!free.unwrap().in_use.load(SeqCst));
        }
    });
}

const WORKS: Does = Does::Reads(Read::Works);
const FAILS: Does = Does::Reads(Read::QueryFails);
const PANICS: Does = Does::Reads(Read::Panics);
const READS_AGAIN: Does = Does::Reads(Read::ReadsAgainInside);

#[test]
fn readers_wait_for_the_only_connection() {
    check(1, &[WORKS; 3], Code::AsItIs, None);
}

#[test]
fn a_connection_comes_back_after_an_error_and_after_a_panic() {
    check(1, &[FAILS, WORKS], Code::AsItIs, None);
    check(1, &[PANICS, WORKS], Code::AsItIs, None);
    check(1, &[PANICS, FAILS, WORKS], Code::AsItIs, None);
}

#[test]
fn errors_and_good_reads_share_two_connections() {
    check(2, &[WORKS, FAILS, PANICS], Code::AsItIs, None);
    check(2, &[WORKS; 3], Code::AsItIs, None);
}

#[test]
fn every_connection_is_replaced_while_readers_and_a_writer_go_on() {
    check(1, &[Does::Refreshes, WORKS, FAILS], Code::AsItIs, None);
    check(2, &[Does::Refreshes, WORKS, PANICS], Code::AsItIs, None);
    check(
        2,
        &[Does::Refreshes, Does::Writes, WORKS],
        Code::AsItIs,
        None,
    );
    check(
        0,
        &[Does::Refreshes, Does::Writes, WORKS],
        Code::AsItIs,
        None,
    );
    let busy = &[Does::Refreshes, WORKS, WORKS, Does::Writes, FAILS];
    check(READ_POOL_SIZE, busy, Code::AsItIs, switches(2));
}

#[test]
fn five_readers_share_the_four_connections_of_the_real_pool() {
    let readers = &[WORKS, WORKS, FAILS, PANICS, WORKS];
    check(READ_POOL_SIZE, readers, Code::AsItIs, switches(2));
}

#[test]
fn all_four_connections_are_in_use_at_once_in_some_order() {
    // why: a pool that handed out one connection at a time would pass every other test here
    let most = std::sync::Arc::new(Count::new(0));
    let seen = std::sync::Arc::clone(&most);
    let mut model = loom::model::Builder::new();
    model.preemption_bound = Some(3);
    model.check(move || {
        let store = Arc::new(Store::new(READ_POOL_SIZE, Code::AsItIs));
        let others: Vec<_> = (1..READ_POOL_SIZE)
            .map(|_| {
                let store = Arc::clone(&store);
                thread::spawn(move || run(&store, WORKS))
            })
            .collect();
        run(&store, WORKS);
        for other in others {
            other.join().unwrap();
        }
        seen.fetch_max(store.most_reading.load(SeqCst), SeqCst);
    });
    assert_eq!(most.load(SeqCst), READ_POOL_SIZE);
}

#[test]
fn readers_finish_while_a_write_is_still_open() {
    loom::model(|| {
        let store = Arc::new(Store::new(2, Code::AsItIs));
        let writer = store.lock_conn();
        let readers: Vec<_> = (0..2)
            .map(|_| {
                let store = Arc::clone(&store);
                thread::spawn(move || run(&store, WORKS))
            })
            .collect();
        for reader in readers {
            reader.join().unwrap();
        }
        drop(writer);
    });
}

#[test]
fn without_a_pool_readers_and_writers_take_turns_on_one_connection() {
    // why: an in-memory database has no reader pool, so every read goes through the writer's lock
    check(0, &[Does::Writes, WORKS, FAILS], Code::AsItIs, None);
    check(0, &[Does::Writes, Does::Writes, PANICS], Code::AsItIs, None);
}

#[test]
fn a_write_reads_back_its_row_beside_other_readers() {
    check(1, &[Does::Writes, Does::Writes, WORKS], Code::AsItIs, None);
    check(2, &[Does::Writes, WORKS, FAILS], Code::AsItIs, None);
}

#[test]
fn the_model_notices_a_connection_that_never_comes_back() {
    fails_with("broken_by_a_connection_kept_after_an_error", "deadlock");
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_a_connection_kept_after_an_error() {
    check(1, &[FAILS, WORKS], Code::SlotKeptAfterError, None);
}

#[test]
fn the_model_notices_a_fifth_connection() {
    fails_with(
        "broken_by_one_more_connection_when_all_are_busy",
        "too many open readers",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_one_more_connection_when_all_are_busy() {
    check(1, &[WORKS; 2], Code::OpensOneMoreWhenAllAreBusy, None);
}

#[test]
fn the_model_notices_a_read_inside_a_read() {
    fails_with("broken_by_a_read_inside_a_read", "deadlock");
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_a_read_inside_a_read() {
    // why: with two connections each of two threads can hold one and wait for the other's
    check(2, &[READS_AGAIN; 2], Code::AsItIs, None);
}

#[test]
fn the_model_notices_a_read_under_the_write_lock() {
    fails_with(
        "broken_by_reading_back_before_the_write_lock_is_dropped",
        "deadlock",
    );
}

#[test]
#[ignore = "fails on purpose, and the test above expects that"]
fn broken_by_reading_back_before_the_write_lock_is_dropped() {
    let code = Code::ReadsBackBeforeTheWriteLockIsDropped;
    check(0, &[Does::Writes], code, None);
}

#[test]
fn the_code_is_still_the_one_this_model_stands_for() {
    let file = "crates/helmroom-store/src/db.rs";
    let part = (
        "const READ_POOL_SIZE",
        "impl std::fmt::Debug for CaptainStore",
    );
    let words = ["READ_POOL_SIZE", "read_pool", "read_cursor", "conn:"];
    let mut lines = lines_with(file, part, &words);
    let part = ("fn open_read_pool", "pub fn db_path");
    lines.extend(lines_with(
        file,
        part,
        &["READ_POOL_SIZE", "Mutex", "NO_MUTEX"],
    ));
    let part = ("pub(crate) fn lock_conn", "pub(crate) fn clock_now");
    let words = ["lock", "read_conn", "read_pool", "read_cursor", "size"];
    lines.extend(lines_with(file, part, &words));
    let known = [
        "const READ_POOL_SIZE: usize = 4;",
        "pub(crate) read_pool: Vec<Mutex<Connection>>,",
        "read_cursor: AtomicUsize,",
        "pub(crate) conn: Mutex<Connection>,",
        "fn open_read_pool(&self) -> Result<Vec<Mutex<Connection>>, CaptainError> {",
        "(0..READ_POOL_SIZE)",
        ".map(|_| self.open_reader().map(Mutex::new))",
        "| OpenFlags::SQLITE_OPEN_NO_MUTEX",
        "pub(crate) fn lock_conn(&self) -> parking_lot::MutexGuard<'_, Connection> {",
        "self.conn.lock()",
        "pub(crate) fn read_conn(&self) -> parking_lot::MutexGuard<'_, Connection> {",
        "let size = self.read_pool.len();",
        "if size == 0 {",
        "return self.conn.lock();",
        "let start = self.read_cursor.fetch_add(1, Ordering::Relaxed) % size;",
        "self.read_pool[start..]",
        ".chain(&self.read_pool[..start])",
        ".find_map(Mutex::try_lock)",
        ".unwrap_or_else(|| self.read_pool[start].lock())",
    ];
    assert_eq!(
        lines, known,
        "the reader pool changed: compare this model with it, then correct the model and this list"
    );

    let file = "crates/helmroom-store/src/hygiene.rs";
    let part = ("pub fn refresh_planner_statistics", "fn verified_missing");
    let refresh = lines_with(file, part, &["lock()", "read_pool", "open_reader"]);
    let known = [
        "let conn = self.conn.lock();",
        "for reader in &self.read_pool {",
        "let fresh = self.open_reader()?;",
        "*reader.lock() = fresh;",
    ];
    assert_eq!(refresh, known, "how the pool is refreshed changed");
}
