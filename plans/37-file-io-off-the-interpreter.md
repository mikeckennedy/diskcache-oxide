# Plan 37: value-file I/O off the interpreter and out of the unbudgeted path

Status: reviewed once by the-rust-architect (2026-12-14: ready with changes, all folded in; see the Log). Michael's decision the same day: fix this before the next release. It lands in 0.6.10, which is still unreleased (`Cargo.toml` stays at 0.6.10), and plan 36's gate starts over on the commit that finishes this plan. Michael settled its three open questions the same day (see Decided by Michael).

## Why

Plan 36's release gate failed three 24-hour soaks on timing alone. `durable` `set` and `add` calls took 3.3 to 3.6 s against a 0.25 s budget plus the soak's 3.0 s allowance. It happened about once every 2 to 2.5 hours, and only while the soak's stream lane was loading the volume. The investigation (plan 36's Log, 2026-12-09 to 2026-12-14) and two outside reviews (`reviews/handoff-0610-soak-stalls.md`) found the mechanism:

- Under that load, the APFS volume stalls metadata calls (`open(O_CREAT)`, `rename`, `unlink`) for 1 to 2.2 s, for every process on it. An outside probe saw it in three unrelated directories at once, and never on an idle machine.
- A spilled write makes several file calls that no lock or budget accounts for, and some of them run **attached to the interpreter**. A thread stuck attached in the kernel holds the GIL on 3.14, so every other thread in the process waits that long to reattach. On 3.14t it holds up the stop-the-world before a fork, which freezes every thread. So one sibling's stall lands on top of a call's own.
- Astra reproduced both paths with injected delays of 1.45 to 1.85 s per syscall:
  - A `set` whose create stalls while a sibling's attached one-file unlink stalls: 3.309 s on 3.14, 1.656 s on 3.14t, and 3.311 s on 3.14t with a fork landing during the unlink.
  - An `add` that stalls at create, times out behind a held transaction, then stalls again in `discard`: 3.357 s on 3.14 and 3.360 s on 3.14t.
  - Both take 0.251 s without the delays.

The code is unchanged since 0.5.9. The stream lane only made the volume's stalls long enough to show it. It still matters for 0.6.10, because 0.6.10's streamed values put exactly that kind of load on users' disks.

## Where caller threads touch the filesystem today

Lines are at `fd96cc08`. All of these run **attached** today unless the row says otherwise. Step 1 confirms each one and adds anything still missing.

**Writes:**
- **Create the `.tmp`** (`mkdir`, `open(O_CREAT|O_EXCL)`, write, close) at `spill.rs:133` (`write_named` → `create_in`). Already released (`run_blocking`), with no locks held.
- **`commit_name`** at `spill.rs:150`, called from `ops.rs:911` (`put_content`): it renames `.tmp` → `.val`, then does an `open` and an `fsetattrlist` to refresh the mtime. It runs under a gate level, the store's write lock and SQLite's write lock. `retry_sharing_violations_detached` is plain `op()` on Unix.
- **`commit_name`'s retry arm**: a `self.val.exists()` stat and a reopen (`spill.rs:165-167`), under the same three locks.
- **`discard`** (remove `.tmp` and `.val`) at `spill.rs:176`, from `settle_with` (`ops.rs:930`) after a write that didn't commit or didn't store.
- **The streamed write:**
  - `StreamedFile::begin_attempt`, an open plus `fsetattrlist` (`spill.rs:421-430`, from `ops.rs:556`), then `commit_name`.
  - The 10-minute refresh, `touch` plus `symlink_metadata` (`spill.rs:518-525`).
  - The close at `drop(file)` (`spill.rs:594`).
  - `discard` through the `Spool` and `StreamedFile` drops (`spill.rs:450-455`) at the end of `put_stream` whenever nothing was stored (a streamed `add` on a live key included), and on every error path.
- **`push`** spills, commits and discards like `set` (`ops.rs:748-760`, from `cache.rs:1516-1519`).

**Unlinks of replaced or removed files** (`Store::unlink`, `store.rs:1473`; under 8 files it stays attached by design, `store.rs:1488`, because a one-file `delete` measured 27 ms detached against 4 spinning threads on a GIL build):
- After a commit in `write_files` (`store.rs:1458`), with no locks.
- The `on_pinned` error path (`store.rs:1449`), under a gate level and the write lock.
- The end of a held transaction: `held.finish` (`cache.rs:2586`) → `store.rs:2419`.
- An abandoned `Lend::drop` (`store.rs:562`), and `HeldTransaction::drop` from GC (`store.rs:2503`).
- `incr` replacing a spilled row, or culling (`ops.rs:788-815`).
- `delete_version` from `pop_value` and `pull` (`ops.rs:388`).
- The D-013 cleanup, `delete_version_nowait` (`ops.rs:375`), reached from:
  - `ops.rs:311`, `348` and `357`;
  - decode-failure deletes (`cache.rs:1800`);
  - `ValueReader` damage (`stream.rs:509`), which runs while holding the frame `state` mutex that other readers of that reader wait on.

**Reads:**
- **Open a value file and `fstat` it**: `spill.rs:784`, `spill.rs:941`, from `ops.rs:286` and `ops.rs:331`. Left attached on purpose: plan 36 step 3 measured a second detach at 6% on a 64 KiB `get` with 8 threads (`spill.rs:935-938`).
- **The `pop` fallback's open**: `ops.rs:690` → `spill::read` (`spill.rs:765`) → `open_value_file` (`spill.rs:784`), under a gate level, the write lock and SQLite's lock. Only the read itself is detached.
- **Reading a value file**: `spill.rs:953`, `spill.rs:1017`. Already released.

**Not a value file, but the same kind of call:**
- **The WAL size check** (`store.rs:1616`, `Store::wal_bytes`): a `metadata()` of the `-wal` file, from `wal.after_commit` (`store.rs:1574`) on a caller thread after a committed write, attached. It runs on any write, small ones included, but only once every `CHECK_EVERY_COMMITS` commits or `CHECK_EVERY` of time (`wal.rs:217-227`). It goes through the wrapper too; at that rate the reattach costs nothing measurable.

**Considered and left as they are:**
- **Closing a read-only fd** when an `OpenedFile` drops.
- **`release_handle`'s sweep**: already `run_blocking` (`store.rs:1148`).
- **Open, `check`, `clear`, `expire`, `evict` and `cull`**: already run inside `crate::detach`. That covers `check.rs`'s stats and removes, `cleanup.rs`, the fanout manifest (`fanout.rs:187-368`), `layout.rs:307` and `open.rs:231`.
- **`create_in`'s `remove_dir`** after a lost round (`spill.rs:228`): inside the create's `run_blocking`.
- **The maintenance thread**: it is NATIVE and holds no interpreter.
- **FanoutCache's `set` and `add`**: they go through the same `HandleConfig`, so they're covered with `Cache`.
- **SQLite's own I/O**: WAL frame writes at COMMIT, and `wal_autocheckpoint` on commit (`wal.rs:15`, `wal.rs:84`). These stay attached for small writes. Detaching every small write would cost the headline mix a reattach per `set`, which is what `bench.gate` guards. Large writes get theirs detached as a side effect of decision 1. Goal 1 is scoped accordingly.

`add_tagged` (`ops.rs:505`) also creates the value file before it checks whether the key is live, so an `add` that finds its key pays for a create and a discard for nothing. How often the soak's large `add`s find their key is not measured yet; step 4 counts it from the soak's own counters or drops the claim.

## The goal

1. **No caller thread makes a value-file syscall while attached to the interpreter.** That covers every create, rename, open, stat, mtime refresh, close of a written file, read, unlink and remove on any path a Python call reaches. It is the gate's rule for waits ("no thread waits on a gate holder while attached") extended to the file calls, which can block as long. SQLite's own I/O on small writes is out of scope (above).
2. **The core owns that guarantee.** Every value-file syscall goes through one wrapper module in `spill`, and the wrapper runs it through `gate::run_blocking`. A grep test bans direct `std::fs::` and `File::` calls in `spill`, `store` and `ops` outside the wrapper, as the project already does for direct SQLite opens. The PyO3 layer's detach (decision 1) is only an optimization on top.
3. **A large `add` whose key is live creates no file**, and pays no detach.
4. **No new wait under a lock, and no change on disk.** Same files, rows and names; `FORMAT_VERSION` stays 3.
5. **No regression on `bench.gate`'s headline mix.** Its values are small and never spill. Large writes pay at most one reattach per call. Large reads pay one more reattach (question 1).

## Not in this plan

- **Bounding a call's own kernel stall.** A call stuck 2 s in its own `open()` still takes 2 s; no library can interrupt a syscall. If step 5's doc grep finds that D-027 doesn't already say so, it gets a sentence.
- **Moving the rename out from under the write lock** (decision 3).
- **Symptom B**, the 5 ms timed wait that never returned. Its repro hunt is separate and is stopped for now (plan 36's Log).

## Decisions (after review)

### 1. The core wraps every value-file syscall; the PyO3 layer detaches large writes once

**In the core**, one small wrapper module in `spill` is the only place value-file syscalls happen: create, rename, open, `fstat`, `set_modified`, close of a written file, and remove. Each goes through `gate::run_blocking`, which costs nothing on a thread that is already detached (`detached_wait`, `lib.rs:208-214`). The same module hosts the test assertion (decision 5) and the delay hook (question 2).

**In the PyO3 layer**, large writes run `handle.run(...)` inside `crate::detach`. That collapses the core's several `run_blocking` calls into one detach and reattach per call. It covers:
- `HandleConfig::set` and `add` (`cache.rs:1323`, `1342`);
- `push` (`cache.rs:1516-1519`);
- the `Streamed::File` commit (`stream.rs:187-193`; `StreamedFile` is `Sync`).

**One predicate decides what spills.** A single core predicate, for example `Value::spills()`, is used by both `spill_if_large` (`ops.rs:592`) and the PyO3 layer, so the two can't drift apart.

**What the detached closure may capture, and what stays outside it:**
- It captures only the `Value<'a>` from `stored_or_packed`, never `encoded`. `Bound` isn't `Send`, so the compiler enforces this.
- The payload is safe to read detached: `Payload` is only an exact `bytes` or `str` (`codec/mod.rs:104-113`), which are immutable. The core already reads the borrowed data detached in `write_named`'s `run_blocking` (`spill.rs:133-139`) and in `write_packed`'s `spool.put`.
- Nothing in `set_tagged`/`add_tagged`, `handle.run`/`reopen` or the compressor calls into Python, and the child reset deliberately doesn't log (`lib.rs:254-255`). `self.now(py)`, `attempt`/`store_failed` (durable logging) and `retrying` stay outside the detach.

**`HeldTransaction::end` is not wrapped in `crate::detach`.** The section from `release_raw` to `share.take()` (`store.rs:2412-2415`) must stay attached. Only the `unlink` at `store.rs:2419` goes through `run_blocking`, which is fine because it comes after `share.take()`.

**An abandoned `Lend::drop` (`store.rs:537-566`) now drops its `HeldShare` while detached.** The architect believes this is safe: the operation's own level is held throughout, so no fork can land in between. Step 2b checks it explicitly against plan 32 and model 19.

### 2. The 27 ms one-file `delete`

Removing `UNLINK_DETACH_AT` (`store.rs:480`, `1488`) costs GIL builds a reattach on `delete`, `incr`, and a small value replacing a large one. The bar is set before measuring (question 3). If step 4's numbers miss it, the fallback is a per-process deleter thread fed by a queue. That fallback brings a fork story (drain or drop the queue in the before-fork hook), a shutdown story (files left until `check`) and test churn (a file can outlive its `delete` by a moment), so it is the fallback, not the plan.

### 3. The rename stays under the write lock, detached, and does less there

Moving it before the lock would create `.val` files that no row names, which `sweep` never removes, and would disturb `pinned.files`. Every wait the stall causes others is bounded by that caller's `timeout`, and other processes' writers are being stalled by the same volume anyway.

The cheap win is cutting the metadata calls under the lock from three to one. Skip the post-rename open and `set_modified` (`spill.rs:157-160`) when the pending file was created recently, within `REFRESH_EVERY`: a rename keeps the `.tmp`'s fresh mtime, and `TMP_MIN_AGE` is an hour. The refresh stays for old files (long timeouts) and for the retry arm.

### 4. The `add` pre-check

Before spilling, a large `add` makes one **nowait** probe of whether the key is live. It runs before the PyO3 detach, so an `add` on a live key pays no detach at all.

- **Fast path only.** The probe is skipped behind a pending fork, a full pool or a busy lock; a skipped probe means "unknown", and the `add` goes on as today. A full `Store::read(timeout, ..)` followed by `write_files(timeout, ..)` could take twice the timeout.
- **It goes through `Store::read` and `on_pinned` (`store.rs:1370`).** Inside this thread's own transaction, `cache.delete(k); cache.add(k, big)` must see the uncommitted delete and return True. A separate pooled connection would see the committed row and wrongly return False.
- **It uses `contains`'s SQL (`ops.rs:433-436`), not `look_up`.** `look_up` runs the inline decoder. `contains`'s `expire_time > now` matches the prelude's live test exactly (`ops.rs:1226-1228`). Both treat a row whose file is missing as live, so expiry and the D-013 compare-and-delete stay consistent.
- **Nothing per shard.** The probe is per `Store`, so FanoutCache needs nothing extra.
- **No lost side effect.** An `add` on a live key commits nothing today, so skipping the prelude loses nothing.
- **Behavior change, for the changelog:** behind another thread's held transaction, a large `add` on a key that is live in committed state now returns `False` at once, instead of waiting and possibly timing out. It is still linearizable at the probe.
- **Streamed `add` is left alone.** A pre-check there would leave the caller's source unread.

### 5. Tests

**The core hook.** `run_blocking` keeps an "inside the blocker" depth in a thread-local, across all three of its branches: NATIVE, no blocker installed, and blocker. Some core tests install no blocker (`spill.rs:1063-1064`), and the test blocker is a process-wide `OnceLock`. The wrapper module records a syscall made at depth 0 in a per-thread counter, and each test asserts on its own thread, as `BLOCKER_CALLS` does, because `cargo test` runs tests in parallel in one process. The maintenance thread counts as inside. There is one test per call site in the table, the streamed paths included.

**The grep test** from goal 2.

**A Python smoke test** on 3.14 and 3.14t: one thread runs large `set`s, `add`s and `delete`s while another counts Python progress, and the counter must never stop for more than a few hundred ms. It is excluded from sanitizer lanes D and E by name, as the peak-RSS tests are. With the delay hook in release builds (decided, question 2), it injects stalls, which makes it a deterministic regression test of this exact bug.

**`bench/scaling/fs_stall.py`**: Astra's two cases with injected delays. Both must drop to about one stall plus the budget.

## Decided by Michael (2026-12-14), each the recommendation

1. **The large `get` read path.** `Direct::file` allocates the `PyBytes` between the `fstat` and the read (`cache.rs:2671-2681`, and `Direct::frame` at `cache.rs:2698-2716`; the `Open` decoder at `stream.rs:338` too). That allocation needs the interpreter, so a large `get` can't do open, stat and read in one detach. Copying through a `Vec` is out: it breaks "in memory once" and the peak-RSS tests.
   - **(a)** Two detaches: open and `fstat` together in one `run_blocking` (folded into `OpenedFile::open`), then the read as today. It costs a second reattach per large `get`, which plan 36 measured at 6% on a 64 KiB `get` with 8 threads.
   - **(b)** Allocate the `PyBytes` from the row's size first, then do open, stat and read in one detach. Only below a trust cap, so a damaged row can't make us allocate a lot; above the cap, (a). It costs no extra reattach for most values, but is more code, plus a cap to pick.
   - **Decided: (a).** It is simpler and measured, and the 6% is at the threshold, where the read itself is cheapest. Step 4 measures it again.
2. **The delay hook in release builds.** The architect asks to reconsider. One relaxed atomic load beside a syscall is noise (about 1 ns against at least 5 µs). `_fail_next_maintenance_turns` is precedent. It would make the Python smoke test a deterministic test of this bug on both builds in the normal suite.
   - The alternative is a cargo feature, never in wheels, with its own target dir and a check that wheels are built without it.
   - **Decided: in release builds**, as a private `_core` test hook like the others.
3. **The bar for a spilled-key `delete`** on 3.14 with 4 busy threads, set before step 4 measures. **Decided:** p50 no worse than 2x today's, and p99 no worse than 30 ms. If it misses, the deleter thread (decision 2) comes in.

## Steps

Each step ends with `cargo clippy`, `cargo test`, and the suite green on 3.14 and 3.14t against oxide. The architect reviews 2a, 2b and 2c separately.

1. **Audit.** Confirm every row of the table above against the code, and add anything still missing. No code changes. Done when the table has no gaps.
2. **The fix:**
   - **2a, the core.** The wrapper module, `run_blocking` around every value-file syscall, the depth counter and the per-site tests, the grep test, the delay hook, in release builds, the `commit_name` refresh trim (decision 3), and the removal of `UNLINK_DETACH_AT`.
   - **2b, the PyO3 layer.** One detach per large `set`, `add`, `push` and streamed commit, the shared spill predicate, and the explicit `Lend::drop` check (decision 1).
   - **2c, the read path**: open and `fstat` in one `run_blocking`, folded into `OpenedFile::open`, then the read as today (question 1).
3. **The `add` pre-check** (decision 4). Tests:
   - a large `add` on a live key creates no file (count the entries in the value directories before and after);
   - on an expired key it stores, including an expiry exactly at `now`;
   - `delete` then `add` inside one transaction returns True;
   - a FanoutCache shard behaves the same;
   - behind a pending fork it skips the probe without extending the call;
   - racing a `delete` from another thread, it never returns `False` for a key that was missing throughout.
4. **Measure.** Write all of these into this plan's Log:
   - `bench.gate` on 3.14 and 3.14t (AC power, nothing else running), against plan 36's numbers;
   - a 64 KiB `set` and `get` at 8 threads on 3.14, against plan 36 step 3's numbers;
   - a spilled-key `delete` and an overwrite at 4 busy threads, before and after, against question 3's bar;
   - `bench/scaling/fs_stall.py` on both builds;
   - the share of the soak's large `add`s that find their key, or drop that claim.
5. **Docs and changelog.**
   - Fix the Rust doc comments that state the old rule:
     - `gate.rs:52-57` and `gate.rs:122-126`;
     - `lib.rs:182-185`;
     - `store.rs:479` and `store.rs:1462-1466`;
     - `spill.rs:8-12`, `spill.rs:145-149` and `spill.rs:935-938`;
     - `os_error.rs:103-105`.
   - Check the claim at `docs-source/user_guide/concurrency-and-forks.qmd:13`.
   - Grep `docs-source/`, the skill, the README, `tests/DIVERGENCES.md` (D-027 especially), the changelog and the docstrings for claims about when the interpreter is released and about unlink timing.
   - Changelog under Unreleased: a large write, read or delete no longer holds the interpreter while the disk is slow; a large `add` on an existing key no longer writes a file, and returns at once behind another thread's transaction.
   - Run `make docs` if any `.qmd` or docstring changed.
6. **The gate.** This touches `store`, `spill` and `ops`, so it is the Full tier:
   - `scripts/check.sh` on all four Pythons;
   - every sanitizer lane;
   - a 24-hour soak in the release shape on the final commit. It passes only with zero durable overruns.

   Two soak changes come first, in `soak/` only:
   - Capture `sample <pid>` automatically from the orchestrator when a call passes its budget plus 1 s, so another failure comes with stacks taken during the stall. The worker's own sampler can't, because its fork waits at the gate.
   - Record each fork's duration beside any overrun.

   The leftover risk, named: a fork whose before-hook waits on a sibling's detached rename still delays the forker and new gate entrants. They are bounded by their timeouts, but an overrun that coincides with a long fork (2.28 s was seen) points there.

   Plan 36's gate starts over on the final commit. If symptom B recurs in that soak, it is reported on its own and is Michael's call.

## Log

- 2026-12-14: drafted from plan 36's investigation and the two outside reviews.
- 2026-12-14, the-rust-architect's review: ready with changes, all folded in.
  - **Guarantee moved into the core.** The PyO3 detach alone left `commit_name` and `discard` unwrapped for every other caller (`push`, `commit_streamed`, the pinned paths), and the core can't see `DETACHED`, so the planned test hook would have flagged the very calls it was meant to clear.
  - **Read path corrected.** A large `get` can't detach once, because the `PyBytes` allocation sits between the stat and the read; this became question 1.
  - **Table completed.** Added the `pop` fallback, the D-013 cleanups, the streamed commit, refresh and discard, `commit_name`'s retry arm, and the unlinks at transaction end, `Lend::drop`, GC drop, `incr`, `pop_value`, `pull` and `push`.
  - **Detach scope pinned down.** `push` and the streamed commit are in it, the closure's captures are spelled out, and `HeldTransaction::end` is kept out of `detach`.
  - **Refresh trim added** to decision 3.
  - **`add` pre-check tightened.** It doesn't wait, goes through `on_pinned`, uses `contains`'s SQL, and skips streamed `add`.
  - **Test hook redesigned** as a per-thread depth over all three `run_blocking` branches.
  - **Bar for `delete`** is now set before measuring.
  - **Goal 1 scoped**, leaving SQLite's own I/O on small writes out.
  - **Rust doc comments** added to the doc grep.
  - **Step 2 split** into 2a, 2b and 2c.
  - **64 KiB measurements** added to step 4.
  - **Soak pass criterion and stall capture** added to step 6.
  - **Unverified 98% claim** to be checked or dropped.
- 2026-12-14, Michael's decisions: two detaches for a large `get`; the delay hook ships in release builds as a private `_core` test hook; a spilled-key `delete` may cost up to 2x today's p50 and 30 ms p99 at 4 busy threads on 3.14 before the deleter thread comes in.
- 2026-12-14, step 1 (the audit), done. A search for every `std::fs::`, `File::` and `OpenOptions` call outside the test modules of `spill`, `store`, `ops`, `check`, `cleanup`, `maintenance`, `queue`, `fanout`, `layout` and `open` confirmed every row of the table and found one call it was missing: the WAL size `metadata()` at `store.rs:1616`. That call is not on a value file, but it is a caller-thread syscall made attached after commits, so it is now in the table and goes through the wrapper in 2a. Everything else the search found is on a path already inside `crate::detach` (open, `check`, `clear` and the rest), or inside an existing `run_blocking`.
