//! The deleter (plan 37): one thread per process that unlinks the value files a caller's write
//! replaced or removed, so the caller never waits on the volume, or on the interpreter, for them.
//!
//! An unlink is microseconds of work, but on a caller's thread it must run with the interpreter
//! released (a stalled volume held `unlink` for up to 2 s, `crate::fsio`), and on a GIL build winning
//! the interpreter back afterwards costs a busy process one switch interval or several: a one-file
//! `delete` measured 27 ms p50 against four spinning threads. So `unlink` on a caller's thread only
//! pushes a job; this thread does the unlinks.
//!
//! - **On only under Python** ([`enable`], from the module's init). The core's own tests keep
//!   synchronous unlinks; a test of this module turns it on for its own thread.
//! - **Inline on NATIVE threads** (the maintenance thread, this one): they hold no interpreter.
//! - **Tickets.** Each store's [`Deletes`] counts the jobs pushed for it and the jobs done, so a
//!   caller that needs its store's files gone (`wait`) waits only for those, from before it asked,
//!   and helps: it takes what is queued and unlinks it itself.
//! - **Stopped for every fork**, as the maintenance thread is (Michael, 2026-11-13; see
//!   `background::worker`): `CPython` warns on `os.fork()` in a process with more than one thread. The
//!   thread checks the stop between files and puts back what it hadn't reached; the fork's end starts
//!   it again in the parent. The child drops the queue (the parent unlinks those files) and forgets
//!   every store's tickets. Its handle lives in a slot locked only under a shared gate level, tagged
//!   with the process generation and pid (`background::worker::Started`), so a child never inherits
//!   it held and never joins its parent's thread. A child forked with no hooks at all (a C-level
//!   `fork()`) gets the same reset on its first call here (`catch_up`), since no hook ran it.
//! - **Bounded.** Past [`MAX_QUEUED`] queued paths, and when the thread can't be started, a caller
//!   unlinks inline, released, as it did before this module.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::background::worker::Started;
use crate::gate::{self, GATE};
use crate::stack::TakeAllStack;
use crate::store::Store;

const NAME: &str = "diskcache-oxide-deleter";

/// Queued paths past which a caller unlinks its own inline instead: the queue's bound, and on a
/// volume that stalls every unlink, the worst case is the behaviour before this module.
pub const MAX_QUEUED: usize = 10_000;

/// A store's deletes: jobs pushed and done (the tickets a `wait` reads), and the files its unlinks
/// couldn't remove.
#[derive(Debug, Default)]
pub struct Deletes {
    pushed: AtomicU64,
    done: AtomicU64,
    left: AtomicU64,
    /// The process generation of the last push: tickets from another generation are a fork's
    /// parent's, never paid here, and count as settled even if the child's reset missed this store.
    generation: AtomicU64,
}

impl Deletes {
    /// Value files this store's unlinks couldn't remove: on Windows, another program still holding
    /// one after about 50 ms of retries, or any other failed unlink. Each is left with no row until
    /// `check(fix=True)`. Counts a queued file once the deleter has tried it.
    #[must_use]
    pub fn left(&self) -> u64 {
        self.left.load(Ordering::Relaxed)
    }

    /// Whether every job pushed for this store is done.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.done.load(Ordering::Acquire) >= self.pushed.load(Ordering::Acquire)
            || self.generation.load(Ordering::Acquire) != gate::generation()
    }

    /// In a fork's child: no ticket from the parent is waited for. Its jobs aren't in this process.
    pub(crate) fn forget(&self) {
        self.pushed.store(self.done.load(Ordering::Acquire), Ordering::Release);
    }
}

/// One store's paths to unlink.
struct Job {
    paths: Vec<PathBuf>,
    deletes: Arc<Deletes>,
}

static JOBS: TakeAllStack<Job> = TakeAllStack::new();

/// Paths pushed and not yet tried.
static QUEUED: AtomicUsize = AtomicUsize::new(0);

static ENABLED: AtomicBool = AtomicBool::new(false);

/// The process whose queue and tickets these are: 0 until the first call. A different pid means a
/// fork whose child-side reset never ran (no hooks), so the first call in it runs that reset.
static OWNER: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
crate::sync::thread_local! {
    /// A test that turns the deleter on for its own thread only.
    static ENABLED_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The running thread, and the process it was started in. Locked only under a shared gate level, so a
/// fork (which takes the gate exclusively) never finds it held.
static THREAD: Mutex<Option<Started>> = Mutex::new(None);

/// Forks in progress that stopped the thread. While it's above zero the thread stops at its next
/// file and nothing starts a new one.
static STOPPED_FOR_FORK: AtomicUsize = AtomicUsize::new(0);

static SPAWN_FAILURES: AtomicU64 = AtomicU64::new(0);
static PANICS: AtomicU64 = AtomicU64::new(0);

/// Turns the deleter on for the process. The Python module calls it at import.
pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

/// Tests: the deleter on for the calling thread only.
#[cfg(test)]
pub(crate) fn enable_here() {
    ENABLED_HERE.with(|on| on.set(true));
}

fn enabled() -> bool {
    #[cfg(test)]
    if ENABLED_HERE.with(std::cell::Cell::get) {
        return true;
    }
    ENABLED.load(Ordering::Acquire)
}

/// Times the thread couldn't be started, and jobs that panicked (both counted, neither fatal).
#[must_use]
pub fn failures() -> (u64, u64) {
    (SPAWN_FAILURES.load(Ordering::Relaxed), PANICS.load(Ordering::Relaxed))
}

/// Unlinks `paths`, a store's value files that no row names any more: inline on a NATIVE thread,
/// with the deleter off or its queue full; otherwise queued for the deleter, and this returns at
/// once. Either way `deletes` counts what couldn't be removed.
pub(crate) fn unlink(paths: Vec<PathBuf>, deletes: &Arc<Deletes>) {
    if paths.is_empty() {
        return;
    }
    catch_up();
    if gate::is_native() || !enabled() || QUEUED.load(Ordering::Relaxed).saturating_add(paths.len()) > MAX_QUEUED {
        let left = crate::fsio::batch(|| unlink_now(&paths, || false).0);
        deletes.left.fetch_add(left, Ordering::Relaxed);
        return;
    }
    QUEUED.fetch_add(paths.len(), Ordering::AcqRel);
    // The ticket before the job, so a waiter that reads it waits for a job that exists or will.
    deletes.generation.store(gate::generation(), Ordering::Release);
    deletes.pushed.fetch_add(1, Ordering::AcqRel);
    JOBS.push(Job { paths, deletes: Arc::clone(deletes) });
    wake();
}

/// Waits, released and holding no gate level, until nothing is outstanding for `deletes` (every job
/// pushed for its store is done), unlinking that store's queued jobs itself meanwhile and putting
/// other stores' back. Returns whether it settled by `deadline`, which every unlink it makes here
/// respects: what can outlast it is one unlink in hand, the deleter's or its own.
pub(crate) fn wait(deletes: &Arc<Deletes>, deadline: Instant) -> bool {
    debug_assert_eq!(GATE.own_depth(), 0, "a wait for deletes under a gate level could deadlock a fork");
    catch_up();
    let past = || Instant::now() >= deadline;
    gate::run_blocking(|| {
        loop {
            if deletes.settled() {
                return true;
            }
            for job in JOBS.take_all().into_iter().rev() {
                if Arc::ptr_eq(&job.deletes, deletes) && !past() {
                    run_job(job, past);
                } else {
                    JOBS.push(job);
                }
            }
            if deletes.settled() {
                return true;
            }
            if past() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    })
}

/// Waits, released, until nothing is queued for any store, unlinking what is queued itself
/// meanwhile: for the private test hook and the package's `atexit`. Returns whether the queue
/// emptied by `deadline`. Under a gate level it doesn't wait (see `wait`) and says so.
pub fn wait_all(deadline: Instant) -> bool {
    catch_up();
    if GATE.own_depth() > 0 {
        return QUEUED.load(Ordering::Acquire) == 0;
    }
    gate::run_blocking(|| {
        loop {
            let past = || Instant::now() >= deadline;
            for job in JOBS.take_all().into_iter().rev() {
                if past() {
                    JOBS.push(job);
                } else {
                    run_job(job, past);
                }
            }
            if QUEUED.load(Ordering::Acquire) == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    })
}

/// Unlinks each path until `stop` says to stop (checked before each). Returns how many it couldn't
/// remove and the index of the first it didn't try (`paths.len()` when it tried them all).
fn unlink_now(paths: &[PathBuf], stop: impl Fn() -> bool) -> (u64, usize) {
    let mut left = 0;
    let mut blocked: Vec<&Path> = Vec::new();
    let mut tried = paths.len();
    for (i, path) in paths.iter().enumerate() {
        if stop() {
            tried = i;
            break;
        }
        match crate::fsio::remove_file(path) {
            Ok(()) => {}
            Err(e) if crate::os_error::is_sharing_violation(&e) => blocked.push(path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => left += 1,
        }
    }
    // One budget for the whole job: a `clear()` over many held files waits about 50 ms, not 50 ms
    // for each.
    if !blocked.is_empty() {
        for (_, e) in crate::os_error::retry_sharing_violations_each(&blocked, |path| crate::fsio::remove_file(path)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                left += 1;
            }
        }
    }
    (left, tried)
}

/// Runs one job. A job `stop` cuts short goes back on the stack with what it hadn't tried, keeping
/// its ticket; a job that panics is done, with its files counted as left.
fn run_job(job: Job, stop: impl Fn() -> bool) {
    let Job { paths, deletes } = job;
    let count = paths.len();
    if let Ok((left, tried)) = catch_unwind(AssertUnwindSafe(|| unlink_now(&paths, &stop))) {
        deletes.left.fetch_add(left, Ordering::Relaxed);
        QUEUED.fetch_sub(tried, Ordering::AcqRel);
        if tried < count {
            JOBS.push(Job { paths: paths[tried..].to_vec(), deletes });
        } else {
            deletes.done.fetch_add(1, Ordering::AcqRel);
        }
    } else {
        PANICS.fetch_add(1, Ordering::Relaxed);
        deletes.left.fetch_add(count as u64, Ordering::Relaxed);
        QUEUED.fetch_sub(count, Ordering::AcqRel);
        deletes.done.fetch_add(1, Ordering::AcqRel);
    }
}

/// Wakes the thread, or starts it. Behind a pending fork it does nothing: the fork's end starts it.
/// When it can't be started, this caller unlinks everything queued, released.
fn wake() {
    if STOPPED_FOR_FORK.load(Ordering::Acquire) > 0 {
        return;
    }
    let Some(gate) = GATE.try_enter_shared() else { return };
    let mut slot = THREAD.lock().unwrap_or_else(PoisonError::into_inner);
    // Again under the slot: a fork's stop that counted itself after the check above takes the slot
    // after this, so a thread started here would be one it never joins.
    if stopping() {
        return;
    }
    if let Some(started) = &*slot
        && started.is_ours()
        && !started.handle.is_finished()
    {
        started.handle.thread().unpark();
        return;
    }
    // A finished thread's handle is dropped; one from the parent of an unhooked fork is forgotten.
    drop(slot.take().and_then(Started::forget_if_foreign));
    if let Ok(handle) = std::thread::Builder::new().name(NAME.into()).spawn(run) {
        *slot = Some(Started::here(handle));
        return;
    }
    SPAWN_FAILURES.fetch_add(1, Ordering::Relaxed);
    *slot = None;
    drop(slot);
    drop(gate);
    crate::fsio::batch(|| {
        for job in JOBS.take_all().into_iter().rev() {
            run_job(job, || false);
        }
    });
}

fn stopping() -> bool {
    STOPPED_FOR_FORK.load(Ordering::Acquire) > 0
}

fn run() -> u64 {
    gate::mark_native_thread();
    let tid = crate::background::worker::os_tid();
    while !stopping() {
        let jobs = JOBS.take_all();
        if jobs.is_empty() {
            // `unpark` before this `park` leaves a token, so a push between the take and here isn't
            // missed.
            std::thread::park();
            continue;
        }
        // Oldest first.
        let mut jobs = jobs.into_iter().rev();
        for job in jobs.by_ref() {
            if stopping() {
                JOBS.push(job);
                break;
            }
            run_job(job, stopping);
        }
        for job in jobs {
            JOBS.push(job);
        }
    }
    tid
}

/// The before-fork hook, beside the maintenance thread's stop: stops the thread and waits for it to
/// end, so `CPython` counts no thread of ours. The wait is for the one unlink in progress. With the
/// interpreter released, as the rest of the hook runs.
pub(crate) fn stop_for_fork() {
    STOPPED_FOR_FORK.fetch_add(1, Ordering::AcqRel);
    // Taken under a level, as the slot's rule says. Behind another thread's fork, that fork's stop
    // has it.
    let Some(gate) = GATE.try_enter_shared() else { return };
    let taken = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take().and_then(Started::forget_if_foreign);
    drop(gate);
    if let Some(started) = taken
        && started.is_ours()
    {
        started.handle.thread().unpark();
        crate::background::worker::wait_until_reaped(started.handle.join().unwrap_or(0));
    }
}

/// The after-fork hook, in the parent (`child` false) and in the child. The parent starts the thread
/// again if anything is queued. The child, which has no deleter and none of the parent's jobs in
/// hand, drops the queue and forgets every store's tickets.
pub(crate) fn resume_after_fork(child: bool) {
    if child {
        OWNER.store(std::process::id(), Ordering::Release);
        reset_in_child();
        return;
    }
    if STOPPED_FOR_FORK.fetch_sub(1, Ordering::AcqRel) != 1 {
        // Another fork is still in progress: its end starts the thread.
        return;
    }
    if QUEUED.load(Ordering::Acquire) > 0 {
        wake();
    }
}

/// The child's side of a fork: the queue and every ticket are the parent's (its jobs, and the ones its
/// thread had in hand, aren't in this process), so they're dropped, and nothing waits for them.
fn reset_in_child() {
    drop(JOBS.take_all());
    QUEUED.store(0, Ordering::Release);
    STOPPED_FOR_FORK.store(0, Ordering::Release);
    if let Some(gate) = GATE.try_enter_shared() {
        let stores = Store::all_in_registry(&gate);
        for store in &stores {
            store.deletes().forget();
        }
        drop(stores);
    }
}

/// Runs [`reset_in_child`] in a child no fork hook reached, on its first call here: without it, jobs
/// the parent's thread had in hand at the fork would count as outstanding in the child forever, and
/// every `close()`, `clear()` and `check()` there would wait out its deadline. One `getpid` a call.
fn catch_up() {
    let pid = std::process::id();
    let owner = OWNER.load(Ordering::Acquire);
    if owner != pid && OWNER.compare_exchange(owner, pid, Ordering::AcqRel, Ordering::Acquire).is_ok() && owner != 0 {
        reset_in_child();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(dir: &Path, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|i| {
                let path = dir.join(format!("{i}.val"));
                std::fs::write(&path, b"v").unwrap();
                path
            })
            .collect()
    }

    #[test]
    fn a_queued_unlink_is_done_once_waited_for() {
        let tmp = crate::testutil::TempDir::new("deleter-queued");
        // A thread of its own: the switch is per thread in tests.
        let dir = tmp.path().to_path_buf();
        std::thread::spawn(move || {
            enable_here();
            let deletes = Arc::new(Deletes::default());
            let paths = files(&dir, 5);
            unlink(paths.clone(), &deletes);
            assert!(wait(&deletes, Instant::now() + Duration::from_secs(5)));
            assert!(deletes.settled());
            assert!(paths.iter().all(|p| !p.exists()), "a waited-for file is still there");
            assert_eq!(deletes.left(), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn off_or_on_a_native_thread_it_unlinks_inline() {
        let tmp = crate::testutil::TempDir::new("deleter-inline");
        let deletes = Arc::new(Deletes::default());
        // Off: this test thread never turned it on.
        let paths = files(tmp.path(), 2);
        unlink(paths.clone(), &deletes);
        assert!(paths.iter().all(|p| !p.exists()));
        let dir = tmp.path().to_path_buf();
        std::thread::spawn(move || {
            enable_here();
            gate::mark_native_thread();
            let deletes = Arc::new(Deletes::default());
            let paths = files(&dir, 2);
            unlink(paths.clone(), &deletes);
            assert!(paths.iter().all(|p| !p.exists()), "a native thread queued its unlinks");
            assert!(deletes.settled());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn past_the_bound_a_caller_unlinks_its_own_inline() {
        let tmp = crate::testutil::TempDir::new("deleter-bound");
        let dir = tmp.path().to_path_buf();
        std::thread::spawn(move || {
            enable_here();
            let deletes = Arc::new(Deletes::default());
            let mut paths = files(&dir, 3);
            // Names that don't exist pad the job past the bound without making files.
            paths.extend((0..MAX_QUEUED).map(|i| dir.join(format!("missing-{i}.val"))));
            unlink(paths, &deletes);
            assert!(deletes.settled(), "a job past the bound was queued");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_file_that_cant_be_removed_is_counted_as_left() {
        let tmp = crate::testutil::TempDir::new("deleter-left");
        let dir = tmp.path().to_path_buf();
        std::thread::spawn(move || {
            enable_here();
            let deletes = Arc::new(Deletes::default());
            // A non-empty directory where a file should be: `unlink` fails with something other
            // than NotFound on every platform.
            let blocker = dir.join("full.val");
            std::fs::create_dir(&blocker).unwrap();
            std::fs::write(blocker.join("inside"), b"x").unwrap();
            unlink(vec![blocker.clone()], &deletes);
            assert!(wait(&deletes, Instant::now() + Duration::from_secs(5)));
            assert_eq!(deletes.left(), 1);
            assert!(blocker.exists());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_child_forgets_the_parents_tickets() {
        let deletes = Arc::new(Deletes::default());
        deletes.generation.store(gate::generation(), Ordering::Release);
        deletes.pushed.store(3, Ordering::Release);
        deletes.done.store(1, Ordering::Release);
        assert!(!deletes.settled());
        deletes.forget();
        assert!(deletes.settled());
        assert!(wait(&deletes, Instant::now()));
        // And a ticket from another generation is a parent's even when no reset reached it.
        deletes.pushed.store(9, Ordering::Release);
        assert!(!deletes.settled());
        deletes.generation.store(gate::generation().wrapping_add(1), Ordering::Release);
        assert!(deletes.settled());
    }
}
