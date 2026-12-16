//! The deleter in a child forked with no hooks at all (plan 37): a C-level `fork()`, as uWSGI's
//! workers get by default, runs none of Python's at-fork hooks, so the deleter isn't stopped and the
//! process generation doesn't change. The child inherits the slot holding its parent's thread, which
//! isn't in the child, and the deleter's queue and tickets, which are its parent's. The child must
//! not wait for a job its parent's thread had in hand, must start a deleter of its own for its own
//! cache's unlinks, and a hooked fork it makes later must not join its parent's deleter or
//! maintenance thread (on macOS that join crashed the child with `SIGTRAP`).
//!
//! Its own test binary, like `deleter_fork.rs`: the deleter is switched on process-wide here, and one
//! test means nothing else runs beside the fork.
// Tests set up and inspect directories directly; the plan 37 bans are for the library.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
// Windows has no fork().
#![cfg(unix)]
// One raw `fork()`, `waitpid()`, `kill()` and `_exit()`; the library itself denies unsafe code.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use diskcache_oxide_core::background::Maintenance;
use diskcache_oxide_core::fsio::{self, Call};
use diskcache_oxide_core::open::{Requested, Role};
use diskcache_oxide_core::ops::Value;
use diskcache_oxide_core::schema::MODE_BYTES;
use diskcache_oxide_core::spill::THRESHOLD;
use diskcache_oxide_core::store::{
    DEFAULT_CACHE_PAGES, DEFAULT_MAX_CONNECTIONS, DEFAULT_WAL_SIZE_LIMIT, OpenOptions, Store,
};
use diskcache_oxide_core::{deleter, gate};

const T: Duration = Duration::from_secs(5);
const STALL: Duration = Duration::from_millis(600);

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dco-unhooked-threads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Path, maintenance: Maintenance) -> Arc<Store> {
    Store::open(&OpenOptions {
        directory: dir.to_path_buf(),
        timeout: T,
        requested: Requested::default(),
        max_connections: DEFAULT_MAX_CONNECTIONS,
        cache_pages: DEFAULT_CACHE_PAGES,
        wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
        auto_checkpoint: false,
        role: Role::Plain,
        default_size_limit: 1 << 30,
        maintenance,
    })
    .expect("the store opens")
}

fn value_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .map(|path| {
            std::fs::read_dir(path)
                .map_or(0, |d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "val")).count())
        })
        .sum()
}

/// Sets `key` to a value in a file, then deletes it: one queued unlink.
fn set_and_delete(store: &Store, key: &str) {
    let big = vec![7_u8; THRESHOLD];
    store.set(T, key, Value::Bytes { mode: MODE_BYTES, data: &big }, None, 1.0).expect("the set");
    assert!(store.delete(T, key, 1.0).expect("the delete"));
}

/// Waits up to `limit` for `dir` to hold no value file, without helping: only a deleter thread can
/// make that happen (`wait_for_deletes` would unlink the files itself).
fn gone_by_itself(dir: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while value_files(dir) != 0 {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// What the child exits with: 0 when every check held, else the first that didn't.
const PARENTS_WAITED: i32 = 10;
const NO_THREAD: i32 = 11;
const NO_THREAD_AFTER_FORK: i32 = 12;
const PANICKED: i32 = 14;

#[test]
#[cfg_attr(miri, ignore = "forks")]
fn a_child_forked_without_hooks_runs_its_own_deleter_and_never_joins_its_parents_threads() {
    deleter::enable();
    // The parent's maintenance thread runs, and its deleter is part way through a stalled unlink when
    // the fork comes: that job is in the thread's hands, not in the queue the child inherits.
    let parents = Scratch::new("parent");
    let parent_store = open(&parents.0, Maintenance::DEFAULT);
    set_and_delete(&parent_store, "warm");
    assert!(parent_store.wait_for_deletes(Instant::now() + T), "the parent's deleter never ran");
    fsio::set_delay(Call::Remove, STALL);
    set_and_delete(&parent_store, "in-hand");
    std::thread::sleep(STALL / 3);
    let childs = Scratch::new("child");

    // SAFETY: no hook runs: this is the fork Python's at-fork hooks never see. The parent's other
    // threads are the harness (blocked), the deleter (inside a stalled unlink, holding no lock: only
    // atomics and the lock-free stack) and the maintenance thread, whose first turn comes a share of
    // its 5-minute interval after the open, so it's waiting, not inside a turn holding a level or a
    // SQLite mutex. If it ever were, the child could block in `open`, and the watchdog below turns
    // that into a failure, never a pass. The child runs its checks and `_exit`s without unwinding.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        let code = std::panic::catch_unwind(|| {
            fsio::set_delay(Call::Remove, Duration::ZERO);
            // The job the parent's thread had in hand never finishes here: nothing waits for it.
            let started = Instant::now();
            if !parent_store.wait_for_deletes(Instant::now() + Duration::from_secs(2)) || started.elapsed() > STALL {
                return PARENTS_WAITED;
            }
            // The child's own unlink is done by a thread of its own, not by a helping waiter.
            let store = open(&childs.0, Maintenance::OFF);
            set_and_delete(&store, "k");
            if !gone_by_itself(&childs.0, Duration::from_secs(3)) {
                return NO_THREAD;
            }
            // A hooked fork now stops the child's own deleter, and finds its parent's handles for
            // both threads: joining either would act on a thread this process doesn't have.
            gate::begin_fork();
            gate::end_fork_parent();
            set_and_delete(&store, "k");
            if !gone_by_itself(&childs.0, Duration::from_secs(3)) {
                return NO_THREAD_AFTER_FORK;
            }
            0
        })
        .unwrap_or(PANICKED);
        // SAFETY: ends the child without running the parent's destructors or the test harness.
        unsafe { libc::_exit(code) };
    }

    // A watchdog: a child stuck joining its parent's thread is killed and fails the test.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut status = 0;
    loop {
        // SAFETY: `pid` is this process's child; WNOHANG returns at once.
        let reaped = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
        if reaped == pid {
            break;
        }
        assert_eq!(reaped, 0, "waitpid failed");
        if Instant::now() > deadline {
            // SAFETY: as above.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &raw mut status, 0);
            }
            panic!("the child hung: a hooked fork in it waited for its parent's threads");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(libc::WIFEXITED(status), "the child died: status {status}");
    assert_eq!(libc::WEXITSTATUS(status), 0, "the child's check failed (see the codes above)");
    // The parent finishes its own queue.
    fsio::set_delay(Call::Remove, Duration::ZERO);
    assert!(parent_store.wait_for_deletes(Instant::now() + T));
    assert_eq!(value_files(&parents.0), 0);
}
