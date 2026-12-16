//! The deleter around a real fork (plan 37): stopped and joined first, so the fork waits for at most
//! the one unlink it had in hand; restarted in the parent, which then removes everything queued; and
//! in the child, which has no deleter and none of the parent's jobs, nothing is left to wait for.
//!
//! Its own test binary, like `streamed_fork.rs`: the deleter is switched on process-wide here, and one
//! test means nothing else runs beside the fork.
// Tests set up and inspect directories directly; the plan 37 bans are for the library.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
// Windows has no fork().
#![cfg(unix)]
// One raw `fork()`, `waitpid()` and `_exit()`; the library itself denies unsafe code.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
const STALL: Duration = Duration::from_millis(300);
const KEYS: usize = 4;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("dco-deleter-fork-{}", std::process::id()));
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

/// What the child exits with: 0 when every check held, else the first that didn't.
const WAITED: i32 = 10;
const REMOVED: i32 = 11;
const PANICKED: i32 = 14;

#[test]
#[cfg_attr(miri, ignore = "forks")]
fn the_deleter_stops_for_a_fork_and_the_parent_finishes_what_was_queued() {
    deleter::enable();
    let dir = Scratch::new();
    let store = Store::open(&OpenOptions {
        directory: dir.0.clone(),
        timeout: T,
        requested: Requested::default(),
        max_connections: DEFAULT_MAX_CONNECTIONS,
        cache_pages: DEFAULT_CACHE_PAGES,
        wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
        auto_checkpoint: false,
        role: Role::Plain,
        default_size_limit: 1 << 30,
        maintenance: diskcache_oxide_core::background::Maintenance::OFF,
    })
    .unwrap();
    let big = vec![5_u8; THRESHOLD];
    for i in 0..KEYS {
        store.set(T, format!("k{i}").as_str(), Value::Bytes { mode: MODE_BYTES, data: &big }, None, 1.0).unwrap();
    }
    assert_eq!(value_files(&dir.0), KEYS);

    // Every unlink stalls, so the deleter is mid-unlink when the fork comes, with more queued.
    fsio::set_delay(Call::Remove, STALL);
    let started = Instant::now();
    for i in 0..KEYS {
        assert!(store.delete(T, format!("k{i}").as_str(), 1.0).unwrap());
    }
    assert!(started.elapsed() < STALL, "a delete waited for its unlink: {:?}", started.elapsed());
    std::thread::sleep(STALL / 3);

    let forking = Instant::now();
    gate::begin_fork();
    let stopped_in = forking.elapsed();
    // SAFETY: the deleter was joined by `begin_fork`, and this test started no other thread, so the
    // child is single-threaded; it runs the hook and checks, then `_exit`s without unwinding.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        let code = std::panic::catch_unwind(|| {
            gate::end_fork_child();
            fsio::set_delay(Call::Remove, Duration::ZERO);
            // Nothing of the parent's to wait for: the child forgot its tickets.
            let waited = Instant::now();
            if !store.wait_for_deletes(Instant::now() + Duration::from_secs(2)) || waited.elapsed() > STALL {
                return WAITED;
            }
            // And it unlinked none of them: they're the parent's.
            if value_files(&dir.0) == 0 {
                return REMOVED;
            }
            0
        })
        .unwrap_or(PANICKED);
        // SAFETY: ends the child without running the test harness's exit path.
        unsafe { libc::_exit(code) };
    }
    gate::end_fork_parent();
    let mut status = 0;
    // SAFETY: `pid` is this process's child, waited for once.
    assert_eq!(unsafe { libc::waitpid(pid, &raw mut status, 0) }, pid);
    assert!(libc::WIFEXITED(status), "the child didn't exit: {status}");
    assert_eq!(libc::WEXITSTATUS(status), 0, "the child's check failed");

    assert!(stopped_in < STALL * 2, "the fork waited {stopped_in:?} for the deleter, more than its one unlink");
    fsio::set_delay(Call::Remove, Duration::ZERO);
    assert!(store.wait_for_deletes(Instant::now() + Duration::from_secs(5)), "the parent's deletes never finished");
    assert_eq!(value_files(&dir.0), 0, "the parent left files after the fork");
    assert_eq!(store.left_files(), 0);
    store.release_handle();
}
