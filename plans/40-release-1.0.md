# Plan 40: 1.0

Status: draft (2026-12-16), reviewed once by the-rust-architect the same day (right direction, five must-fixes, all folded in; see the Log). Steps 1 and 2 (`FanoutCache`'s signature and `durable_stats()`) are built, uncommitted, in a worktree beside the main checkout, on top of 0.6.11's code. Nothing here goes into 0.6.11, whose gate is running. The rest starts after 0.6.11 ships.

## Why now

The feature list is done: exact expiry and background maintenance (0.3.5), the Django backend (0.4.6), large values (0.6.10), the queue, tags, `memoize` and the recipes. What's left of [the vision](vision.md) is additive or out of scope. So 1.0 isn't a feature release. It is a promise about what won't change, and this plan is the work of making that promise true, testing it and writing it down.

## Decided by Michael (2026-12-16)

1. **The API barely moves.** People switch from diskcache easily today, and that stays so. The breaking changes are `FanoutCache`'s signature (step 1) and, for a hand-written cache checked against `CacheLike`, one more method (step 2).
2. **`AsyncCache` is out for now.** Not worth it currently. The [asyncio recipe](../docs-source/recipes/asyncio.qmd) stays the answer.
3. **The cache server is something else**, a separate product, and **the in-process near-cache is declined** (correctness before speed).
4. **File paths for large values are worth considering**, as an addition (see "After 1.0").
5. **The promise starts from caches written by 1.0**, not by 0.2.3. Earlier caches still open warm as long as the format is 3, and nothing here changes that; it just isn't promised.
6. **`durable=True` keeps its name.** A rename would break working code for a nicer word, and the docs say what it means.
7. **`_durable_stats()` becomes public as `durable_stats()`** (step 2), so 1.x freezes its name and the shape it returns.

## What the review found (2026-12-16)

Every public signature was compared with diskcache 5.6.3 by `inspect`, and databases altered by hand to look like a future release's were opened with the 0.6.11 build.

**The API.** Calls that take fewer positional arguments than diskcache's raise `TypeError`, so a port finds them at once. The exception was `FanoutCache(path, 4)`: 4 shards in diskcache, and here 8 shards with a 4-second timeout and no error.

**The format.** Format 3 takes additions well. What today's build does with each:

| Written by a later release | `get` | Listing | `check(fix=True)` |
|---|---|---|---|
| A new value mode, msgpack tag or msgpack extension | `ForeignValueError` (a miss under `on_decode_error='miss'`), row kept | fine | row kept, if its file follows today's rules (below) |
| A new `settings` row or a new table | fine | fine | fine |
| A new nullable column on `cache` | fine | fine | fine, but an older worker's overwrite leaves the column describing the previous value |
| A new type code in a typed key | that key is never looked up | **the whole listing raises `CorruptKeyError`** | **reports nothing** |
| A new `key_type` | that key is never looked up | skipped, though `len()` counts it | reports nothing |
| A new `eviction_policy` code | can't be stored: the table's `CHECK` refuses it | | |

So values can grow inside format 3 and keys can't. The rules for growing it, to be written in `schema.rs` beside the modes (step 5):

- A new value mode keeps today's file rules: named `aa/<32 hex>.val`, with `size` its exact length and between 0 and 2^48. Otherwise an older `check(fix=True)` removes the row.
- An existing tag's payload never changes shape (an older build calls that corrupt, not foreign, and may remove it), and the pickle protocol stays 5.
- No new column on `cache`, unless it records the `store_seq` it belongs to, since an older build's overwrite doesn't touch it.
- No new key or tag encoding. That includes nesting tuples deeper than 32: `key.rs` says raising `MAX_DEPTH` later is compatible, and it isn't, because an older build can't parse the deeper key. The codes reserved for big ints (`0x2F`, `0x31`) can't be used in 1.x either.

An entry whose key bytes are damaged has the same effect today, and the errors page sends the reader to `check()`, which says nothing about it.

**Tests.** The key bytes, the shard hash and the codecs' bytes are pinned by golden values, but no test was found that opens a cache directory saved by an earlier release. `scripts/mixed-version.sh` does it with old wheels, by hand, and isn't part of `check.sh`.

**Divergences.** All stay. One entry was stale: D-033 said `FanoutCache` has no `reversed()`.

## What 1.x promises

Agreed by Michael on 2026-12-16, with the starting point moved from 0.2.3 to 1.0. It goes in the docs in step 5.

1. **Your cache stays warm.** Every 1.x release opens a cache made by 1.0 or any later 1.x, as it is. A new on-disk format means 2.0, which opens its own subdirectory as today (D-059).
2. **Old and new 1.x workers can share a cache during a deploy.** An older release that meets a kind of value a newer one added refuses it (`ForeignValueError`, or a miss) and leaves it in place. Nothing writes such a value until the app starts using the feature that does; upgrading alone never does. Three limits, stated with the promise: an older worker still overwrites, expires and evicts entries as usual, so a miss there often ends in a recompute and an overwrite; a `pop` that loses eight races in a row removes the value before decoding it (D-026); and a pickle that the older code can't load, such as a class only the new deploy has, counts as unreadable and is removed under `on_decode_error='miss'`, which is `durable=True`'s default.
3. **Code that runs on 1.0 runs on 1.x.** No public name, argument, default or exception type is removed or changes meaning. Public means what `diskcache_oxide` exports without a leading underscore, plus `DjangoCache` (loaded on first use, so not in `__all__`) and its `OPTIONS`. New arguments are keyword-only, and an error may become something that works.
4. **The protocols don't grow.** No new methods and no new parameters on existing ones: either would break every class written to match it, so a new capability gets a protocol of its own, as `read=` and `compress=` did in `StreamingCacheLike`.
5. **Not promised:** speed and memory figures, log wording, error message text, anything starting with `_` (such as `_wal_stats()`), caches written before 1.0, and which Python versions are supported. A new Python may be added and an end-of-life one dropped in any 1.x release.

What this rules out until 2.0: new key types (ints past 64 bits, dates), key and tag tuples nested past 32, a new shard hash, and reading a cache with a changed schema.

**The silent divergences become permanent.** One that raises can be relaxed later without breaking anyone. These don't raise, so they can't be changed back: `1`, `1.0` and `True` are three keys (D-044) and three tags (D-052); an empty cache is truthy (D-009); expired entries leave `len()` and listings at once (D-060); `clear()` spares what is written while it runs (D-011); `stats()` counts per process (D-049); keys of mixed types list by type first (D-046). So do the defaults: `pickle=False`, msgpack, a 60 s `timeout`, 8 shards, 1 GiB, maintenance every 5 minutes.

## Steps

1. **`FanoutCache(path, 4)` raises `TypeError`.** Only `directory` is positional: `FanoutCache(directory, *, timeout=None, shards=None, ...)`. Built on 2026-12-16 with a test, the stub, D-039, the README, the guide, the switching and divergences pages and the skill; D-033 corrected alongside, and the guide's claim that `FanoutCache` has no `read()`. The private `_open_fanout_keeping_stored` has the same order, which a test compares. `Cache(path, 1.0)` is unchanged, since it matches diskcache. Changelog entry, to add once 0.6.11's section is closed:

    > **Breaking:** `FanoutCache` takes only its directory by position. `FanoutCache(path, 4)` now raises `TypeError`; in diskcache it means 4 shards, and here it used to open 8 shards with a 4-second timeout. Write `shards=4` or `timeout=4`.

2. **`durable_stats()` is public.** Built on 2026-12-16 on `Cache`, `FanoutCache`, `NullCache` and `CacheLike`, returning a new `DurableStats` `TypedDict`. Its shape is fixed before 1.0 freezes it: `busy`, `broken` and `lost_deletes`, each with a count for every operation, all zero on a handle that isn't durable (it used to be `{}`) and on a `NullCache`. It joins `CacheLike` because a test keeps the three signatures identical, and after 1.0 the protocols can't grow. A new operation or group may be added in 1.x; none is removed. Changelog entry, to add with step 1's:

    > `durable_stats()` on `Cache`, `FanoutCache` and `NullCache`, returning a `DurableStats` dict: the failures `durable=True` has answered as a miss on that handle, by group (`busy`, `broken`, `lost_deletes`) and operation. The `CacheLike` protocol has it too, so a hand-written fake checked with `isinstance(x, CacheLike)` needs it.

3. **`check()` reports an unreadable key.** A new scan, after step 0, for a row whose `key_type` or `tag_type` is unknown or whose key or tag bytes don't parse, naming the row's `id` and the reason. `fix=True` removes it with its value file and the totals. Safe because 1.x never adds a key encoding, so such a row is damage and not a newer release's work. Listing keeps raising rather than skip a key. The details that matter:
    - **The delete is `delete_version(id, store_seq)`**, not step 0's `delete_damaged(id)`, which re-tests column types in SQL, would match nothing here and would lose the finding.
    - **Read the columns untyped** (`get_ref`), since step 0 doesn't check the storage class of `key_type` and `tag_type`.
    - **Real damage usually hits one copy.** Key and tag live in the table and in an index, and a bad page changes one of them. The architect flipped one byte in either copy of a cut-down schema, and `DELETE` then failed with `SQLITE_CORRUPT_INDEX` until a `REINDEX`. So the scan reads the table's copy, and with `fix`, when `integrity_check` reports an index problem, `REINDEX` runs in a write transaction before any row is deleted. To decide while building: what happens when `REINDEX` fails because damage made two keys equal. Step 0 has the same gap today for `store_seq`, `expire_time` and `filename`, and the same fix covers it.
    - **The limit, to document:** a damaged key that still parses as another valid key can't be told from a real one. On a `FanoutCache`, a key that hashes to a different shard from the one it's in gives most of those away, so check that too.
    - **Tests:** damage planted by SQL (which keeps the index consistent) and by flipping a byte in the closed file, once in the table and once in the index; plain and `FanoutCache`; reported without `fix`, gone with it, and the listing working afterwards.
4. **Saved caches, opened on every test run.** Directories written by 1.0's release candidate, which is what 1.x promises to open, and by the released 0.6.11 wheel, which isn't promised but is what production upgrades from. Committed under `tests/fixtures/format-3/` with the script that made them: a plain cache and a 2-shard `FanoutCache` each, holding every key type, every value type in both serializers, a pickled value, a registered type, tags, queue items, an expiry far in the future, a value file, and settings that aren't the defaults (`size_limit`, `cull_limit`, `eviction_policy='none'`). Also the `compress` setting and all five compressed modes. One more cache lives in a `diskcache-oxide-format-3` subdirectory. The test copies a directory, opens it, compares every entry with the expected values, writes to it, and wants `check()` clean. Traps:
    - `.gitignore` has `*.sqlite`, so `git add` would silently skip every database: add `!tests/fixtures/**/*.sqlite`, and have the test assert each database exists before opening, since opening creates a missing one.
    - `tests/fixtures/** binary` in `.gitattributes`, or line-ending conversion on Windows can change a manifest.
    - Never open the copy with the standard library's `sqlite3` in the test's own process: closing it can drop our SQLite's file locks.
    - Keep the value files just over 64 KiB.
5. **The docs say what 1.x promises.** A "What 1.x promises" section on the [upgrading page](../docs-source/recipes/upgrading.qmd), linked from the README and the home page. Replace the "before 1.0" and "during 0.x" wording in the README, `index.qmd`, `upgrading.qmd`, `switching-from-diskcache.qmd`, `storage-and-wal.qmd`, the skill and the changelog's introduction. The roadmap page drops `AsyncCache` and the server from "Next" and says why. CLAUDE.md's Format tier becomes "a major bump". The rules for growing format 3 go into `schema.rs`, and `key.rs`'s comment on `MAX_DEPTH` is corrected.
6. **Project files.** `Development Status :: 5 - Production/Stable` in `pyproject.toml`; the roadmap plan and `vision.md` record decisions 2 to 7.
7. **The gate.** Steps 1 to 3 are patch tier by `scripts/release_tier.sh`, whose answer is a floor. For 1.0 take the full gate: every sanitizer lane, `mixed-version.sh` against 0.6.11 (its stages cover 0.1.2, 0.5.8 and 0.6.10 today, one of them asserting 0.5.8), Windows, and the 24-hour soak before the release, not after.
8. **Release.** The number is 1.0 and the next BUILD: 1.0.12 if it directly follows 0.6.11, higher if anything ships between them.

## Before the tag

- **0.6.11 has run in production for a few weeks** with nothing new found. It brings a new SQLite, `rusqlite` and Rust, and 1.0 shouldn't be their first long outing.
- **[Plan 39](39-release-builds-on-github.md)'s release pipeline has shipped one release already**, or 1.0 is built the old way. A first run of new release machinery is a poor match for 1.0.
- the-rust-architect has reviewed the finished work.

## After 1.0: a file path for a large value

Not part of 1.0: it's additive, needs no format change, and gets a plan of its own. This section answers Michael's question of 2026-12-16: can an open file handle hold back an eviction until it's closed?

**It could, but it shouldn't, and it doesn't need to.** Eviction can run in any process, so a hold would have to be recorded where all of them look. Then a crashed process holds its entry forever or somebody has to guess that it's dead, `size_limit` stops being a limit while handles are open, and a release that doesn't know about holds evicts anyway. Holding back eviction alone isn't enough either: an overwrite, a `delete` or a `clear()` takes the file just the same.

**Let the entry go and keep the file.** On disk a file lasts until its last name and its last open handle are gone. `read()` already relies on this: a `ValueReader` keeps reading a value that has been evicted. A path can have the same guarantee if the cache gives the file a second name, a hard link, for as long as the caller needs it:

```python
with cache.open_path('report:42') as path:  # the name isn't decided
    subprocess.run(['lp', path], check=True)  # stays whole, whatever happens to the entry
```

The entry can be evicted, overwritten or deleted inside the block. The cache drops its own name for the file, the caller's name still works, and the space is freed when the block ends. A trial on 2026-12-16 (macOS) linked a value file by hand and then forced its eviction: the cache's file was gone, the link and an already open reader both still gave every byte, and the link survived `check(fix=True)` and `clear()`.

What that plan has to settle:

- **Cleaning up after a crash.** A killed process leaves its link, and the link keeps the space. One folder per process with a lock file the process holds would let maintenance tell a dead owner's links from a live one's. Forked children need thought, since they inherit the lock.
- **Space.** Bytes kept only by a link are outside `volume()` and `size_limit`, as an open `ValueReader`'s are today.
- **Values with no raw file.** A compressed value, or one under 64 KiB, has no file holding its bytes, so it has to be written out first. Same API, not free.
- **Writing through the path** would change the cache's own copy while the entry is live, because it's the same file. Either the docs say read-only, or the link becomes a copy, which costs almost nothing where the filesystem can clone (APFS, Btrfs, XFS) and a full copy elsewhere.
- **Filesystems without hard links** (exFAT, some network mounts) need the copy anyway. Windows needs its own tests.
- **Web servers.** nginx opens an `X-Accel-Redirect` path after the Python code has returned, so a `with` block ends too early. It also runs as another user, and cache directories are owner-only (D-015). That case may be better served by a plain export, `cache.copy_to(key, dest)`, into a directory the app owns.
- **Older releases.** The links must live where an older release's `check(fix=True)`, sweeps and `remove_old_formats()` leave them alone, and links inside a shard or a versioned subdirectory would stop `remove_old_formats()` from removing that directory.

## Log

- 2026-12-16: drafted from the review Michael asked for. Step 1 built in a worktree.
- 2026-12-16, the-rust-architect's review: the direction is right, with five must-fixes and six should-fixes, all taken. Must-fix: (1) step 1 had missed the private `_open_fanout_keeping_stored`, which an existing test caught too; (2) step 2's `fix` would have raised on real page damage, where the table and its index disagree; (3) the tuple depth limit is part of the frozen format, against what `key.rs` says; (4) `.gitignore` would have kept the fixtures' databases out of the commit; (5) "never damages or drops it" had counterexamples, so promise 2 now says what an older worker does. Should-fix: the rules for growing format 3, which delete step 2 uses, parameters as well as methods in promise 4, `DjangoCache` in promise 3, wider fixtures and a 0.2.3 mixed run, and leftovers in step 1's files.
- 2026-12-16, Michael's answers to the open questions: the promise starts from 1.0 caches, `durable` keeps its name, `durable_stats()` goes public. Built the last as the new step 2 and renumbered the rest, so the step numbers in the entry above are the old ones. Every `FanoutCache` call in the code, tests, benchmarks, soak, docs and recipes was checked: all name `shards=` except the ones showing the error, and neither example app opens one.
