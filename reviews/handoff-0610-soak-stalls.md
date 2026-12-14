# Handoff: two unexplained stalls in the 0.6.10 soak

You have about 10 minutes. Spend them hunting for one logic flaw or race in the code paths named below. Don't review the whole repo, and don't propose refactors. If you find nothing in your 10 minutes, say so; that is a useful answer.

The repo is diskcache-oxide: a Python disk cache with a Rust engine (`crates/diskcache-oxide-core/`), a PyO3 layer (`crates/diskcache-oxide-py/`), and SQLite storage. Commit under test: `fd96cc08` on `main`. The soak harness is `soak/soak.py` (orchestrator) and `soak/worker.py` (workers). Background on the fork design: `tests/DIVERGENCES.md` D-012 and D-027, and the module doc at the top of `crates/diskcache-oxide-core/src/gate.rs`.

## What we observed (facts, from a Mac mini, macOS 27.2, Python 3.14.10 and 3.14.10t)

Three 24-hour soaks of the 0.6.10 release candidate all failed on timing alone. Correctness was clean throughout: no duplicates, no unexcused losses, no failed forks, and no corrupt values.

### Symptom A: `durable` calls overrun by about 3.4 s

- A `durable` call (`set` or `add` on a cache opened with `durable=True`, `timeout=0.25`) took 3.3 to 3.6 s. The soak allows the budget plus 3.0 s. This happened about once every 2 to 2.5 hours, on both the GIL and free-threaded builds, often in several worker processes in the same second.
- Outside sampling (`sample <pid>`) at one such moment caught lane threads in two separate worker processes, each about 3 s inside a single kernel call: `open()` creating a value file (`spill::create_in`) or `unlink()`. Other threads in those processes were waiting on a pthread mutex (`__psynch_mutexwait`) or a Python lock.
- An independent probe ran outside the library: create, write and unlink a 4 KiB file every 100 ms in three unrelated directories. It stalled in all three directories in the same second as every overrun, but for only 1.1 to 2.1 s, against overruns of about 3.4 s. It also logged stalls of up to 2.2 s that caused no overrun at all. With no soak running, it saw no stalls.
- The overruns happen only when the soak's new stream lane runs (`Worker.stream_main`, `soak/worker.py:635`). That lane writes large values (most under 512 KiB, a few up to 3 MiB) to a different cache (`chaos/`), from different processes (`run` workers). Runs without that lane were clean: 3 h on the previous release and 6 h on this commit with the lane's thread removed.
- So a volume-wide filesystem stall of 1 to 2 s becomes a call of about 3.4 s. **The open question for A is where the extra 1.3 to 2.3 s comes from.**

### Symptom B: a 5 ms timed wait that never returned

- This happened once in 72 soak hours, in a short-lived `run` worker on 3.14.10 (the GIL build). Load thread 0 stopped and never moved again for its last 23 minutes; it had 10,738 heartbeats against about 41,000 for each of its three sibling threads, which kept running.
- faulthandler puts the thread at `soak/worker.py:472`, the pacing `self.stop.wait(delay)`, inside `threading.Condition.wait` → `waiter.acquire(True, timeout)`. The pacing logic (`worker.py:458-486`) keeps `delay` to about 5 ms.
- The native stack, 3,309 of 3,309 samples: `lock_PyThread_acquire_lock` → `_PyMutex_LockTimed` → `_PyParkingLot_Park` → `_pthread_cond_wait` → `__psynch_cvwait`. No frame from our extension is on that thread.
- The same process was doing streamed writes and reads (`ValueReader`), and forks while readers are held open (`stream_child`, `worker.py:774`). No matching CPython report turned up.
- **The open question for B is whether anything our extension does could leave a CPython timed lock wait in the parent process unable to wake.**

## Where to look

These are ranked for each symptom. Each entry names the specific thing worth checking.

### For A (a filesystem stall becomes a longer call)

1. **The fork gate's pending-fork path:** `crates/diskcache-oxide-core/src/gate.rs`, `begin_fork` (line 457), `quiescent` (485), `enter_shared_slow` (329), `wait_while_pending_until` (364), and `ForkGuard::finish` (829). Each lanes worker forks every 2 to 4 s (`forks_main`, `worker.py:1349`). A pending fork holds off new entries in the whole process until every in-flight level is released. Check whether any code holds a gate level across file I/O that can stall in the kernel: value-file create, unlink, or the value-directory sweep. The rules say only "bounded local work" may run under a level via `run_blocking`. Check whether something unbounded slips through, or whether a level is held longer than the rules intend.
2. **The order of locks around a spilled write:** `crates/diskcache-oxide-core/src/ops.rs`, `set_tagged` (455), `add_tagged` (495), `spill_if_large` (592), and `settle_with` (930); `store.rs`, `write_files` (1412) and `unlink` (1473); `spill.rs`, `create_in` (187), `create_new` (635), and `PendingFile::write_named` (119). The intent is that the value file is created before the write lock and the gate are taken, and replaced files are unlinked after both are released. Confirm that this holds on every path, including the held-transaction path in `write_files` (the `on_pinned` branch), culling (`cull`), and `add` when the key exists. Check whether any `unlink` runs while the store's `write_lock` or a gate level is held, because then one thread's 2 s kernel stall would stall every writer to that cache.
3. **The detached flag:** `crates/diskcache-oxide-py/src/lib.rs`, `detach` (186) and `detached_wait` (208). `detached_wait` trusts a thread-local `DETACHED` flag and, when it is set, waits without releasing the interpreter. Look for any path where the flag is true while the thread is in fact attached: a callback into Python inside `detach`, a panic unwinding past `Restore`, or nesting. A wait that runs attached on a GIL build blocks every Python thread in the process for the length of the wait.
4. **The fork hooks:** `lib.rs`, `_before_fork` (224), `_after_fork_in_parent` (241), and `_after_fork_in_child` (247). `begin_fork` runs detached, but the `fork()` syscall itself runs with the GIL held. The soak measured `os.fork()` taking up to 2.28 s. Check whether anything between the before-hook and the after-hook can extend the time all threads stay frozen.
5. **The soak's timing**, to rule out a measurement artefact: `soak/worker.py`, `timed` (1245), `durable_call` (1479), and `hog_main` (1466). `hog_main` holds a transaction on a cache for 0.6 s with `stop.wait` inside it. Check what a `durable` call's measured time includes, and whether the hog's held level plus a pending fork can stack on top of a kernel stall.

### For B (a timed wait in the parent that never wakes)

1. **Our pthread mutexes for SQLite:** `crates/diskcache-oxide-core/src/sqlite_mutex.rs`, one of only two modules allowed `unsafe`. Check for anything that could corrupt or reuse pthread or psynch state, or leave a mutex or condvar in a bad state across `fork()` in the parent: destroying a locked mutex, double init, wrong memory ordering, or use after free of a mutex the kernel still has waiters on.
2. **The lock-free stack:** `crates/diskcache-oxide-core/src/stack.rs`, the other `unsafe` module. Check for ABA, use after free, or memory reuse that could scribble on memory another thread is parked on.
3. **Mutexes that release the interpreter while waiting:** `crates/diskcache-oxide-py/src/cache/stream.rs`, the `lock_py_attached` calls at lines 405, 442, 611, 742 and 751 (`ValueReader` state). Check whether a reader held open across a fork, or closed on one thread while another reads, can leave a thread parked, or confuse the interpreter's thread state on a GIL build.
4. **Detach and attach across a fork:** `lib.rs`, `detach` (186), `detached_wait` (208), and `Python::attach(|py| py.detach(wait))`. Check whether a thread can be mid-`detach` when another thread forks, and whether that leaves CPython's GIL or parking-lot bookkeeping inconsistent in the parent.
5. **The soak's own pacing**, in case the bug is ours and not CPython's: `worker.py:458-486` and `pace` (214). Check whether `next_at` can run far ahead of `time.monotonic()`, which would make `delay` huge rather than 5 ms.

## Already ruled out, so don't spend time here

- **A full disk.** The rerun had 268 GiB free and failed the same way.
- **Spotlight indexing the soak directory.** A `.noindex` directory and `/private/tmp` stalled in the same second.
- **The value-file create code changing since the last release.** It is the same code, with no fsync anywhere on that path.
- **SQLite or `fsync` latency as the cause of A.** The stuck calls were in `open()` and `unlink()`, not in `fsync` or SQLite.

## What to send back

At most five findings, most likely first. For each one:

- **Location:** `file:line`.
- **Interleaving:** the exact order of events, as a short numbered sequence of thread steps.
- **Symptom explained:** A or B.
- **Confidence:** high, medium or low.

If a finding is a hunch you couldn't confirm in the time, label it as one. Don't send style or refactor suggestions.
