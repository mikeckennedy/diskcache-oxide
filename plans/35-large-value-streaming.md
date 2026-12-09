# Plan 35: a large-file cache, as streamed values (design spike)

Status: draft (2026-11-22), reviewed once by the-rust-architect (ready with changes, all folded in; see the Log). A time-boxed design spike: prototypes and a written design, then a go or no-go from Michael before any shipped code. Michael's decisions (2026-11-22): the main job is large blobs that Python code writes and reads back, not files a web server hands out by path; and the spike comes first, the build is a separate decision.

## The idea, narrowed

The vision's "large-file cache" imagined a sibling class that stores whole files unmodified and hands out paths for `sendfile`. Michael's choice of use case moves the centre: model outputs, datasets, rendered documents and downloads that the application itself reads. For those, the feature is a value that never has to be in memory at once:

- store from a file object or an iterator of chunks, with memory use that doesn't grow with the value;
- read back as a file object, with the same bound;
- everything a cache does for any other key still applies: expiry, tags, `size_limit` and culling, `delete`, `add()`'s atomicity, `check()`, the cross-process lock.

diskcache already has an API for exactly this: `cache.set(key, fileobj, read=True)` and `cache.get(key, read=True)` or `cache.read(key)`, which returns an open binary file. Plan 24's decision 14 folded those into this idea. So there is an oracle, which is how every other feature in this project started.

Handing out a path, and moving a file in without copying it, become secondary. The spike only has to say whether the design leaves room for them.

## What oxide does today

Values of 64 KiB or more already live in their own file (`spill.rs`): written to a temp name with no lock held, renamed and committed inside the write transaction, the replaced file unlinked after the commit, read back with a size check and a retry. The crash story, the orphan scan in `check()`, the quota accounting and the Windows share-delete handling exist and are soaked.

What's missing is only the streaming. `set` takes the whole encoded value as one slice; for `bytes` that is the caller's own buffer, with no extra copy. `get` reads the file into a buffer and then copies it into a `bytes` object, so about twice the value at its peak. The spike measures both first, because that is the case for the feature.

One fact from the review shapes everything below: a `bytes` value file is already the raw payload, with no framing, under the row's mode for `bytes`. So a streamed value can be an ordinary `bytes` value on disk, and nothing new has to be written there.

## Questions the spike answers

1. **How bad is it today?** Peak memory and throughput for `set` and `get` of `bytes` at 1 MiB, 100 MiB and 1 GiB, on oxide and on diskcache with and without `read=True`. Is there a size at which oxide fails outright?
2. **What goes on disk?** Answered in the review, to be proven in step 2: nothing new. A streamed value is stored as an ordinary `bytes` value file, so 0.5.8 and every later version reads it back as `bytes`, there is no new value mode and no format version bump, and the release tier is Full (`spill` and `ops` change), not Format. If a new mode were ever wanted, an older build would treat it safely: it refuses the row, never reads the file, raises `ForeignValueError` from `get`, and neither `pop` nor `on_decode_error` deletes it. Still to prove with the 0.5.8 wheel: a value file under 64 KiB reads back (the threshold is checked only on the write path), and so does a 0-byte one.
3. **Where does the API live?** Three shapes to prototype against real calling code:
   - diskcache's own: `set(key, fileobj, read=True)`, `get(key, read=True)`, `read(key)` on `Cache` and `FanoutCache`. It has the oracle and is what a diskcache user expects.
   - explicit methods with oxide's stricter style, for example `set_stream(key, source)` and `open(key)`, where `source` is a binary file object or an iterable of `bytes`.
   - the vision's sibling class.
   The spike recommends one. Mixing is possible (diskcache's names as thin aliases over explicit methods), and the divergence list depends on the choice.
4. **What does a streamed write promise?** The size isn't known until the source ends. So: when is `size_limit` checked, and what happens to a value larger than the whole limit; what a failing source leaves behind (the temp file, swept as plan 19 already does); what a full disk raises; whether a slow source holds anything (it must hold no lock, no connection and no gate level while it reads, as a spilled write does today); and what `add()` means when two writers stream the same key.
5. **What does a returned file promise?** D-017 and D-018 promise that no descriptor inside the cache directory stays open after the last `close()`; a returned file breaks both as written, so the design must say what the promise becomes. A reader gets the version it opened even if the key is overwritten, deleted or culled a moment later: an unlinked open file on POSIX, share-delete on Windows. Then: what type is it (a real Python file from `os.fdopen`, or our own reader object), how it counts against the fd budget of D-017, what happens to it after `cache.close()` and across a `fork()`, and what a value file left short by a crash reads as (today a miss, by the size check).
6. **Who else has to know?** `FanoutCache` routing, `NullCache`, the `Caches` registry, the `CacheLike` protocols, `durable=True` (what does a failed streamed read return?), `DjangoCache`, `memoize`, `transact()` (a streamed write inside a held transaction would hold the write lock for the length of the stream, so it's probably refused), and the maintenance thread.
7. **Does a non-streamed read of a streamed value work?** Yes, by the answer to question 2: `cache.get(key)` returns the bytes, as diskcache does. What's left to decide is whether `cache[key]` on a 1 GiB value should do that quietly.
8. **Is there room for paths later?** If the file on disk is the raw bytes, `get_path(key)` and a move-in `set` are small additions with one hard question each (a path outlives the file; a move crosses filesystems). The spike notes what the design would need, and builds neither.

9. **Compression, transparent to the caller.** The caller writes and reads plain bytes; the cache compresses on the streamed write and decompresses on the streamed read. Which codec and level (zstd, LZ4, gzip; tried candidates, measured on text and on data that is already compressed), whether it is on by default or opt-in (per cache or per call), how a value that doesn't compress is stored (raw, decided from the first chunk), and what it costs: a compressed value file is no longer the raw payload, so it needs a marker an older build refuses safely, which makes this a Format-tier change (the answer to question 2 holds only for uncompressed values). It also decides whether the returned file can seek, what `size_limit` charges (bytes on disk), and whether a later path handout could serve the stored frame as `Content-Encoding`.

## Steps

**Step 1: measure today** (question 1). A script under `bench/` that records peak RSS and throughput per size, on oxide and on diskcache. The memory-instrumented build (`.venv-mem`) gives SQLite's share. Result in `bench/results/`.

**Step 2: prove the on-disk answer** (question 2). With the released 0.5.8 wheel: place a raw file as a `bytes` value the way a streamed write would, at 0 bytes, under 64 KiB and well over it, and record what `get`, `iterkeys`, `check()` and `check(fix=True)` do. This step ends with the tier confirmed or the design changed.

**Step 3: the oracle's behaviour.** Conformance tests for diskcache's `read=True` and `read()`, written against diskcache 5.6.3 first as Phase 0 did: what `set` accepts, what `get` returns for each combination of how the value was stored and how it is read, misses and defaults, expiry, overwrite while a handle is open, `add`, `pop`, `incr` on such a key, the tag and expire arguments, and what `FanoutCache` does. Any diskcache bug found goes to `upstream/README.md` with a repro. These tests stay on the spike's branch until there's a go.

**Step 4: the prototype**, on one operating system (macOS), on a branch, never merged as is:

- a streamed write in the core: chunks to the existing temp file, the size counted as it goes, then today's rename and commit;
- a streamed read: open the value file, check its size against the row, hand back the file;
- the thinnest Python surface that lets step 3's tests and step 1's benchmark run against it;
- then the same measurements as step 1, and the peak-memory claim as a test (`tests/unit/test_memory.py` has the pattern).

**Step 5: the hard cases, on paper, with an experiment only where the answer isn't clear from the code.** The review's point was that a full matrix of kills and platforms is most of the build, so it moves to the build plan. The spike must still give each of these a designed answer:

- **A fork inside the source.** No gate level is held while the source is read, so after a `fork()` in the source's own code both parent and child would carry on the stream on one shared file offset and both commit. The write needs a generation check per chunk and at commit, and the child must not unlink the temp file.
- **Retries with a one-shot source.** The write closure can run more than once, and `durable` retries. The file is written once, before the transaction, and a drained source is never read again.
- **A stalled source.** The temp sweep removes a `.tmp` past its minimum age, so a source stalled for an hour loses its file, and `timeout` no longer bounds the call. The design says what bounds it.
- **Windows.** The returned handle must be opened in Rust with share-delete and wrapped, never Python's `open()`, and a handle a caller holds for a long time keeps the file in the delete-pending state for that long.
- Overwrite, delete, cull, `clear()` and a rolled-back transaction while a reader holds the file.
- When the `expire` clock starts (at the call or at the commit), and that bytes in flight aren't charged to `size_limit` until the commit.
- A value larger than `size_limit`, and a full disk.
- A `fork()` with a returned file open, and many open handles against the fd limit.
- One returned reader shared by several threads on 3.14t.
- A source that raises, or that yields `str` or another wrong type.

**Step 6: the design.** Written into this plan: the API with signatures and types, the write and read protocols with their crash and concurrency arguments, an answer to every item in step 5, every divergence from diskcache as a draft `D-NNN` entry (the reworded D-017 and D-018 among them), the gate it needs, the docs it needs (a guide page, the reference, the skill, the switching-from-diskcache page, the roadmap page that today says `read=True` "folds into the large-file cache"), and the build as a list of steps, with the kill and platform matrix as one of them. The architect reviews it.

**Step 7: the interview.** Michael decides go or no-go, and if go: the API shape, the name, and whether path handout is part of the first release or left for later.

## What would make this a "no"

- The oracle's behaviour turns out to need a design that puts work or a write on the read path of ordinary values.
- Step 2 disproves the on-disk answer and the feature turns out to need a format change after all.
- The measured gain is small: if today's cost at 100 MiB is tolerable and nobody is storing more, the feature is complexity without a user. Michael's own use for it is the best evidence either way, so the interview asks what he would store.

## Constraints the design must keep

- A streamed value is a new way to write and read a value file, not a second storage engine. The write lock, the fork gate, the pool and the WAL are not changed.
- Nothing on the read or write path of ordinary values gets slower: `bench.gate` stays GO.
- No Python code runs while a lock, a connection or a gate level is held. A source is read with none of them held.
- No pickle, and a value the feature can't take raises `TypeError` at the call (D-001's rule).
- `Optional[X]` in every signature, no leading underscores in new names, and the full docstrings in `_core.pyi`.

## Deliverables

The benchmark and its results, the conformance tests on the branch, the prototype as a branch, the design section of this plan with the architect's review folded in, and the interview. Time box: three working sessions. No release comes out of this plan.

## Design (step 6, draft for review)

Written 2026-11-29 from steps 1 to 3, before the prototype (step 4 is waiting on Michael's go for a branch), and revised the same day from the-rust-architect's review (ready with changes; every required change is folded in below and listed in the Log). Every number it leans on is in the Log. Target version: 0.6.10 (a minor bump for the format change; 0.5.9 is spent), carrying the unpublished 0.5.9 `memoize` change.

### What it's for

Step 1 says the cost today is the read. A `set` of `bytes` already adds 0.3 MiB at any size; a `get` of a 1 GiB value peaks at 2 GiB (the file read into a buffer, then copied into `bytes`). So the feature is: store from a source without holding the value, read back without holding it, and compress on the way through when the data is worth it.

### API (recommended shape: diskcache's names, oxide's rules)

On `Cache` and `FanoutCache`, and in the `CacheLike` protocols:

```python
def set(self, key: Key, value: Any, expire: Optional[float] = None, *, read: bool = False,
        tag: Optional[Key] = None, retry: bool = False) -> bool
def add(self, key: Key, value: Any, expire: Optional[float] = None, *, read: bool = False,
        tag: Optional[Key] = None, retry: bool = False) -> bool
def get(self, key: Key, default: Any = None, *, read: bool = False, expire_time: bool = False,
        tag: bool = False, retry: bool = False) -> Any
def read(self, key: Key, *, retry: bool = False) -> ValueReader
```

- With `read=True`, `value` is a source: a binary file object (anything with `readinto` or `read` returning bytes-like) or an iterable of bytes-like chunks. A `bytes` value is stored as itself, as in diskcache. Anything else (a `str`, a text-mode file, a chunk that isn't bytes-like) raises `TypeError` at the call or at the first bad chunk, with nothing stored (D-001's rule). `read` is keyword-only, beside `tag` (D-014's family: a bool in the wrong position is a mistake).
- `get(key, read=True)` and `read(key)` return a `ValueReader` for any `bytes` value, whether it lives in a file, inline in the row, or compressed. A value of another type raises `TypeError` (this fixes upstream bug 20 instead of copying it). A miss is the default for `get` and `KeyError` for `read`, as in diskcache.
- A `bytearray` or `memoryview` value under `read=True` is stored as its bytes (copied), like `bytes`; as a chunk from a source it is accepted as bytes-like, so a `bytearray` is never iterated as ints.
- `get(read=True)` gets typed overloads for every `expire_time` and `tag` combination. `read` isn't added to `CacheLike`, which third-party implementations conform to structurally; a new `StreamingCacheLike` protocol carries it.
- `ValueReader` is oxide's own class with `io.BufferedIOBase` semantics (`read(n)` returns n bytes unless at the end, so decompression's short blocks never reach the caller): `read` and `readall` implemented in Rust over `PyBytes::new_with`, `readinto` copying through `PyBuffer::copy_from_slice` (writing into a caller's buffer while detached would need `unsafe`), iteration in chunks, `close`, and a context manager. No `fileno()` in the first release. It is forward-only for a compressed value (Michael, 2026-11-29); for a raw value file `seekable()` is True and `seek` works, since that's a plain file and costs nothing. It has no `.name` path (D-new: diskcache's `BufferedReader` exposes the value file's path).
- `get(key)` and `cache[key]` of a streamed value return `bytes`, as in diskcache, decompressed if need be.

The alternatives were explicit methods (`set_stream(key, source)`, `open(key)`) and a sibling class. diskcache's names win because there is an oracle (step 3's 23 tests), a diskcache user already knows them, and the roadmap promised `read=True` would fold into this feature. Explicit aliases can come later if wanted.

### On disk

- An uncompressed streamed value is an ordinary `bytes` value file (mode 2), proven readable by 0.5.8 at every length (step 2). No new mode.
- A compressed value is a value file holding one standard zstd frame (RFC 8878, content checksum on), under a new mode, `MODE_ZSTD_BYTES = 8`. Mode 8 is file-only: a mode 8 row with no `filename` is corrupt. The row's `size` is the file's length on disk (what the read path checks, and what `size_limit` and `volume()` charge); its `value` column, unused by file rows today, holds the uncompressed length as an SQLite INTEGER, which `check()`'s column-type check covers for mode 8 rows. Every row path already ignores `value` on a file row (`found_from_row`, `pop`, `check()`, the totals), and `incr` checks the mode first, so an old build sees nothing new but the mode. No schema change.
- The length is untrusted, like `size` (`read_checked`'s rule: nothing is allocated from the database until the file agrees). A whole-value `get` allocates from it only when it is at most the file's length times a fixed ratio bound, with a fallible allocation, and otherwise decompresses into a growing buffer; either way the decompressed total must equal the length exactly, or the read is `CorruptValueError`.
- `FORMAT_VERSION` stays 3, so no `diskcache-oxide-format-N` move and warm caches carry over. The persisted `compress` setting is a row in the `settings` table, which old builds ignore except for its `fanout` row; a `state` column would have been a schema change.
- Rolling deploys: an old worker raises `ForeignValueError` on every compressed key a new worker writes, so the upgrade note says to turn `compress` on only after every process sharing the cache runs the new build.
- An older build refuses mode 8 safely (step 2: `ForeignValueError` from `get`, `[]` and `pop`; `check(fix=True)` removes nothing). So it's a Format-tier release, and a cache holding compressed values can't go back (accepted, Michael, 2026-11-29).

### Write protocol

1. **Before any lock:** loop in the Python layer: take a chunk from the source (Python code, with no lock, connection or gate level held), hand it to the Rust writer, which writes it with the interpreter released and counts bytes. A source that ends before 64 KiB is stored as an ordinary inline `bytes` value (mode 2, never compressed), so the temp file is created only once 64 KiB has arrived (and stat'ed right after its creation, for macOS's `rmdir` race). The writer refreshes the temp file's mtime explicitly (`set_modified`) whenever 10 minutes have passed since its last refresh, checked on every chunk whether or not bytes were written (the first MiB is buffered, zstd buffers a block, and Windows doesn't update LastWriteTime until the handle closes), and after a refresh checks the path still exists, so a stream that lost its file stops instead of writing on into an unlinked inode.
2. **Compression decision on the first chunk:** if compression is on, the raw first 1 MiB is held in memory and compressed at the chosen level before anything is written; if the compressed length is more than the raw length / 1.1, the value is written raw (mode 2) from the start, else as a zstd frame. A wrong "compress" costs only CPU (zstd falls back to raw blocks); a wrong "raw" only loses ratio. Step 1's numbers show the first MiB already reads 1.00x for gzipped and random data and 2.2x to 5.0x for text, so the test separates them cleanly, and zstd passes incompressible data at 4 to 5 GB/s, so trying costs little.
3. **Commit:** today's path from there: `commit_name` renames the temp file inside the write transaction and the row is upserted; the replaced file is unlinked after the commit. `add` compares under the write lock as today, and the loser discards its file and returns False.
4. **Retries:** the source is read once, before the transaction. Today's `retrying` re-runs the whole `set`, which re-spills, and `settle_with` discards the file on any error, `Timeout` included (checked: `ops.rs:755`), which would delete a drained source's only copy. So the core gains an entry point that commits a caller-owned, already-written file (`Store::commit_streamed`, with a `Stored` value carrying the counted size, the mode and the uncompressed length, since `put_value` takes the size from `data.len()` and `Stored::File` binds NULL); it never discards on `Timeout`, `retrying` wraps only that call, and the file is discarded by an RAII guard after the final outcome, which also covers a `KeyboardInterrupt` part-way through a stream.
5. **A fork inside the source** (user code can call `os.fork()` from `read()`): the writer records the fork generation and the pid when it's created and checks both on every chunk, at commit (the generation read after entering the gate) and in `Drop` before touching any lock or file, so a fork the hooks missed still can't unlink the parent's temp file. In a child the next chunk raises `RuntimeError` and the child's writer never unlinks the temp file, which belongs to the parent. The parent carries on.
6. **A stalled source:** nothing bounds how long a source takes; `timeout` bounds only the lock wait at commit, as for any write (documented). The explicit refresh in step 1 keeps the sweep's one-hour `TMP_MIN_AGE` off a live stream; a source that delivers nothing for over an hour still reaches a refresh only on its next chunk, so the sweep can take its file, the refresh's existence check then stops it, and the write raises an I/O error with nothing stored. Each stream in flight holds one descriptor.
7. **A failing source** raises its own exception; the temp file is discarded and the old value stays (diskcache does the same, step 3). A full disk raises `DiskFull` as today.
8. **Inside `transact()`** a `read=True` write on the same store as this thread's held transaction raises `RuntimeError` (D-new): it would read a source, running Python code, under the write lock, which this project never does. diskcache allows it. A streamed write to another cache while holding a transaction on this one isn't refused, and is documented.
9. **`size_limit`:** bytes in flight aren't charged until the commit, which charges the on-disk size and culls as today. A value larger than `size_limit` follows today's rule for a plain `set` of that size.
10. **`expire`:** the clock starts at the commit, not at the call (D-new: diskcache computes it before reading the source), so a long upload doesn't arrive already expired.

### Read protocol

1. Read the row (today's optimistic read), open its value file (Rust `File`, which on Windows shares delete), check the length against the row's `size`, and hand back the open file inside a `ValueReader`. No transaction, lock or connection is held once `read()` returns. An inline `bytes` value becomes a reader over its bytes.
2. The reader reads with `pread` at its own offset (`FileExt::read_at`), so a `fork()` with a reader open leaves parent and child with independent positions. Threads on 3.14t sharing one reader serialize on its own mutex, which is taken only inside the detached closure (or with PyO3's `lock_py_attached`), never while attached, so a waiting thread can't block a reader that needs to re-attach, or a stop-the-world. The reader records its pid: in a forked child it raises `RuntimeError` instead of touching a mutex another thread may have held at the fork. The reuse point is the locked fallback, which already hands back an open `File` (`Locked::Opened`).
3. An overwrite, delete, cull or `clear()` while a reader is open: the reader keeps the version it opened (POSIX unlink; Windows delete-pending, so the old name lingers until the reader closes and its `aa` directory can't be swept meanwhile).
4. A value file left short by a crash fails the length check: a miss, as today. A compressed file damaged in its body fails zstd's checksum at the end of the stream: the reader raises `CorruptValueError`, and the failure goes through the existing `on_decode_error` policy and D-013's compare-and-delete of that version, as a whole-value decode failure does, so a damaged key isn't poisoned forever. The docs say that bytes already read before a `CorruptValueError` are untrustworthy (the checksum fires only at the end), and that under `durable=True` only the open returns the default: a failure mid-stream raises from the reader.
5. Decompression keeps memory bounded by zstd's window. The encoder sets its window log explicitly to one constant and the decoder caps what it accepts at the same constant, so every level the setting allows round-trips (tested at the highest) and a damaged frame can't ask for a huge allocation.
6. Many readers: each holds one descriptor, the caller's to close; they don't count against `max_connections`.

### D-017 and D-018, reworded (Michael, 2026-11-29)

Kept in their strong form, with named exceptions (the review's wording, which keeps today's fd tests meaningful for a cache that never streams): after the last `close()`, no descriptor stays open inside the cache directory except `ValueReader`s the caller holds and streamed writes still in flight on other threads. Neither touches the database, so the SQLite files are untouched after `close()` (Michael's point). A `ValueReader` stays valid after `cache.close()` and holds one descriptor on its value file until the caller closes it. A streamed write that reaches its commit after `close()` raises the same error as any call on a closed cache, and its file is discarded. D-018's "safe to delete or move after `close()`" holds once every reader is closed; on Windows a held reader makes removing the directory fail, and its delete-pending name is reported by `check()` as an unknown file until it closes.

### Compression settings (Michael, 2026-12-08)

zstd through the `zstd` crate (Michael, 2026-11-29), with `zstd-sys` bundled (no `pkg-config`, no `zstdmt`), licenses through `cargo deny`, no exported `ZSTD_*` symbols in the extension, and the compression tests under `cfg(not(miri))`. Step 1's numbers: level 1 gives up little on structured data (JSON 4.28x against 4.30x at level 3, CSV better at 1), level 3 does better on prose-like text; levels 9 and up buy 15% to 45% more space at 5x to 300x the write time, and level 19 keeps tens of MiB of compressor tables per stream and ran at 3 MB/s.

- **Streamed values compress by default** (Michael, 2026-12-08), at level 3, zstd's own default. The first-chunk test still stores incompressible data raw, so media and archives cost one compressed MiB of CPU and nothing on disk.
- **A persisted cache setting, `compress`**, in the `settings` table: the level, 1 to 9, or `0`/`False` for off (`None` in the constructor means "not passed", as for every persisted setting). Readable as a property. A per-call `compress=` override on `set` and `add`.
- **Ordinary large values, opt-in** (Michael, 2026-12-08): a plain `set` of a value big enough to spill is compressed only when the cache opts in, with a second persisted setting (named in the build), because it cuts such a `set` from about 9.9 GB/s to under 1 GB/s. Off by default, so the ordinary path and `bench.gate` are unchanged unless a user turns it on. Its value file uses the same mode 8.
- **Rolling deploys** (Michael, 2026-12-08): accepted as they fall. An old build raises `ForeignValueError` on a compressed key a new build wrote, and the value is unreadable to it, with nothing deleted. The changelog's upgrade note states that fact; there is no special procedure and no release with the default held off.

### A side win on the ordinary path

The 2x peak of today's `get` comes from reading into a `Vec` and copying into `bytes`. Reading the file straight into a new `bytes` object (`PyBytes::new_with`) halves it for every spilled value, streamed or not. The review confirmed it is safe under PyO3 0.30 (the object isn't reachable by another thread until returned, and `bytes` isn't GC-tracked). Its shape: the I/O stays in the core (`spill::read_into(&File, &mut [u8])` through `gate::run_blocking`, as `read_open` today, keeping the blocker, `DETACHED` and native-thread rules); the decode contract grows from `ValueRef::Blob` to an enum that can carry an opened, length-checked file (touching `read_at`, the queue reads and `pop`); a short read after the allocation still takes the `Read::Lost` path; a `MemoryError` from `new_with` is classified like `Error::OutOfMemory` for `durable`. The zero-fill runs attached, about the cost of today's attached copy, so expect half the peak, not necessarily more speed; `bench.gate` decides. Full tier; it can ship in the same release.

### Who else has to know

- `FanoutCache` routes `set`, `add`, `get` and `read` by key like any call; its `read` gains `retry` (diskcache's has none).
- `NullCache`: `set(read=True)` validates the source as a real cache would (`TypeError` for a `str` or a text-mode file, as its `set` already checks key, expire and tag), doesn't consume it, and returns True, as its `set` does today; `get(read=True)` returns the default; `read` raises `KeyError`.
- `durable=True`: a streamed `set` that fails is answered as a failure, as today, with the source already consumed (documented); a streamed read that fails returns the default.
- `DjangoCache`, `memoize` and the queue are unchanged. The maintenance thread's culls and `clear()` unlink files as today; open readers keep their versions.
- `check()` checks a mode 8 row's file exists with the row's length, as for mode 2, and the length column's type; it doesn't decompress (damage is found by the read, per read step 4).
- Every decode path knows mode 8, not just `get`: `pop` (which reads under the write lock, so it decompresses after the commit), `pull`, `peek`, `peekitem`, `memoize`, `on_decode_error`, and `Mode::from_column` and `refuses()` in the codec.

### Divergences to draft

The reworded D-017 and D-018; `read()` and `get(read=True)` return a reader for every `bytes` value and raise `TypeError` for other types (upstream bug 20); `ValueReader` instead of `BufferedReader`, with no `.name` and forward-only when compressed; an iterable of chunks accepted as a source; `read=True` with a `str` raises `TypeError` (diskcache stores it; `test_read.py`'s `test_read_true_with_a_bytes_or_str_value_stores_the_value_itself`); `bytearray` and `memoryview` taken as bytes; `read=True` refused inside `transact()`; `expire` counted from the commit; compressed value files, with `volume()` and `size_limit` charging compressed bytes; a streamed value under 64 KiB stored inline; on a `FanoutCache` a timeout returns False with the source already consumed; `read` keyword-only; `FanoutCache.read` takes `retry`.

### Gate and docs

Format tier (mode 8) and Full (`spill`, `ops`, the read path): a minor bump with the release counter going on, every sanitizer lane, a 24-hour soak with a streaming role added (sources that stall, fail, fork and get killed; readers held across overwrites and forks), and upgrade notes first in the changelog. Docs: a guide page, the reference for `read`, `ValueReader` and the setting, the skill, the switching-from-diskcache page, the roadmap page, and every place that says no descriptor stays open after `close()`.

### Build steps

0. Before the build, in the spike's prototype (step 4): measure the per-chunk cost of the PyO3 handoff at 1 MiB and 4 MiB chunks (diskcache reads 4 MiB), and redo step 2 with real mode 8 rows (the length filled in, a genuine zstd frame) against the 0.5.8 and 0.5.9 wheels, covering `incr`, `pop`, `check(fix=True)`, `cull`, `clear`, `delete` and eviction.
1. The Rust streaming writer and reader in `spill` (no compression): `Store::commit_streamed`, the RAII discard guard, the explicit mtime refresh, the fork-generation and pid checks, the reader's mutex rule; unit and Miri coverage. `bench.gate` after it.
2. The PyO3 surface: `read=True`, `read()`, `ValueReader`, `StreamingCacheLike`, the overloads; `_core.pyi` docstrings, `test_stubs.py` and `test_reference_coverage.py`; step 3's oracle tests turned on for oxide with their `D-NNN` markers.
3. The ordinary `get` read straight into `bytes`, behind `bench.gate`, with the memory test (`get` at 1x or less, a streamed read flat).
4. zstd: the crate (bundled, `cargo deny`, `nm` for exports, `cfg(not(miri))`), mode 8 in every decode path, the first-chunk test, the setting and its sentinel, the window constant, the length bound. `bench.gate` after it.
5. The hard cases as tests: the kill and fork matrix, a fork inside a source, Windows delete-pending, many readers and stalled streams against the fd limit, a reader shared by threads on 3.14t.
6. The soak role, docs, divergences, the changelog with the upgrade note first; then the gate.

## Log

- 2026-11-22, the-rust-architect's plan review: ready with changes, all folded in. It confirmed the description of today's `set` and `get` from the code and answered question 2 from it: a `bytes` value file is the raw payload, so a streamed value needs no new mode and no format bump, and the tier is Full, not Format; an unknown mode would in any case be refused safely by an older build. Missing hard cases it required: a fork inside the source callback, retries with a one-shot source, D-017 and D-018's promise about descriptors, the Windows handle and its delete-pending state, the temp sweep's minimum age against a stalled source, and four smaller ones. It reordered the steps (the on-disk proof before the oracle tests) and moved the Windows and kill matrix out of the spike, as most of a build. A docstring nit it found on the way, not part of this plan: `codec/mod.rs` says `CorruptValueError` for an unknown mode where the code raises its `ForeignValueError` subclass.
- 2026-11-29, Michael's decisions before the spike starts. D-017 and D-018 narrow to SQLite's files: after the last `close()` no descriptor stays open on the database, its `-wal` or its `-shm`, and a file the cache handed out is the caller's to close, which is acceptable because it is a value file, not the database. And compression is in scope as question 9: transparent to the caller, streamed on write and read, fast but useful; the spike measures candidates and recommends one. Michael on its cost (same day): the Format tier is acceptable, since no compressed values exist anywhere yet, and so is the one-way step (a cache holding compressed values can't go back to an older build, which refuses them safely).
- 2026-11-29, Michael's decision on the codec, ahead of the measurements: zstd at level 1 to 3, through the `zstd` crate, written as standard zstd frames (RFC 8878), so a stored value file is a plain `.zst` that Python 3.14's `compression.zstd` and the `zstd` tool read. The spike still measures it against LZ4 and gzip, to confirm the level and to size the cost on data that doesn't compress.
- 2026-11-29, step 1, how bad it is today (`bench/large_values.py`, `bench/results/large-values-mac-studio-m5-max.md`; Mac, 3.14, 0.5.9 from source, random bytes, median of 3 rounds, each operation in a fresh process, the value file in the page cache). Nothing fails at 1 GiB. oxide's `set` of `bytes` adds 0.3 MiB at any size and writes 9.9 GB/s at 1 GiB (diskcache 2.3). oxide's `get` peaks at twice the value (2,048 MiB for 1 GiB; diskcache's `get` 1.0x) and runs at about 6.2 GB/s against diskcache's 10.9: the read into a buffer and the copy into `bytes`. diskcache's `read=True` stays flat: 8.2 MiB for a streamed `set` and 2.0 MiB for a streamed `get` read to the end, at 8.0 and 21.4 GB/s. So the case for the feature is the read: a 1 GiB value costs 2 GiB of memory to read today, and a streamed read would cost a chunk.
- 2026-11-29, Michael on two scope questions: whether compression also covers ordinary large values (a plain `set` of a value big enough to spill, not only the streaming API) is decided after the numbers; and a streamed read may be forward-only, so seeking isn't required (a divergence from diskcache's `read()`, whose file seeks).
- 2026-11-29, question 9 measured (`bench/compression.py`, `bench/results/compression-mac-studio-m5-max.md`; Mac, one thread, streamed in 1 MiB chunks, zstd 1.6.0 through Python 3.14's `compression.zstd`, which is the C library the `zstd` crate wraps). Ratio is the disk space side, speeds are MB/s of uncompressed data. Michael asked that disk space weigh as much as speed.
  - **JSON records** (64 MiB, API-shaped): zstd 1 4.28x at 906 MB/s compressing and 2,025 decompressing; zstd 3 4.30x at 524; zstd 9 4.95x at 96; zstd 19 6.17x at 3 MB/s. gzip 6 4.62x at 86; LZ4 2.61x at 907 (decompress 4,504).
  - **CSV numbers** (64 MiB): zstd 1 2.33x at 661 and 1,923; zstd 3 2.16x (lower than level 1 here) at 238; zstd 19 2.58x at 2. LZ4 1.27x.
  - **Repo text** (45 MiB of this repo's HTML, code and Markdown): zstd 1 14.2x, zstd 3 19.8x, zstd 19 30.2x, gzip 6 5.7x, LZ4 3.6x. Much of `site/` repeats itself across pages, which zstd's window finds and gzip's 32 KiB window can't, so these ratios flatter text in general; the first 1 MiB alone is 5.0x at zstd 1, nearer a single document.
  - **Already compressed** (gzipped text) and **random**: every codec 1.00x to 1.08x at levels 1 and 3, and the first 1 MiB alone already reads 1.00x, so a writer can tell from the first chunk and store the rest raw. zstd 1 passes such data at 4.2 to 5.3 GB/s, so even trying costs little.
  - Reading: zstd decompresses at 1.2 to 6.8 GB/s per core, against 6.2 GB/s for today's whole-value `get` from the page cache, so a compressed streamed read is somewhat slower than reading raw bytes from memory and comparable to a fast disk.
  - So: zstd beats gzip on both axes at every level and beats LZ4 on ratio everywhere; level 1 is the speed choice and gives up little on structured data; higher levels buy 15% to 45% more space at 5x to 300x the write time. Levels 9 to 19 are too slow for a request path, which leaves the level as a setting worth exposing (question for Michael).
- 2026-11-29, step 2, the on-disk answer proven (`bench/scaling/raw_value_file.py` with the released 0.5.8 wheel, 3.14 and 3.14t). A value file rewritten to hold raw bytes, with the row's `size` and the stored total changed to match, the way a streamed write would commit them, reads back as the same `bytes` at 0, 1, 1,000, 65,535, 65,536 and 3,145,735 bytes; `iterkeys`, `len`, `check()` and `check(fix=True)` see nothing wrong. So an uncompressed streamed value needs no new mode and no format change, as the review said. A row under an unknown mode (9), as a compressed value would look to 0.5.8, is refused safely: `get`, `[]` and `pop` raise `ForeignValueError`, `check()` and `check(fix=True)` report nothing and remove nothing, and the row and its file stay. So compression's new mode is a Format-tier change whose downgrade fails closed, as planned.
- 2026-11-29, step 3, the oracle (`tests/conformance/test_read.py`, 23 tests, `requires('read')`: they pass on diskcache 5.6.3 and the community fork and skip on oxide). What diskcache does, as found by probing it first:
  - `set(key, file, read=True)` reads the source with `.read(4 MiB)` to the end and always stores a value file, even for 0 bytes; `get` and `[]` then return `bytes`, and `get(key, read=True)` and `read(key)` return an open `BufferedReader` on the value file itself (seekable, with the file's real path as `.name`). The same on `FanoutCache`, whose `read(key)` takes no `retry`.
  - With `read=True`, a `bytes` or `str` value is stored as that value; an iterator of chunks raises `AttributeError` (it has no `.read`) and stores nothing. A source that raises part-way leaves the old value in place.
  - `read()` of a missing or expired key raises `KeyError`; `get(read=True)` returns the default. `get(read=True, expire_time=True, tag=True)` returns `(file, expire_time, tag)`. `add(read=True)` adds only a missing key, `pop` returns the bytes, and `incr` raises `TypeError` (with a confusing message about `NoneType`).
  - An open file keeps reading the version it opened after an overwrite or a delete (POSIX).
  - Upstream bug 20 (`upstream/README.md`, `repros/read_returns_values_not_files.py`): `read()` is documented to return a binary file, but returns the stored value itself when it isn't in a file: `bytes`, `str`, even `int`. So a caller's `.read()` works on big values and fails on small ones.
- 2026-11-29, the-rust-architect's review of the design: ready with changes, all folded into the design section. Required (high): the temp file's mtime refreshed explicitly on a timer, since the first MiB is buffered, zstd buffers a block and Windows doesn't update LastWriteTime until close; a commit entry point for an already-written file, because today's `retrying` re-runs the whole `set` and `settle_with` discards the file on any error including `Timeout` (confirmed at `ops.rs:755`), which would delete a drained source's only copy; the uncompressed length treated as untrusted (bounded, fallible allocation, exact total) and stored as an INTEGER; a damaged compressed value routed through `on_decode_error` and D-013 instead of left for a `check()` that doesn't decompress; the reader's mutex taken only while detached, and refused in a forked child; the encoder's and decoder's window set to one constant, with levels capped at 9; the format story (`FORMAT_VERSION` stays 3, `compress` in `settings`, the rolling-deploy upgrade note, a distinct off value). Medium: the first chunk held raw before any write, sources under 64 KiB stored inline, the pid beside the generation, D-017 and D-018 kept strong with named exceptions, the `transact()` refusal scoped to the same store, the API gaps (`compress=`, overloads, a new protocol, `BufferedIOBase` semantics, `bytearray`), `NullCache` validating its source, every decode path knowing mode 8, five more divergences. It confirmed the side win is safe under PyO3 0.30 and gave its shape, and set the target version at 0.6.10.
- 2026-12-08, Michael's answers to the design's open questions: a branch for the prototype (step 4) is approved; streamed values compress by default (level 3, the first-chunk test still storing incompressible data raw); ordinary large values compress only when a cache opts in; `expire` counts from the commit; the side win (an ordinary `get` read straight into `bytes`) ships in the same release; a rolling deploy's old workers failing on compressed keys is accepted, stated in the upgrade note with no special procedure. What he would store: both kinds, compressible text and JSON and incompressible media and binaries, which is the case for both the streaming and the first-chunk test.
