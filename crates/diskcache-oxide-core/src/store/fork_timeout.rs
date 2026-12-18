//! A pending fork can't outlast an operation's `timeout` (plan 09, step 1b): one test per call site.
//!
//! These use the global gate, which every core test shares, so a fork stays pending for well under a
//! second (other tests' `T` is 5 s, and `RELEASE_BUDGET` is 1 s) and each wait has a watchdog: the
//! wedge these tests pin hung `cargo test` for 28 minutes. A thread that holds a level here only ever
//! enters again reentrantly.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

use rusqlite::types::ValueRef;

use super::*;
use crate::ops::Value;
use crate::rows::{NewRow, Stored};
use crate::schema::MODE_BYTES;
use crate::spill;
use crate::testutil::{TempDir, one_global_fork_at_a_time};

const T: Duration = Duration::from_secs(5);
/// A call's timeout behind a fork.
const SHORT: Duration = Duration::from_millis(150);
/// How far past its deadline a call may return here, on a loaded machine.
const SLACK: Duration = Duration::from_millis(500);
const NOW: f64 = 1_000_000.0;

fn options(dir: &Path, timeout: Duration) -> OpenOptions {
    OpenOptions {
        directory: dir.to_path_buf(),
        timeout,
        requested: Requested::default(),
        max_connections: DEFAULT_MAX_CONNECTIONS,
        cache_pages: DEFAULT_CACHE_PAGES,
        wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
        auto_checkpoint: false,
        role: crate::open::Role::Plain,
        default_size_limit: crate::schema::DEFAULT_SIZE_LIMIT,
        maintenance: crate::background::Maintenance::OFF,
    }
}

fn open_store(dir: &Path) -> Arc<Store> {
    Store::open(&options(dir, T)).unwrap()
}

fn put(store: &Store, key: &str) {
    store
        .write(T, |w, _| {
            w.upsert(&NewRow {
                key: key.into(),
                mode: 2,
                value: Stored::Blob(b"v"),
                size: 1,
                store_time: 1.0,
                expire_time: None,
                tag: None,
            })
        })
        .unwrap();
}

/// Runs `body` on another thread with a fork pending, claimed by this thread, under a watchdog. The
/// fork ends however `body` went, so a failure here can't wedge the rest of the binary.
fn behind_a_fork<R: Send>(body: impl FnOnce() -> R + Send) -> R {
    gate::begin_fork();
    let (done, finished) = mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            let _ = done.send(body());
        });
        let result = finished.recv_timeout(T);
        gate::end_fork_parent();
        result.expect("the watchdog: a call behind a fork didn't return")
    })
}

/// Waits for what a thread behind this thread's fork reports, under a watchdog, and ends the fork
/// whichever way it went. A plain `join` here would hang on a regression: that thread waits for the
/// fork, and this one for that thread before it ends the fork.
fn end_fork_after<R>(finished: &mpsc::Receiver<R>) -> R {
    let result = finished.recv_timeout(T);
    gate::end_fork_parent();
    result.expect("the watchdog: a call behind a fork didn't return")
}

/// `call` fails with `Timeout { seconds: SHORT }` no earlier than `SHORT`, and not much later.
#[track_caller]
fn times_out<T: std::fmt::Debug>(call: impl FnOnce() -> Result<T>) {
    let started = Instant::now();
    let result = call();
    let took = started.elapsed();
    match result {
        Err(Error::Timeout { seconds }) => {
            assert!((seconds - SHORT.as_secs_f64()).abs() < 1e-9, "reported {seconds} s");
        }
        other => panic!("expected a timeout, got {other:?}"),
    }
    assert!(took >= SHORT, "gave up after {took:?}, before its deadline");
    assert!(took < SHORT + SLACK, "took {took:?}");
}

fn file_count(dir: &Path) -> usize {
    fn walk(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .filter_map(std::result::Result::ok)
                .map(|e| if e.path().is_dir() { walk(&e.path()) } else { 1 })
                .sum()
        })
    }
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| walk(&e.path()))
        .sum()
}

/// Open file descriptors on files inside `dir`, this process's. Unix only: Windows has handles, not
/// descriptors, and its locks belong to a handle, so the counts these tests make don't apply there.
#[cfg(unix)]
fn fds_inside(dir: &Path) -> usize {
    let dir = std::fs::canonicalize(dir).unwrap();
    if cfg!(target_os = "linux") {
        return std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter_map(|e| std::fs::read_link(e.path()).ok())
            .filter(|target| target.starts_with(&dir))
            .count();
    }
    let output = std::process::Command::new("lsof")
        .args(["-n", "-P", "-F", "n", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .filter(|path| Path::new(path).starts_with(&dir))
        .count()
}

/// Polls until `done`, for a state another test's fork can delay.
#[track_caller]
fn eventually(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + T;
    while !done() {
        assert!(Instant::now() < deadline, "never happened");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// `store` is the last owner of its store: a drain gives back what its deferrals retained. Polled, as
/// another test's drain can hold its own reference for a moment.
#[track_caller]
fn only_owner(store: &Arc<Store>) {
    eventually(|| Arc::strong_count(store) == 1);
}

/// Drains until `store`'s deferred releases are gone: another test's fork, whose end doesn't run the
/// drain as the Python hooks do, can have been the one that failed its try.
#[track_caller]
fn drained(store: &Store) {
    eventually(|| {
        drain_deferred_releases();
        store.deferred_releases.load(Ordering::SeqCst) == 0
    });
}

// -- the regression ------------------------------------------------------------------------------

/// The wedge on a real store: an operation stays inside its closure until another thread's call has
/// returned, and a fork claims in between. Before step 1b that call waited for the fork, the fork for
/// the operation, and the operation for that call.
#[test]
fn a_call_behind_a_fork_that_waits_for_its_caller_returns_and_the_cycle_clears() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-cycle");
    let store = open_store(tmp.path());
    put(&store, "k");

    let forked = Arc::new(AtomicBool::new(false));
    let (inside, entered) = mpsc::channel();
    let (claimed, wait_for_claim) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();

    let fork_thread = {
        let forked = Arc::clone(&forked);
        std::thread::spawn(move || {
            entered.recv().unwrap();
            let waiter = std::thread::spawn(move || {
                // Claimed once the flag is up, with begin_fork waiting for the operation's level.
                eventually(|| GATE.stats().pending);
                claimed.send(()).unwrap();
            });
            gate::begin_fork();
            forked.store(true, Ordering::Release);
            gate::end_fork_parent();
            waiter.join().unwrap();
        })
    };
    let other = {
        let store = Arc::clone(&store);
        std::thread::spawn(move || {
            wait_for_claim.recv().unwrap();
            let _ = result_tx.send(store.contains(SHORT, "k", NOW));
        })
    };

    let (received, forked_early) = store
        .read(T, |_| {
            let _ = inside.send(());
            let received = result_rx.recv_timeout(T);
            Ok((received, forked.load(Ordering::Acquire)))
        })
        .unwrap();
    let result = received.expect("the watchdog: the other thread's call waited for the fork");
    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    assert!(!forked_early, "the fork completed while the operation still held its level");
    fork_thread.join().unwrap();
    other.join().unwrap();
    assert!(forked.load(Ordering::Acquire), "the fork completes once the operation returns");
    assert!(store.contains(T, "k", NOW).unwrap(), "and a fresh operation succeeds");
}

// -- rows 1 to 3: opening ------------------------------------------------------------------------

#[test]
fn row_1_opening_a_new_directory_behind_a_fork_times_out() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-open-new");
    let dir = tmp.path().join("c");
    behind_a_fork(|| times_out(|| Store::open(&options(&dir, SHORT))));
    assert_eq!(open_store(&dir).handles(), 1, "and opens once the fork has ended");
}

#[test]
fn row_3_opening_an_open_directory_behind_a_fork_times_out_with_no_handle_claimed() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-open-lookup");
    let store = open_store(tmp.path());
    behind_a_fork(|| times_out(|| Store::open(&options(tmp.path(), SHORT))));
    assert_eq!(store.handles(), 1, "a timed-out lookup claimed a handle");
}

/// Stops the fork thread when dropped, so a failed assert can't leave it forking for good.
struct StopForks(Arc<AtomicBool>);
impl Drop for StopForks {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Row 2: an open beside a stream of forks succeeds, claims one handle and leaves no level behind.
/// That's all this pins. That one level covers the insert is the shape of `open_until`, where the
/// attempt returns its guard: no test here can tell it from a second entry that happened to get in.
#[test]
fn row_2_an_open_beside_forks_succeeds_and_leaves_no_level_behind() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-open-insert");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_forks = StopForks(Arc::clone(&stop));
    let fork_thread = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                gate::begin_fork();
                gate::end_fork_parent();
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    for i in 0..25 {
        let store = Store::open(&options(&tmp.path().join(format!("c{i}")), T)).unwrap();
        assert_eq!(store.handles(), 1);
        assert_eq!(GATE.own_depth(), 0, "the open kept a level");
        store.release_handle();
    }
    drop(stop_forks);
    fork_thread.join().unwrap();
}

/// `Cache(dir, size_limit=...)`: the lookup got in, then `join`'s write times out (here on the write
/// lock, while a fork arrives). Its failure path adds no wait, and the handle goes at the drain.
#[test]
fn row_5_a_failed_join_behind_a_fork_defers_its_release_and_adds_no_wait() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-join");
    let store = open_store(tmp.path());
    let token = store.write_lock.try_lock().unwrap();
    let budget = Duration::from_millis(400);
    let requested =
        Requested { size_limit: Some(7 << 20), cull_limit: None, eviction_policy: None, ..Requested::default() };
    let joiner = {
        let directory = tmp.path().to_path_buf();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = Store::open(&OpenOptions { requested, ..options(&directory, budget) });
            (result.map(|_| ()), started.elapsed())
        })
    };
    eventually(|| store.write_waiters() > 0);
    gate::begin_fork();
    let pending_in_time = store.write_waiters() > 0;
    let (result, took) = joiner.join().unwrap();
    let deferred = store.deferred_releases.load(Ordering::SeqCst);
    gate::end_fork_parent();
    drop(token);
    assert!(matches!(result, Err(Error::Timeout { seconds }) if (seconds - budget.as_secs_f64()).abs() < 1e-9));
    assert!(took < budget + SLACK, "the failure path waited: {took:?} on a {budget:?} budget");
    if pending_in_time {
        assert_eq!(deferred, 1, "the release wasn't deferred");
    }
    drained(&store);
    assert_eq!(store.handles(), 1, "the failed join's handle was released");
    assert_eq!(GATE.own_depth(), 0);
    only_owner(&store);
}

// -- row 4: reopening ----------------------------------------------------------------------------

#[test]
fn row_4_a_timed_out_reopen_leaves_the_handle_closed_and_uncounted() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-reopen");
    let store = open_store(tmp.path());
    store.release_handle();
    let closed = AtomicBool::new(true);
    behind_a_fork(|| {
        let deadline = Instant::now() + SHORT;
        let result = store
            .add_handle_until(deadline, crate::background::Maintenance::OFF, || closed.swap(false, Ordering::AcqRel));
        assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    });
    assert!(closed.load(Ordering::Acquire), "the handle was marked open");
    assert_eq!(store.handles(), 0, "a handle was counted");
    store
        .add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || {
            closed.swap(false, Ordering::AcqRel)
        })
        .unwrap();
    assert!(!closed.load(Ordering::Acquire));
    assert_eq!(store.handles(), 1);
    // Only the caller that flips the flag counts.
    store
        .add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || {
            closed.swap(false, Ordering::AcqRel)
        })
        .unwrap();
    assert_eq!(store.handles(), 1);
}

// -- row 5: closing ------------------------------------------------------------------------------

#[test]
fn row_5_a_release_behind_a_stuck_fork_defers_and_the_drain_finishes_it() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release");
    let store = open_store(tmp.path());
    put(&store, "k");
    let weak = Arc::downgrade(&store);
    #[cfg(unix)]
    assert!(fds_inside(tmp.path()) > 0);
    let budget = Duration::from_millis(100);
    behind_a_fork(move || {
        let started = Instant::now();
        store.release_handle_within(budget);
        let took = started.elapsed();
        assert!(took >= budget, "deferred after {took:?}");
        assert!(took < budget + SLACK, "took {took:?}");
        assert_eq!(store.handles(), 1, "the handle is still counted until the drain");
        assert_eq!(store.deferred_releases.load(Ordering::SeqCst), 1);
        // The last `Arc` this thread had goes here.
    });
    let store = weak.upgrade().expect("the store left the registry with a release still deferred");
    assert!(
        GATE.try_enter_shared().is_none_or(|gate| registry(&gate).iter().any(|w| w.ptr_eq(&weak))),
        "the store left the registry"
    );
    drained(&store);
    assert_eq!(store.handles(), 0);
    assert!(store.is_retired(), "the drain retired the store");
    assert!(store.pin.lock().unwrap().is_none(), "the drain closed the pin");
    let gate = GATE.enter_shared_blocking();
    assert_eq!(store.pool.idle(&gate), 0);
    drop(gate);
    #[cfg(unix)]
    assert_eq!(fds_inside(tmp.path()), 0, "D-018 holds once the release has drained");
    drop(store);
    eventually(|| weak.strong_count() == 0);
}

/// A `FanoutCache` close behind a stuck fork waits one release budget for all its shards, not one
/// per shard (plan 13, section 3), and every release is left for the drain.
#[test]
fn row_5_closing_eight_shards_behind_a_stuck_fork_waits_one_budget_for_all_of_them() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-close-shards");
    let stores: Vec<Arc<Store>> = (0..8).map(|i| open_store(&tmp.path().join(format!("{i:03}")))).collect();
    let budget = Duration::from_millis(100);
    let behind = stores.clone();
    behind_a_fork(move || {
        let started = Instant::now();
        super::shards::close_all_within(&behind.iter().collect::<Vec<_>>(), Some(budget), budget);
        let took = started.elapsed();
        assert!(took >= budget, "deferred after {took:?}");
        assert!(took < 2 * budget + SLACK, "took {took:?}: each shard waited on its own");
        for store in &behind {
            assert_eq!(store.handles(), 1, "still counted until the drain");
            assert_eq!(store.deferred_releases.load(Ordering::SeqCst), 1);
        }
    });
    for store in &stores {
        drained(store);
        assert_eq!(store.handles(), 0);
        assert!(store.is_retired());
    }
}

/// Each deferral retains the store once and the drain gives every one back, with a handle still open
/// and the store still working.
#[test]
fn row_5_a_drain_gives_back_every_deferral_on_a_store() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release-many");
    let store = open_store(tmp.path());
    let deferrals = 5;
    for _ in 0..deferrals {
        add_handle(&store);
    }
    behind_a_fork(|| {
        for _ in 0..deferrals {
            store.release_handle_within(Duration::from_millis(1));
        }
        assert_eq!(Arc::strong_count(&store), 1 + deferrals, "a deferred release retains the store");
    });
    drained(&store);
    assert_eq!(store.handles(), 1);
    only_owner(&store);
    put(&store, "k");
}

/// A store dropped between the drain and a new open is gone, so the open gets a store of its own.
#[test]
fn row_5_an_open_after_the_drain_and_the_last_drop_gets_a_new_store() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release-reopen");
    let store = open_store(tmp.path());
    put(&store, "k");
    let weak = Arc::downgrade(&store);
    behind_a_fork(move || store.release_handle_within(Duration::from_millis(1)));
    let store = weak.upgrade().unwrap();
    drained(&store);
    drop(store);
    eventually(|| weak.strong_count() == 0);
    let reopened = open_store(tmp.path());
    assert!(reopened.contains(T, "k", NOW).unwrap());
    assert_eq!(reopened.handles(), 1);
}

#[test]
fn row_5_a_release_beside_an_ordinary_fork_waits_it_out_and_defers_nothing() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release-ordinary");
    let store = open_store(tmp.path());
    gate::begin_fork();
    let releaser = {
        let store = Arc::clone(&store);
        std::thread::spawn(move || store.release_handle())
    };
    std::thread::sleep(Duration::from_millis(50));
    gate::end_fork_parent();
    releaser.join().unwrap();
    assert_eq!(store.deferred_releases.load(Ordering::SeqCst), 0, "an ordinary fork deferred a release");
    assert_eq!(store.handles(), 0);
    assert!(store.is_retired());
}

/// The deferrer's own try: with the fork already over, no hook is coming to drain this.
#[test]
fn row_5_a_deferrer_with_no_fork_pending_releases_for_itself() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release-own-try");
    let store = open_store(tmp.path());
    store.defer_release();
    assert_eq!(store.deferred_releases.load(Ordering::SeqCst), 0, "the deferrer left it for a drain nobody will run");
    assert_eq!(store.handles(), 0);
    assert!(store.is_retired());
    assert!(store.pin.lock().unwrap().is_none());
}

/// Deferrals on several threads at once, first racing each other's drains, then piling up behind a
/// pending fork for its drain: none waits on another, no release is lost or made twice, and every
/// store gets its owner back. The owners are a lock-free stack, so there is no lock for a deferrer
/// to find busy and give up on, keeping its store for good.
#[test]
fn row_5_concurrent_deferrals_leak_nothing_with_or_without_a_fork() {
    const THREADS: usize = 8;
    const ROUNDS: usize = 6;
    let _forks = one_global_fork_at_a_time();
    let dirs: Vec<TempDir> = (0..4).map(|_| TempDir::new("fork-release-many")).collect();
    let stores: Vec<Arc<Store>> = dirs.iter().map(|d| open_store(d.path())).collect();
    let defer_everywhere = |stores: &[Arc<Store>]| {
        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                let stores = stores.to_vec();
                std::thread::spawn(move || {
                    for _ in 0..ROUNDS {
                        for store in &stores {
                            store.defer_release();
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    };
    for fork_pending in [false, true] {
        for store in &stores {
            for _ in 0..THREADS * ROUNDS {
                add_handle(store);
            }
        }
        if fork_pending {
            gate::begin_fork();
        }
        let started = Instant::now();
        defer_everywhere(&stores);
        assert!(started.elapsed() < SLACK, "a deferral waited (fork pending: {fork_pending})");
        if fork_pending {
            gate::end_fork_parent();
        }
        for store in &stores {
            drained(store);
            assert_eq!(store.handles(), 1, "a release was lost or made twice (fork pending: {fork_pending})");
            only_owner(store);
        }
    }
}

#[test]
fn row_5_the_release_budget_is_a_flat_second() {
    assert_eq!(RELEASE_BUDGET, Duration::from_secs(1));
}

/// A fork ending just as the release is recorded: nothing is stranded, however it lands.
#[test]
fn row_5_a_deferral_racing_the_end_of_a_fork_is_never_stranded() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-release-race");
    let store = open_store(tmp.path());
    store.release_handle();
    for i in 0..30 {
        add_handle(&store);
        gate::begin_fork();
        let budget = Duration::from_millis(1);
        let releaser = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || store.release_handle_within(budget))
        };
        if i % 2 == 0 {
            std::thread::sleep(budget);
        }
        gate::end_fork_parent();
        drain_deferred_releases();
        releaser.join().unwrap();
        // The fork mutex keeps other forks out, so this needs no further drain. Either the fork was
        // pending at the deferrer's try, so the drain above saw the flag, or the try got in.
        assert_eq!(store.deferred_releases.load(Ordering::SeqCst), 0, "a deferred release was stranded");
        assert_eq!(store.handles(), 0);
        assert!(store.is_retired());
    }
    #[cfg(unix)]
    assert_eq!(fds_inside(tmp.path()), 0);
    only_owner(&store);
}

fn add_handle(store: &Store) {
    store.add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || true).unwrap();
}

// -- rows 6 and 7: reads -------------------------------------------------------------------------

#[test]
fn rows_6_and_7_a_read_behind_a_fork_times_out_and_gives_back_its_slot() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-read");
    let store = open_store(tmp.path());
    put(&store, "k");
    behind_a_fork(|| {
        times_out(|| store.contains(SHORT, "k", NOW));
        assert_eq!(store.slots.in_use(), 0, "the timed-out read kept its slot");
    });
    assert!(store.contains(T, "k", NOW).unwrap());
}

/// A read that leaves the fast path because the pool is full: the slot comes free partway through
/// its budget, so it times out at the gate in the full loop, not at the slot.
#[test]
fn row_7_the_full_loop_also_times_out() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-read-loop");
    let store = Store::open(&OpenOptions { max_connections: 1, ..options(tmp.path(), T) }).unwrap();
    let permit = store.slots.try_acquire(1).unwrap();
    gate::begin_fork();
    let fork_timeouts = GATE.stats().fork_timeouts;
    let (done, finished) = mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            times_out(|| store.len(SHORT));
            let _ = done.send(());
        });
        std::thread::sleep(SHORT / 3);
        drop(permit);
        end_fork_after(&finished);
    });
    // At least: a test not holding the fork mutex can time out behind this fork too.
    assert!(GATE.stats().fork_timeouts > fork_timeouts, "it timed out at the slot, not the gate");
    assert_eq!(store.slots.in_use(), 0);
}

fn big(data: &[u8]) -> Value<'_> {
    Value::Bytes { mode: MODE_BYTES, data }
}

/// Removes every value file under `dir`.
fn remove_value_files(dir: &Path) {
    fn walk(dir: &Path) {
        for entry in std::fs::read_dir(dir).unwrap().filter_map(std::result::Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path);
            } else {
                std::fs::remove_file(path).unwrap();
            }
        }
    }
    for entry in std::fs::read_dir(dir).unwrap().filter_map(std::result::Result::ok) {
        if entry.path().is_dir() {
            walk(&entry.path());
        }
    }
}

/// One budget across two forks and a missing file. The first read spends part of it behind fork A in
/// its slow path; a fresh `timeout` behind fork B would be twice the budget. `refuse`, which runs
/// between the first read and the file read with nothing held, starts fork B, so this can't race.
#[test]
fn get_with_stays_within_one_timeout_across_two_forks_and_a_missing_file() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-get-with");
    let store = open_store(tmp.path());
    let data = vec![b'x'; spill::THRESHOLD];
    store.set(T, "k", big(&data), None, NOW).unwrap();
    remove_value_files(tmp.path());

    let timeout = Duration::from_millis(600);
    let fork_a = Duration::from_millis(300);
    let (start_b, wait_for_b) = mpsc::channel();
    let (b_claimed, wait_for_claim) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    gate::begin_fork();
    {
        let store = Arc::clone(&store);
        std::thread::spawn(move || {
            let started = Instant::now();
            let asked = AtomicBool::new(false);
            let result = store.get_with(
                timeout,
                "k",
                NOW,
                |_| {
                    if !asked.swap(true, Ordering::SeqCst) {
                        start_b.send(()).unwrap();
                        wait_for_claim.recv().unwrap();
                    }
                    false
                },
                |_, _: ValueRef<'_>| Ok(()),
            );
            let _ = done.send((result, started.elapsed()));
        });
    }
    std::thread::sleep(fork_a);
    gate::end_fork_parent();
    wait_for_b.recv_timeout(T).expect("the first read never returned");
    gate::begin_fork();
    b_claimed.send(()).unwrap();
    let (result, took) = end_fork_after(&finished);
    assert!(matches!(result, Err(Error::Timeout { seconds }) if (seconds - timeout.as_secs_f64()).abs() < 1e-9));
    assert!(took >= timeout, "gave up after {took:?}");
    // A fresh timeout behind fork B would take fork_a + timeout, 900 ms.
    assert!(took + Duration::from_millis(50) < fork_a + timeout, "the second read got a fresh budget: {took:?}");
}

/// After a fast-path first read, the budget starts at the first missing file.
#[test]
fn get_with_starts_its_budget_at_the_first_missing_file_after_a_fast_path_read() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-get-with-fast");
    let store = open_store(tmp.path());
    let data = vec![b'x'; spill::THRESHOLD];
    store.set(T, "k", big(&data), None, NOW).unwrap();
    remove_value_files(tmp.path());
    let (start, wait_for_start) = mpsc::channel();
    let (claimed, wait_for_claim) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    {
        let store = Arc::clone(&store);
        std::thread::spawn(move || {
            let asked = AtomicBool::new(false);
            let result = store.get_with(
                SHORT,
                "k",
                NOW,
                |_| {
                    if !asked.swap(true, Ordering::SeqCst) {
                        start.send(()).unwrap();
                        wait_for_claim.recv().unwrap();
                    }
                    false
                },
                |_, _: ValueRef<'_>| Ok(()),
            );
            let _ = done.send(result);
        });
    }
    wait_for_start.recv_timeout(T).expect("the first read never returned");
    gate::begin_fork();
    let claim_time = Instant::now();
    claimed.send(()).unwrap();
    let result = end_fork_after(&finished);
    let took = claim_time.elapsed();
    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    // The budget starts at the missing file, which is after the claim.
    assert!(took >= SHORT, "gave up after {took:?}");
    assert!(took < SHORT + SLACK, "took {took:?}");
}

// -- row 8: writes -------------------------------------------------------------------------------

#[test]
fn row_8_a_write_behind_a_fork_times_out_and_gives_everything_back() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-write");
    let store = open_store(tmp.path());
    behind_a_fork(|| {
        times_out(|| store.set(SHORT, "k", Value::Int(1), None, NOW));
        assert_eq!(store.slots.in_use(), 0, "the timed-out write kept its slot");
        assert!(store.write_lock.try_lock().is_some(), "the timed-out write kept the write lock");
    });
    assert!(!store.contains(T, "k", NOW).unwrap());
    assert!(store.set(T, "k", Value::Int(1), None, NOW).unwrap());
}

#[test]
fn row_8_a_spilled_write_behind_a_fork_discards_its_file() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-write-spill");
    let store = open_store(tmp.path());
    let data = vec![b'x'; spill::THRESHOLD];
    behind_a_fork(|| {
        times_out(|| store.set(SHORT, "k", big(&data), None, NOW));
        assert_eq!(file_count(tmp.path()), 0, "the timed-out write left its value file");
        assert!(store.write_lock.try_lock().is_some(), "the timed-out write kept the write lock");
    });
}

// -- row 9: checkpoints --------------------------------------------------------------------------

#[test]
fn row_9_a_checkpoint_behind_a_fork_returns_false_at_its_deadline_and_starts_no_backoff() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-checkpoint");
    let store = open_store(tmp.path());
    put(&store, "k");
    behind_a_fork(|| {
        let started = Instant::now();
        assert!(!store.checkpoint(SHORT).unwrap(), "it can't have checkpointed beside a fork");
        let took = started.elapsed();
        assert!(took >= SHORT, "gave up after {took:?}");
        assert!(took < SHORT + SLACK, "took {took:?}");
    });
    let stats = store.wal_stats();
    assert_eq!(stats.fork_pending, 1, "{stats:?}");
    assert_eq!(stats.busy, 0, "a fork counted as WAL contention: {stats:?}");
    assert!(!store.wal.in_backoff(), "an ordinary fork started the backoff");
    assert!(store.checkpoint(T).unwrap());
}

/// Writers queued behind a fork hold the write lock, so a checkpoint times out there: still the fork.
#[test]
fn row_9_a_checkpoint_timing_out_on_the_write_lock_behind_a_fork_counts_as_the_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-checkpoint-lock");
    let store = open_store(tmp.path());
    let token = store.write_lock.try_lock().unwrap();
    behind_a_fork(|| assert!(!store.checkpoint(SHORT).unwrap()));
    let stats = store.wal_stats();
    assert_eq!((stats.fork_pending, stats.busy), (1, 0), "{stats:?}");
    assert!(!store.wal.in_backoff());
    // With no fork, the same wait is contention.
    assert!(!store.checkpoint(SHORT).unwrap());
    let stats = store.wal_stats();
    assert_eq!((stats.fork_pending, stats.busy), (1, 1), "{stats:?}");
    drop(token);
}

#[test]
fn row_9_the_automatic_checkpoint_never_waits_behind_a_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-auto-checkpoint");
    let store = Store::open(&OpenOptions {
        wal_size_limit: crate::wal::MIN_SIZE_LIMIT,
        auto_checkpoint: false,
        ..options(tmp.path(), T)
    })
    .unwrap();
    // A reader's open snapshot keeps the WAL from resetting under the burst.
    let reader = crate::sqlite::open(&open::db_path(tmp.path())).unwrap();
    reader.execute_batch("BEGIN; SELECT count(*) FROM cache;").unwrap();
    let data = vec![b'x'; 2 << 10];
    for i in 0..1024 {
        store.set(T, &format!("k{i}"), Value::Bytes { mode: MODE_BYTES, data: &data }, None, NOW).unwrap();
    }
    reader.execute_batch("ROLLBACK").unwrap();
    assert!(store.wal_bytes() > crate::wal::MIN_SIZE_LIMIT, "the WAL has to be over the limit");
    behind_a_fork(|| {
        let started = Instant::now();
        store.maybe_checkpoint(started + T);
        assert!(started.elapsed() < SLACK, "it waited behind the fork");
    });
    let stats = store.wal_stats();
    assert_eq!((stats.fork_pending, stats.busy), (1, 0), "{stats:?}");
    assert!(!store.wal.in_backoff());
}

// -- row 10: nowait ------------------------------------------------------------------------------

#[test]
fn row_10_nowait_writes_skip_at_once_behind_a_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-nowait");
    let store = open_store(tmp.path());
    store.set(T, "k", Value::Int(1), None, NOW).unwrap();
    let hit = store.get_with(T, "k", NOW, |_| false, |_, _| Ok(())).unwrap().unwrap();
    behind_a_fork(|| {
        let started = Instant::now();
        assert_eq!(store.delete_version_nowait(hit.version), crate::ops::VersionDelete::Skipped);
        assert!(store.write_nowait(|_| Ok(())).is_none());
        assert!(started.elapsed() < SLACK, "it waited behind the fork");
    });
    assert!(store.contains(T, "k", NOW).unwrap());
}

// -- rows 11 to 14: held transactions ------------------------------------------------------------

/// A fork stuck on the hold this thread owns: `check` runs on this thread once it's pending, and the
/// hold ends whatever `check` did.
fn with_a_fork_stuck_on_a_hold(store: &Arc<Store>, check: impl FnOnce()) {
    let held = store.begin_hold(T).unwrap();
    let forked = Arc::new(AtomicBool::new(false));
    let fork_thread = {
        let forked = Arc::clone(&forked);
        std::thread::spawn(move || {
            gate::begin_fork();
            forked.store(true, Ordering::Release);
            gate::end_fork_parent();
        })
    };
    eventually(|| GATE.stats().pending);
    check();
    assert!(!forked.load(Ordering::Acquire), "the fork didn't wait for the hold");
    held.finish(true).unwrap();
    fork_thread.join().unwrap();
    assert!(forked.load(Ordering::Acquire));
}

/// On another thread, reporting to this one through a channel, so this thread (which owns the hold
/// the fork waits for) never depends on it without a limit.
fn on_another_thread<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    finished.recv_timeout(T).expect("the watchdog: a call behind a fork didn't return")
}

#[test]
fn row_11_a_non_owner_gets_a_deadline_and_the_owner_is_unaffected() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-pinned");
    let store = open_store(tmp.path());
    let other = Arc::clone(&store);
    with_a_fork_stuck_on_a_hold(&store, move || {
        // The owner's operations run inside its transaction, past the fork.
        put(&other, "inside");
        assert!(other.contains(T, "inside", NOW).unwrap());
        let reader = Arc::clone(&other);
        on_another_thread(move || times_out(|| reader.contains(SHORT, "inside", NOW)));
        put(&other, "still-inside");
    });
    assert!(store.contains(T, "still-inside", NOW).unwrap());
}

#[test]
fn rows_12_and_13_begin_hold_behind_a_fork_is_a_timeout_not_a_false_nesting() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-begin-hold");
    let store = open_store(tmp.path());
    let other_store = open_store(&tmp.path().join("other"));
    let owner = Arc::clone(&store);
    with_a_fork_stuck_on_a_hold(&store, move || {
        // A real one is still reported, past the fork.
        assert!(matches!(owner.begin_hold(T), Err(Error::NestedTransaction)));
        // Not nested, on a store whose write lock is free: it reaches the gate and times out there.
        let other = Arc::clone(&other_store);
        on_another_thread(move || {
            let result = other.begin_hold(SHORT);
            assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
            assert!(other.write_lock.try_lock().is_some(), "a timed-out hold kept the write lock");
        });
    });
}

// -- ending a held transaction behind its owner's fork (plan 12, step 3a) --------------------------

/// Ends the pending fork this thread claimed, as the parent, when dropped, so a failed assert can't
/// leave it claimed for the rest of the binary.
struct EndsTheFork;
impl Drop for EndsTheFork {
    fn drop(&mut self) {
        gate::end_fork_parent();
    }
}

/// How ending a held transaction on another thread went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndBy {
    /// `finish(true)`.
    Commit,
    /// Dropping it, as a GC finalizer does.
    Drop,
}

/// Ends `held` on another thread, by `by`, and reports how long that took and what it returned.
fn end_on_another_thread(held: HeldTransaction, by: EndBy) -> mpsc::Receiver<(Duration, Result<()>)> {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let result = match by {
            EndBy::Commit => held.finish(true),
            EndBy::Drop => {
                drop(held);
                Ok(())
            }
        };
        let _ = done.send((started.elapsed(), result));
    });
    finished
}

/// A commit gives up at the transaction's timeout and a drop at once, and neither waits longer.
#[track_caller]
fn parked_in_time(by: EndBy, (took, result): (Duration, Result<()>)) {
    match by {
        EndBy::Commit => {
            assert!(matches!(result, Err(Error::Timeout { seconds }) if (seconds - SHORT.as_secs_f64()).abs() < 1e-9));
            assert!(took >= SHORT, "gave up after {took:?}, before its deadline");
            assert!(took < SHORT + SLACK, "took {took:?}");
        }
        EndBy::Drop => {
            result.unwrap();
            assert!(took < SHORT, "a drop waited {took:?} behind the fork");
        }
    }
}

/// Drains until `store`'s write lock is free: another test's drain may be the one that ends it.
#[track_caller]
fn drained_until_unlocked(store: &Store) {
    eventually(|| {
        drain_deferred_releases();
        store.write_lock.try_lock().is_some()
    });
}

/// An end from another thread while the owner (this thread) forks: that fork doesn't wait for the
/// transaction, so the end can't get in. It's parked with nothing released, and the drain at the end
/// of the fork rolls it back.
#[test]
fn an_end_elsewhere_during_the_owners_fork_is_parked_and_rolled_back_at_the_forks_end() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-end");
    let store = open_store(tmp.path());
    for by in [EndBy::Commit, EndBy::Drop] {
        let held = store.begin_hold(SHORT).unwrap();
        put(&store, "k");
        gate::begin_fork(); // Returns at once: the only level is this thread's own.
        let fork = EndsTheFork;
        let report = end_on_another_thread(held, by).recv_timeout(T).expect("the watchdog: the end never returned");
        parked_in_time(by, report);
        assert!(store.write_lock.try_lock().is_none(), "{by:?}: a parked end released the write lock");
        assert!(store.held_by_this_thread(), "{by:?}: a parked transaction stopped being its owner's");
        assert_eq!(GATE.own_depth(), 0, "{by:?}: a parked end kept its share's gate level");
        drop(fork);
        drained_until_unlocked(&store);
        assert!(!store.held_by_this_thread(), "{by:?}: still held after the drain");
        assert_eq!(GATE.own_depth(), 0, "{by:?}: the transaction's gate level leaked");
        only_owner(&store);
        assert!(!store.contains(T, "k", NOW).unwrap(), "{by:?}: a parked end committed");
        put(&store, "after"); // Nothing is left holding the write lock or the file.
        assert!(store.contains(T, "after", NOW).unwrap());
    }
}

/// The deadlock gate model 19 pins: the owner's fork ends without a drain (the end was recorded
/// after its after-fork hook looked), and another thread then forks. That fork isn't the owner's,
/// so a parked end that kept its share's level would hold it up for good, with only a drain at its
/// own end to release it. A parked end gives the level up, so the fork returns, and its drain rolls
/// the transaction back.
#[test]
fn a_parked_end_never_holds_up_a_later_fork_by_another_thread() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-third");
    let store = open_store(tmp.path());
    let held = store.begin_hold(SHORT).unwrap();
    put(&store, "k");
    gate::begin_fork();
    let fork = EndsTheFork;
    let report =
        end_on_another_thread(held, EndBy::Drop).recv_timeout(T).expect("the watchdog: the end never returned");
    parked_in_time(EndBy::Drop, report);
    assert_eq!(GATE.own_depth(), 0, "a parked end kept its share's gate level");
    drop(fork); // The owner's fork ends, with no drain.
    let (forked, returned) = mpsc::channel();
    std::thread::spawn(move || {
        gate::begin_fork();
        let _ = forked.send(());
        gate::end_fork_parent();
        drain_deferred_releases(); // That fork's after-fork hook.
    });
    returned.recv_timeout(T).expect("a later fork by another thread waited for a parked end");
    drained_until_unlocked(&store);
    assert!(!store.held_by_this_thread());
    only_owner(&store);
    assert!(!store.contains(T, "k", NOW).unwrap(), "a parked end committed");
}

/// Between the park and the drain the transaction is still the owner's: its writes land in it, and
/// roll back with it.
#[test]
fn the_owners_writes_between_the_park_and_the_drain_stay_inside_and_roll_back() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-owner-writes");
    let store = open_store(tmp.path());
    let held = store.begin_hold(SHORT).unwrap();
    put(&store, "before");
    gate::begin_fork();
    let fork = EndsTheFork;
    let report = end_on_another_thread(held, EndBy::Commit).recv_timeout(T).expect("the watchdog");
    parked_in_time(EndBy::Commit, report);
    assert_eq!(GATE.own_depth(), 0, "a parked end kept its share's gate level");
    put(&store, "meanwhile"); // The owner, between its hooks: inside the transaction, past the fork.
    assert!(store.held_by_this_thread());
    assert!(store.contains(T, "meanwhile", NOW).unwrap(), "the owner's write went elsewhere");
    let reader = Arc::clone(&store);
    let seen = on_another_thread(move || {
        // Behind the fork with no level, so it can't look; once the fork ends it sees nothing.
        reader.contains(SHORT, "meanwhile", NOW)
    });
    assert!(matches!(seen, Err(Error::Timeout { .. })), "{seen:?}");
    drop(fork);
    drained_until_unlocked(&store);
    assert!(!store.held_by_this_thread());
    assert!(!store.contains(T, "before", NOW).unwrap(), "the write before the park committed");
    assert!(!store.contains(T, "meanwhile", NOW).unwrap(), "the owner's write after the park committed");
}

/// The owner writes while a THIRD thread's fork is pending, after its own parked end was recorded
/// and its own fork ended with no drain. It holds no level, so the write waits at the gate like
/// anyone's. Two orderings are legitimate, and which one a run takes depends on whether the owner
/// gets back in between that fork's end and its after-fork drain:
/// - the owner's `on_pinned` succeeds first, and the write joins the doomed transaction, which the
///   drain then rolls back (so "meanwhile" is gone);
/// - otherwise the write takes the normal path, waits for the write lock its own parked end holds,
///   and commits on its own after the drain (so "meanwhile" survives).
///
/// Neither loses a write silently by design: the owner is inside its `with` block, and the
/// transaction's `__exit__` reports one that didn't commit (`TransactionAborted`, step 3c; 3a
/// doesn't expose that outcome, so it isn't asserted here). Either way a write made before the park
/// is rolled back, and nothing is left holding the lock, a gate level or a parked end.
#[test]
fn the_owner_writing_behind_a_third_threads_fork_either_commits_alone_or_rolls_back_with_the_end() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-owner-third");
    let store = open_store(tmp.path());
    let held = store.begin_hold(SHORT).unwrap();
    put(&store, "before");
    gate::begin_fork();
    let fork = EndsTheFork;
    let report = end_on_another_thread(held, EndBy::Commit).recv_timeout(T).expect("the watchdog");
    parked_in_time(EndBy::Commit, report);
    drop(fork); // The owner's fork ends, with no drain: the parked end is still recorded.
    let (forked, claimed) = mpsc::channel();
    let third = std::thread::spawn(move || {
        gate::begin_fork();
        let _ = forked.send(());
        std::thread::sleep(SHORT);
        gate::end_fork_parent();
        drain_deferred_releases(); // That fork's after-fork hook.
    });
    claimed.recv_timeout(T).expect("the third fork never claimed");
    let started = Instant::now();
    put(&store, "meanwhile"); // Waits behind the third fork: this thread holds no level.
    assert!(started.elapsed() >= SHORT / 2, "the write didn't wait behind the fork: {:?}", started.elapsed());
    third.join().unwrap();
    drained_until_unlocked(&store);
    assert!(!store.held_by_this_thread(), "still held after the drain");
    assert_eq!(GATE.own_depth(), 0, "the transaction's gate level leaked");
    only_owner(&store);
    assert!(!store.contains(T, "before", NOW).unwrap(), "the write before the park committed");
    assert!(DEFERRED_ENDS.take_all().is_empty(), "a parked end was stranded");
    assert!(store.write_lock.try_lock().is_some(), "the write lock leaked");
    // Either it committed on its own after the drain or it rolled back with the transaction: both are
    // consistent, so "meanwhile" isn't asserted.
}

/// A parked end drained in a "child": the transaction's connection is from another generation, so
/// the drain forgets it rather than ending it, and releases the rest. The real thing forks, which
/// core's tests can't: here the connection's generation is moved on by hand, as a child sees it.
#[test]
fn a_parked_end_drained_in_a_child_forgets_the_connection_and_releases_the_rest() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-child");
    let store = open_store(tmp.path());
    let held = store.begin_hold(SHORT).unwrap();
    put(&store, "k");
    gate::begin_fork();
    let fork = EndsTheFork;
    let report = end_on_another_thread(held, EndBy::Drop).recv_timeout(T).expect("the watchdog");
    parked_in_time(EndBy::Drop, report);
    assert_eq!(GATE.own_depth(), 0, "a parked end kept its share's gate level");
    {
        let gate = GATE.try_enter_shared().expect("the forking thread is refused");
        let mut slot = store.pinned.lock().unwrap();
        let PinnedSlot::Here(pinned) = &mut *slot else { panic!("the parked transaction's slot moved") };
        pinned.generation = gate::generation().wrapping_add(1);
        drop(slot);
        drop(gate);
    }
    assert!(!store.held_by_this_thread(), "a transaction from another generation still counts");
    drop(fork);
    drained_until_unlocked(&store);
    assert_eq!(GATE.own_depth(), 0, "the transaction's gate level leaked");
    only_owner(&store);
    let gate = GATE.enter_shared_blocking();
    assert_eq!(store.pool.idle(&gate), 0, "the inherited connection was given back to the pool");
    drop(gate);
    assert!(!store.pinned_active.load(Ordering::Acquire), "the slot still says it's held");
}

/// The owner forks from inside one of the transaction's own operations, and a drop elsewhere parks.
/// The drain at the end of that fork runs on the owner, still inside the operation, so the end is
/// abandoned to the operation, as a drop there would be, and rolls back when it returns.
#[test]
fn a_drain_that_finds_the_slot_lent_to_the_drainer_abandons_the_end_to_the_operation() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-park-lent");
    let store = open_store(tmp.path());
    let held = store.begin_hold(SHORT).unwrap();
    put(&store, "k");
    let mut held = Some(held);
    let abandons = ABANDONS.load(Ordering::SeqCst);
    let (report, locked) = store
        .read(T, |_| {
            // A pickle hook calling `os.fork()`, with the transaction's connection lent to it.
            gate::begin_fork();
            let fork = EndsTheFork;
            let held = held.take().expect("read runs once on the held connection");
            let report = end_on_another_thread(held, EndBy::Drop).recv_timeout(T).expect("the watchdog");
            drop(fork);
            // As the after-fork hook does, on this thread, inside the operation. Another test's drain
            // may have got there first: either way the end is abandoned to this operation.
            eventually(|| {
                drain_deferred_releases();
                matches!(&*store.pinned.lock().unwrap(), PinnedSlot::Lent { abandoned: Some(_), .. })
            });
            Ok((report, store.write_lock.try_lock().is_none()))
        })
        .unwrap();
    parked_in_time(EndBy::Drop, report);
    // Only `abandon` counts: a drain by another thread would leave the end to the operation another way.
    assert!(ABANDONS.load(Ordering::SeqCst) > abandons, "the drain didn't take the EndInsideOperation path");
    assert!(locked, "an abandoned end released the write lock before its operation returned");
    assert!(store.write_lock.try_lock().is_some(), "the operation didn't release the write lock");
    assert!(!store.held_by_this_thread());
    assert_eq!(GATE.own_depth(), 0, "the transaction's gate level leaked");
    only_owner(&store);
    assert!(!store.contains(T, "k", NOW).unwrap(), "an abandoned transaction committed");
}

// -- rows 16 and 17: drops -----------------------------------------------------------------------

// Unix only: all it checks is a descriptor count, which Windows doesn't have.
#[cfg(unix)]
#[test]
fn row_16_a_pin_dropped_behind_a_fork_leaks_its_fd_and_closes_nothing() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-pin");
    let store = open_store(tmp.path());
    let db_path = open::db_path(tmp.path());
    let gate = GATE.enter_shared_blocking();
    let (pin, _) = open_pin(&gate, &db_path).unwrap();
    drop(gate);
    let (pin_tx, pin_rx) = mpsc::channel();
    pin_tx.send(pin).unwrap();
    let dir = tmp.path();
    behind_a_fork(move || {
        // Counted here, since claiming the fork closes the idle connections.
        let before = fds_inside(dir);
        drop(pin_rx.recv().unwrap());
        assert_eq!(fds_inside(dir), before, "the pin was closed outside the gate");
    });
    store.release_handle();
}

#[test]
fn row_17_a_pool_dropped_behind_a_fork_is_closed_by_that_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-pool");
    let store = open_store(tmp.path());
    // A pool with one idle connection on a file of its own, dropped while a fork waits for a level.
    let gate = GATE.enter_shared_blocking();
    let pool = Pool::new(&gate, 2, store.file_id);
    let pooled = pool.checkout(&gate, || open::connect(tmp.path(), T)).unwrap();
    pool.checkin(&gate, pooled);
    let weak_idle = pool.idle(&gate);
    assert_eq!(weak_idle, 1);
    store.release_handle();
    #[cfg(unix)]
    let baseline = fds_inside(tmp.path());
    #[cfg(unix)]
    assert!(baseline > 0, "the pool's connection is open");
    let (dropped, wait_for_drop) = mpsc::channel::<()>();
    let fork_thread = std::thread::spawn(|| {
        gate::begin_fork();
        gate::end_fork_parent();
    });
    eventually(|| GATE.stats().pending);
    let drop_thread = std::thread::spawn(move || {
        drop(pool);
        dropped.send(()).unwrap();
    });
    wait_for_drop.recv_timeout(T).expect("the watchdog: dropping a pool waited for a fork");
    drop_thread.join().unwrap();
    #[cfg(unix)]
    assert_eq!(fds_inside(tmp.path()), baseline, "the pool closed a connection outside the gate");
    // This thread's level is what the fork was waiting for.
    drop(gate);
    fork_thread.join().unwrap();
    #[cfg(unix)]
    assert_eq!(fds_inside(tmp.path()), 0, "the fork didn't close the dropped pool's connection");
}

// -- held_by_this_thread -------------------------------------------------------------------------

#[test]
fn held_by_this_thread_means_this_thread_on_this_store() {
    let tmp = TempDir::new("held-by");
    let (one, other) = (open_store(&tmp.path().join("one")), open_store(&tmp.path().join("other")));
    put(&one, "k");
    assert!(!one.held_by_this_thread(), "no transaction at all");
    let held = one.begin_hold(T).unwrap();
    assert!(one.held_by_this_thread());
    // The fast path a `FanoutCache` tests first: never false while this thread holds one.
    assert!(Store::any_held_in_process(), "the process-wide count missed this thread's transaction");
    assert!(!other.held_by_this_thread(), "a transaction on another store doesn't count");
    // Inside one of the transaction's own operations too, where its connection is lent out.
    one.read(T, |_| {
        assert!(one.held_by_this_thread(), "inside its own operation");
        assert!(Store::any_held_in_process(), "inside its own operation");
        Ok(())
    })
    .unwrap();
    std::thread::scope(|s| {
        s.spawn(|| assert!(!one.held_by_this_thread(), "another thread's transaction doesn't count"));
        // Process-wide: another thread sees the count too (it only says "check").
        s.spawn(|| assert!(Store::any_held_in_process(), "the count is per thread"));
    });
    held.finish(true).unwrap();
    assert!(!one.held_by_this_thread(), "ended");
}

#[test]
fn held_by_this_thread_never_waits_behind_a_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("held-by-fork");
    let store = open_store(tmp.path());
    let held = store.begin_hold(T).unwrap();
    let (claimed, claim) = mpsc::channel();
    let (end, ended) = mpsc::channel::<()>();
    let behind = &store;
    std::thread::scope(|s| {
        // The fork waits for the held level, so it stays pending for as long as this test needs.
        s.spawn(|| {
            gate::begin_fork();
            gate::end_fork_parent();
        });
        s.spawn(move || {
            eventually(|| GATE.stats().pending);
            // No level on this thread, so the try fails, and it says "not held" without waiting.
            let started = Instant::now();
            let _ = claimed.send((behind.held_by_this_thread(), started.elapsed()));
            let _ = ended.recv_timeout(T);
        });
        let seen = claim.recv_timeout(T);
        // The owner still gets through, reentrantly.
        let owner = store.held_by_this_thread();
        let _ = end.send(());
        // Before any assert: the fork can't end, or this scope return, until the level goes.
        held.finish(true).unwrap();
        let (seen, took) = seen.expect("the watchdog: held_by_this_thread didn't return");
        assert!(owner, "the owner, behind its own hold's fork");
        assert!(!seen);
        assert!(took < SHORT, "took {took:?}");
    });
}

// -- step 2b: mid-round ----------------------------------------------------------------------------

/// A fork that arrives after the round's first try. A peer's snapshot makes every try wait out its
/// window, so without the stop a round takes at least all the windows, and with it the fork waits
/// for the try under way. Timing only decides whether an attempt counts: a fork that came before
/// the round entered the gate, or after it ended busy, goes round again; a descheduled round can't
/// fail it.
#[test]
fn a_fork_arriving_mid_round_stops_the_tries_and_counts_as_fork_pending() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-mid-round");
    let store = open_store(tmp.path());
    put(&store, "k0");
    let peer = crate::sqlite::open(&open::db_path(tmp.path())).unwrap();
    peer.execute_batch("BEGIN; SELECT count(*) FROM cache;").unwrap();
    put(&store, "k1");
    let window = lockwait::ATTACHED_WINDOW;
    let all_windows = window * crate::wal::TRUNCATE_TRIES;
    let mut stopped_mid_round = 0;
    // Rounds a loaded machine schedules late don't count, so there are plenty: three that do are enough.
    for _ in 0..200 {
        let (done, finished) = mpsc::channel();
        let (outcome, took) = std::thread::scope(|s| {
            let store = &store;
            s.spawn(move || {
                let started = Instant::now();
                let outcome = store.checkpoint_once(started + T);
                let _ = done.send((outcome, started.elapsed()));
            });
            std::thread::sleep(window * 2);
            gate::begin_fork();
            end_fork_after(&finished)
        });
        match outcome {
            crate::wal::Outcome::ForkPending if took >= window && took < all_windows => stopped_mid_round += 1,
            crate::wal::Outcome::ForkPending => {} // Stopped at the gate, or the fork came on the last try.
            crate::wal::Outcome::Busy => assert!(took >= all_windows, "stopped after {took:?} and called it busy"),
            other => panic!("{other:?}"),
        }
        if stopped_mid_round >= 3 {
            break;
        }
    }
    assert!(stopped_mid_round >= 3, "only {stopped_mid_round} rounds stopped for a fork");
    peer.execute_batch("ROLLBACK").unwrap();
}

/// A reader in another process that outlasts a few windows doesn't fail the round: a floor on what
/// the tries wait in all, so lowering the count fails this every run. The WAL starts empty, so the
/// reader is on lock 0 and PASSIVE copies nothing: all the round's time is windows. A round that
/// loses to a late release, or starts late, goes round again.
#[test]
fn a_reader_that_outlasts_a_few_windows_doesnt_fail_the_round() {
    const HOLD: Duration = Duration::from_millis(14);
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("store-wal-outlast");
    let store = open_store(tmp.path());
    put(&store, "k0");
    let mut outcomes = Vec::new();
    // One round that outlasts the reader is enough, and a lowered count fails every round, so the
    // extra rounds only absorb a loaded machine's late wake-ups (20 failed 5 runs in 20 under load).
    for _ in 0..100 {
        assert!(matches!(store.checkpoint_once(Instant::now() + T), crate::wal::Outcome::Done));
        let peer = crate::sqlite::open(&open::db_path(tmp.path())).unwrap();
        peer.execute_batch("BEGIN; SELECT count(*) FROM cache;").unwrap();
        put(&store, "k1");
        let (outcome, started, released) = std::thread::scope(|s| {
            let started = Instant::now();
            let release = s.spawn(move || {
                std::thread::sleep(HOLD);
                peer.execute_batch("ROLLBACK").unwrap();
                Instant::now()
            });
            let outcome = store.checkpoint_once(started + T);
            (outcome, started, release.join().unwrap())
        });
        assert!(released.duration_since(started) >= HOLD);
        let done = matches!(outcome, crate::wal::Outcome::Done);
        outcomes.push(done);
        if done {
            return;
        }
    }
    panic!("the round never outlasted the reader: {outcomes:?}");
}

/// Plan 28: background maintenance never waits behind a fork. Its turn, its reads and its writes
/// are all refused at once while one is pending, and work again after it.
#[test]
fn background_maintenance_is_refused_behind_a_fork() {
    let _forks = one_global_fork_at_a_time();
    let tmp = TempDir::new("fork-background");
    let store = open_store(tmp.path());
    put(&store, "k");
    // A turn that began before the fork: its calls refuse while the fork is pending.
    let early = store.begin_background_turn().unwrap();
    let refused = behind_a_fork(|| {
        let started = Instant::now();
        let refused = store.begin_background_turn().is_none();
        let read = early.read(|_| Ok(())).is_none();
        let write = early.write_files(|_, _| Ok(Changed::unchanged(()))).is_none();
        (refused, read, write, started.elapsed())
    });
    assert!(refused.0 && refused.1 && refused.2, "{refused:?}");
    assert!(refused.3 < SHORT, "refused at once, not after a wait: {:?}", refused.3);
    assert!(early.read(|_| Ok(())).is_some(), "the turn's calls go again after the fork");
    drop(early);
    assert!(store.begin_background_turn().is_some());
    store.release_handle();
}

// Plan 32: a database this process inherited an open connection to can't be used here at all.

#[test]
fn an_unusable_store_refuses_reads_writes_holds_and_opens_and_other_stores_work() {
    let (tmp, other_tmp) = (TempDir::new("unusable"), TempDir::new("unusable-other"));
    let (store, other) = (open_store(tmp.path()), open_store(other_tmp.path()));
    put(&store, "k");
    let rows = |s: &Store| {
        s.read(T, |c| {
            c.query_row("SELECT COUNT(*) FROM cache", [], |r| r.get::<_, i64>(0)).map_err(|e| Error::from_sqlite(e, T))
        })
    };
    let write = |s: &Store| s.write(T, |_, _| Ok(()));
    let unusable = store.unusable_for_test();
    assert!(matches!(rows(&store), Err(Error::Unusable)), "a read");
    assert!(matches!(write(&store), Err(Error::Unusable)), "a write");
    assert!(store.write_nowait(|_| Ok(())).is_none(), "an opportunistic write is skipped");
    assert!(matches!(store.begin_hold(T), Err(Error::Unusable)), "a transaction");
    assert!(matches!(store.checkpoint(T), Err(Error::Unusable)), "a checkpoint");
    assert!(matches!(store.check_usable(), Err(Error::Unusable)));
    assert!(store.is_poisoned(), "background maintenance skips it");
    // A second handle on the same directory: refused before it is counted or connects.
    let handles = store.settled_handles();
    assert!(matches!(Store::open(&options(tmp.path(), T)), Err(Error::Unusable)));
    assert_eq!(store.settled_handles(), handles, "no handle was claimed");
    assert!(
        matches!(crate::layout::read_format(tmp.path(), T, Instant::now() + T), Ok(Some(_))),
        "answered from the open store"
    );
    // Other files are untouched.
    put(&other, "k");
    assert_eq!(rows(&other).unwrap(), 1);
    // Nothing was leased: the scan a later fork runs would find no connection out.
    let gate = GATE.enter_shared_blocking();
    assert_eq!(store.pool.checked_out(&gate), 0);
    drop(gate);
    drop(unusable);
    assert_eq!(rows(&store).unwrap(), 1, "the guard only lasts for the test");
}

#[test]
fn a_fresh_open_of_an_unusable_file_is_refused_before_it_connects() {
    let tmp = TempDir::new("unusable-fresh");
    let store = open_store(tmp.path());
    let id = store.file_id;
    store.release_handle();
    only_owner(&store);
    drop(store);
    // No store in this process has the file now, so an open takes the slow path.
    let unusable = crate::poison::unusable_for_test(id);
    assert!(matches!(Store::open(&options(tmp.path(), T)), Err(Error::Unusable)));
    assert!(matches!(crate::layout::read_format(tmp.path(), T, Instant::now() + T), Err(Error::Unusable)));
    #[cfg(unix)]
    assert_eq!(fds_inside(tmp.path()), 0, "no connection was left open");
    drop(unusable);
    open_store(tmp.path()).release_handle();
}

#[test]
fn a_connection_given_back_between_the_fork_hooks_is_closed_not_kept_idle() {
    let _forks = one_global_fork_at_a_time();
    let (tmp, late_tmp) = (TempDir::new("fork-between"), TempDir::new("fork-between-late"));
    let store = open_store(tmp.path());
    put(&store, "k");
    let idle = |s: &Store| {
        let gate = GATE.try_enter_shared().expect("the forking thread, or no fork");
        (s.pool.idle(&gate), s.pool.checked_out(&gate))
    };
    assert_eq!(idle(&store), (1, 0));
    gate::begin_fork();
    assert_eq!(idle(&store), (0, 0), "the before-fork hook closed the idle connection");
    // Another library's before-fork hook, running after ours on the forking thread: it reads,
    // writes, and opens a cache of its own.
    store.read(T, |_| Ok(())).unwrap();
    put(&store, "between");
    let late = open_store(late_tmp.path());
    put(&late, "k");
    let between = (idle(&store), idle(&late));
    gate::end_fork_parent();
    assert_eq!(between, ((0, 0), (0, 0)), "nothing left for a child to inherit");
    // Back to normal once the fork has ended.
    store.read(T, |_| Ok(())).unwrap();
    put(&late, "after");
    assert_eq!((idle(&store), idle(&late)), ((1, 0), (1, 0)));
    assert_eq!(
        store
            .read(T, |c| c
                .query_row("SELECT COUNT(*) FROM cache", [], |r| r.get::<_, i64>(0))
                .map_err(|e| Error::from_sqlite(e, T)))
            .unwrap(),
        2
    );
}

// Plan 32, D5: VACUUM and the checkpoint after it share one budget.

#[test]
fn vacuum_gives_its_checkpoint_what_is_left_of_the_one_budget() {
    let tmp = TempDir::new("vacuum-budget");
    let store = Store::open(&options(tmp.path(), T)).unwrap();
    put(&store, "k");
    let budget = Duration::from_millis(800);
    let held_for = Duration::from_millis(450);
    // Another process's write transaction makes VACUUM wait for over half the budget.
    let writer = open::connect(tmp.path(), T).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    // And a reader's snapshot keeps the checkpoint after it busy until its deadline.
    let reader = open::connect(tmp.path(), T).unwrap();
    reader.execute_batch("BEGIN; SELECT COUNT(*) FROM cache;").unwrap();
    let started = Instant::now();
    let took = std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(held_for);
            writer.execute_batch("COMMIT").unwrap();
        });
        let result = store.vacuum(budget);
        (result, started.elapsed())
    });
    reader.execute_batch("COMMIT").unwrap();
    let (result, took) = took;
    result.unwrap();
    assert!(took >= held_for, "VACUUM didn't wait for the other writer: {took:?}");
    // A fresh budget for the checkpoint would end at `held_for + budget`, 1.25 s.
    assert!(took < budget + Duration::from_millis(250), "the checkpoint got a budget of its own: {took:?}");
    store.release_handle();
}

/// Gemini's review of plan 32, M1: a handle closed in a process that can't use the file stays
/// closed. It used to be claimed first, with a new pin opened on the file, and only then refused.
#[test]
fn a_closed_handle_on_an_unusable_store_stays_closed_and_opens_no_pin() {
    let tmp = TempDir::new("unusable-reopen");
    let store = open_store(tmp.path());
    put(&store, "k");
    let empty = tmp.path().join("ab");
    std::fs::create_dir(&empty).unwrap();
    let unusable = store.unusable_for_test();
    store.release_handle();
    assert!(store.is_retired());
    assert!(empty.exists(), "the release swept the parent's directory");
    store.sweep_value_dirs(Duration::ZERO);
    assert!(empty.exists(), "a sweep ran on a cache this process can't use");
    let claimed = std::cell::Cell::new(false);
    let joined = store.add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || {
        claimed.set(true);
        true
    });
    assert!(matches!(joined, Err(Error::Unusable)), "{joined:?}");
    assert!(!claimed.get(), "the handle was marked open");
    assert!(store.is_retired() && store.settled_handles() == 0, "the store was revived");
    drop(unusable);
    store.add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || true).unwrap();
    store.sweep_value_dirs(Duration::ZERO);
    assert!(!empty.exists());
    store.release_handle();
}
