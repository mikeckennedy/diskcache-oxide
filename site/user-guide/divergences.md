# Divergences from python-diskcache

diskcache-oxide's test suite is a conformance suite: the same black-box tests run against real diskcache 5.6.3 and against diskcache-oxide. Where they behave differently, it's on purpose, and it's written down here. Running one suite against two implementations turned out to be a bug detector pointed in both directions: most of the differences below are diskcache bugs the suite found, each with a reproduction in the repository's `upstream/` folder.

A divergence is never a way to skip a failing test. The full record, including test names and measurements, is [tests/DIVERGENCES.md](https://github.com/mikeckennedy/diskcache-oxide/blob/main/tests/DIVERGENCES.md).


# Summary

| Ref | Topic | diskcache 5.6.3 | diskcache-oxide |
|----|----|----|----|
| D-001 | Values | Pickles everything | msgpack or JSON with type tags; pickle opt-in; never unpickles unless opted in |
| D-002 | Database file | `cache.db` | `diskcache-oxide.sqlite` |
| D-003 | Clock | `time.time()` | Native; `clock=` to control it |
| D-004 | Keys | Anything picklable | `str`, `bytes`, `int`, `float`, `bool`, `None` and tuples of those; never pickled |
| D-005 | Minimum [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) | None; tiny limits silently empty the cache | 1 MiB, else `ValueError` |
| D-006 | Empty-cache [volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume) | Its own value | A different value |
| D-007 | [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) | Subclasses `Exception` | Subclasses `TimeoutError` |
| D-008 | Top-level NaN | Reads back as `None` | Round-trips |
| D-009 | Truthiness | Empty cache is falsy | [Cache](../reference/Cache.md#diskcache_oxide.Cache) always truthy, [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) falsy |
| D-010 | [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) | Can stop after 100 rows | Removes every expired entry |
| D-011 | [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear) | Also deletes writes made while it runs | Removes only what existed when it started |
| D-012 | Fork during another thread's write | Child's writes stall for the timeout | Child can always write |
| D-013 | Missing value file | Miss, but the key still reads as present | Miss, and the row is removed |
| D-014 | `expire=True`, `timeout=True` | Treated as `1` | `TypeError` |
| D-015 | New directory permissions | Follow the umask | `0700` |
| D-016 | Reading a large value during an overwrite | Occasional spurious miss | Always the old or new value |
| D-017 | Connections and fds | One connection per thread | A bounded pool |
| D-018 | [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) | Closes only the calling thread's connection | Closes every connection |
| D-019 | Opening an existing cache, and reading | Opening writes to the database | Neither writes, unless the open changes settings; background maintenance writes when it has work, and hourly (`maintenance_interval=0` for none) |
| D-020 | Forking inside your own transaction, or a cache call | Child stalls for the timeout | The child can't use that cache: every call raises [ForkedInsideTransactionError](../reference/ForkedInsideTransactionError.md#diskcache_oxide.ForkedInsideTransactionError) (a `RuntimeError`) at once |
| D-021 | [directory](../reference/Cache.directory.md#diskcache_oxide.Cache.directory) | Optional (temp dir) | Required |
| D-022 | `disk=`, `eviction_policy=` | Supported | No `disk=`; least-recently-stored or `'none'`, read on every write; LRU and LFU refused |
| D-023 | SQLite memory | 32 MiB cache + 64 MiB mmap per thread | 1 MiB per pooled connection |
| D-024 | WAL file size | Can grow past 1 GiB and stay there | Trimmed; checkpointed by maintenance, and by [checkpoint()](../reference/Cache.checkpoint.md#diskcache_oxide.Cache.checkpoint) on demand |
| D-025 | A key iterator used by two threads at once | `ValueError` from the generator | `ValueError`, from a native iterator with no `send()` or [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) |
| D-026 | [pop](../reference/Cache.pop.md#diskcache_oxide.Cache.pop) of a value it can't read | Row is deleted, then the decode fails | Decodes first, so the row stays unless no build could read it |
| D-027 | A call behind a pending fork | Never waits: there's no fork barrier | Waits within its [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout), then raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) |
| D-028 | An outage on a single-key call | [Cache](../reference/Cache.md#diskcache_oxide.Cache) raises; [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) answers [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) alone as a miss | Raises by default; `durable=True` answers it as a miss or `False`, and reports it |
| D-029 | `with cache.transact() as tx:` | `tx` is `None`; a second handle's [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact) inside waits out the timeout | `tx` is the cache; every handle on the directory joins the outer transaction |
| D-030 | A transaction on a second, busy cache | Waits for the timeout; `retry=True` loops on any `OperationalError` | [TransactionBusy](../reference/TransactionBusy.md#diskcache_oxide.TransactionBusy) at once; `retry=True` retries only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) |
| D-031 | Ending a transaction on another thread | "May not be shared between threads" | Allowed, within its [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout); the owner's exit raises unless it committed |
| D-032 | [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) shard count | Not recorded; a different `shards=` quietly misroutes keys | Recorded in a manifest; a different `shards=` keeps it with a warning, or raises with `raise_on_mismatch=True` |
| D-033 | Which shard a key lives in | adler32; no [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys) | XXH3-64, frozen in the format; `shard_of(key)`; [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys) merges the shards in sorted order |
| D-034 | A busy shard on a single-key call | Swallows [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) (10 ms default); [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) swallows any `OperationalError` | Raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout); `durable=True` answers it as a miss and reports it |
| D-035 | [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear), [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire), [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) over the shards | Retries each shard forever | One [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout) for the call; raises with `failed_shards` and `removed` |
| D-036 | [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) | Divided as a float, no minimum; reads shard 0's share | Split as integers, 1 MiB per shard minimum; reads back as the total |
| D-037 | `max_connections` | One connection per thread per shard (264 fds at 64 threads) | A total across the shards; fds within `2 × max_connections + 2 × shards` |
| D-038 | [Cache](../reference/Cache.md#diskcache_oxide.Cache) and [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) on each other's directory | Quietly creates or reuses a database | [LayoutMismatchError](../reference/LayoutMismatchError.md#diskcache_oxide.LayoutMismatchError), creating nothing |
| D-039 | [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) constructor and features | `FanoutCache(path, 4)`; [cache()](../reference/DjangoCache.cache.md#diskcache_oxide.DjangoCache.cache), `deque()` and `index()` sub-collections, [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) | [shards](../reference/FanoutCache.shards.md#diskcache_oxide.FanoutCache.shards) is keyword-only; no sub-collections; [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read), tags, [stats()](../reference/Cache.stats.md#diskcache_oxide.Cache.stats), [check()](../reference/Cache.check.md#diskcache_oxide.Cache.check) and the rest as on [Cache](../reference/Cache.md#diskcache_oxide.Cache) |
| D-040 | [FanoutCache.transact()](../reference/FanoutCache.transact.md#diskcache_oxide.FanoutCache.transact) | Locks every shard; `tx` is `None` | `transact(*, key)` locks one shard and refuses other shards' keys |
| D-041 | Your own types | A `Disk` subclass, or pickle | [register_type()](../reference/register_type.md#diskcache_oxide.register_type) per type; stored tagged, read by an allowlist; never pickled |
| D-042 | Large values' folders | Two levels (65,536 folders); a folder goes with its last file | One level (at most 256); empty ones go at the last close, in [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear), and hourly by maintenance |
| D-043 | A large write after the cache's folder was deleted | Re-creates the folders and succeeds | `OSError`; nothing is re-created |
| D-044 | Key equality | `1` and `1.0` are one key; `True` another | `1`, `1.0` and `True` are three keys |
| D-045 | `memoize(typed=True)` | Adds each argument's class to the key | Adds each argument type's name |
| D-046 | [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys) across key types | Numbers, then text, then bytes | `str` keys, then the other types in a fixed order |
| D-047 | `retry=` | Positional; `cache[k]` retries forever | Keyword-only; `cache[k]` raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) |
| D-048 | A memoized function's arguments | Anything picklable | Key types only, checked before the call |
| D-049 | [stats()](../reference/Cache.stats.md#diskcache_oxide.Cache.stats) | Persisted and shared; [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) writes while on | Per process, in memory; [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) never writes |
| D-050 | [check()](../reference/Cache.check.md#diskcache_oxide.Cache.check) | Warns on every empty folder and stray file; fixes a wrong size | Skips empty folders and files under an hour old; removes a wrong-size entry |
| D-051 | The coordination recipes | Work on any cache; [throttle](../reference/throttle.md#diskcache_oxide.throttle) breaks after its bucket expires | Refuse [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) and durable caches; [throttle](../reference/throttle.md#diskcache_oxide.throttle) fixed; [RLock](../reference/RLock.md#diskcache_oxide.RLock) owner has a nonce |
| D-052 | Tag equality | Numeric: `evict(1)` removes `1`, `1.0` and `True` | Exact type, as keys: three tags |
| D-053 | [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) under `eviction_policy='none'` | Returns 0 after removing expired entries | Returns how many it removed |
| D-054 | A queue's keys | Any key in the range: a float, `'user-9'`, another queue's items | Only keys of the queue's exact shape |
| D-055 | [peek()](../reference/Cache.peek.md#diskcache_oxide.Cache.peek), [peekitem()](../reference/Cache.peekitem.md#diskcache_oxide.Cache.peekitem) | Delete expired heads; hang on a missing value file | Write only what [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) would; pass over a missing file |
| D-056 | [pull()](../reference/Cache.pull.md#diskcache_oxide.Cache.pull) | Deletes, then decodes: an unreadable item is lost | Decodes, then deletes: it stays queued |
| D-057 | [push()](../reference/Cache.push.md#diskcache_oxide.Cache.push) past its range, a bad `side` | Leaves the range, then `IntegrityError`; `KeyError` | `OverflowError`; `ValueError` |
| D-058 | Windows: deleting or overwriting a large value while it's being read | Leaks its file, outside [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) | Removes it |
| D-059 | A directory holding another diskcache-oxide format | (no such thing) [directory](../reference/Cache.directory.md#diskcache_oxide.Cache.directory) is the one passed | Opens `diskcache-oxide-format-N` inside it; [directory](../reference/Cache.directory.md#diskcache_oxide.Cache.directory) says so |
| D-060 | `len()` and iteration | Count and list expired entries until something removes them | Leave them out the moment they expire |
| D-061 | Between calls | Nothing happens: expired rows, an over-limit cache and stray files wait for a call | Background maintenance looks after every open cache, every 5 minutes by default |
| D-063 | An int past 4,300 digits, `pickle=True` | Pickled and stored | `ValueError` from Python's digit limit |
| D-064 | [incr](../reference/Cache.incr.md#diskcache_oxide.Cache.incr) or [decr](../reference/Cache.decr.md#diskcache_oxide.Cache.decr) with an infinity or a NaN | Adds it; a NaN result reads back as `None` and breaks the counter | `ValueError` |
| D-065 | `set(key, value, read=True)` | A file object only; an iterable raises; [read](../reference/Cache.read.md#diskcache_oxide.Cache.read) by position | A file object or an iterable of chunks; a `str` is `TypeError`; keyword-only |
| D-066 | `read(key)`, `get(key, read=True)` | A file handle if the value is in a file, else the value itself | A [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) for every `bytes` value; `TypeError` for other types |
| D-067 | When a source is read | Under the write lock inside [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact); [expire](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) counts from the call | Outside every lock; refused inside [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact); [expire](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) counts from the commit |
| D-068 | A value file's contents | The value's own bytes | A zstd frame when a stream shrinks by a fifth (or any large value, by opt-in); its reader doesn't seek |
| D-069 | A large [add](../reference/Cache.add.md#diskcache_oxide.Cache.add) on a key that's there, behind another transaction | Waits for the write lock, then [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) | `False` at once, no file written |
| D-070 | A large value's old file after [delete](../reference/Cache.delete.md#diskcache_oxide.Cache.delete) or an overwrite | Removed before the call returns | Removed a moment later by a thread of the library's own |


# Safety


## D-001: no pickle by default

diskcache pickles every value. diskcache-oxide stores `str` and `bytes` raw and everything else as msgpack or tagged JSON. A value the format can't represent exactly raises `TypeError` at [set()](../reference/Cache.set.md#diskcache_oxide.Cache.set) unless the cache was opened with `pickle=True`. A cache opened without it never unpickles: reading a pickled value written by a `pickle=True` peer raises [UnsafeValueError](../reference/UnsafeValueError.md#diskcache_oxide.UnsafeValueError) and leaves the row alone. Unpickling runs code from whatever is in the cache directory, and silently pickling hides values that were never meant to be cached. See [Serialization](serialization.md).


## D-015: owner-only directories

A cache directory diskcache-oxide creates, and its value-file subdirectories, are `0700`. On Windows there are no mode bits: a new directory inherits its parent's access control list. Existing directories are never changed. Anyone who can write to a cache directory can poison the cache, and its contents (keys with IP addresses in them, for example) can be private.


## D-021: [directory](../reference/Cache.directory.md#diskcache_oxide.Cache.directory) is required

diskcache creates a temporary directory if you don't give one. A cache directory is shared state and a security boundary, and an implicit temp directory is almost never what a multi-process app wants.


# Correctness


## D-008: NaN round-trips

In diskcache, `set('k', float('nan'))` succeeds but `get('k')` returns `None`, ignoring any default. In diskcache-oxide it's a float like any other.


## D-010: [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) removes everything that has expired

diskcache's [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) works in chunks of 100, and when expired entries share one expiry time it stops after the first chunk. With 250 such entries, one call removes 100. diskcache-oxide removes all of them, still in chunks so writers can get in between.


## D-011: [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear) keeps concurrent writes

diskcache's [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear) keeps deleting until the cache is empty, including entries written while it runs. In a reproduction with 50,000 entries and a concurrent writer, it deleted 76,000 writes that had already succeeded, and its running time grew with the write rate. diskcache-oxide's [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear) removes only entries that existed when it started, and always finishes. `evict(tag)` is bounded the same way.


## D-013 and D-016: large values under pressure

If a large value's file disappears, diskcache returns the default but the key still reads as present in `in` and `len`. diskcache-oxide treats it as a miss and removes the orphaned row.

When one process overwrites a large value while others read it, diskcache occasionally returns the default for a key that was never deleted, which makes callers recompute a hot value for nothing. diskcache-oxide's readers detect the overwrite and retry, so they always get a whole value, old or new.


## D-014: no booleans for numbers

`bool` is an `int` subclass, so in diskcache `expire=True` is a one-second TTL and `expire=False` stores an already-expired entry. diskcache-oxide raises `TypeError`: a bool there is almost always an argument in the wrong position.


# Processes and forks


## D-012: forks while another thread writes

When a process forks while another of its threads is in a write transaction, diskcache's child inherits a lock nobody in the child will release, and its first write stalls for the full timeout (60 seconds by default). Under a busy read/write load that hits 20-50% of forks. diskcache-oxide's fork barrier waits for in-flight transactions before the fork, so the child can always write. See [Concurrency and forks](concurrency-and-forks.md).


## D-020: forking inside your own transaction

CPython won't let a library stop a fork, and a transaction held by the forking thread itself can't be waited for. In diskcache the child stalls behind it. In diskcache-oxide the child can't use that cache at all: every call on it raises `RuntimeError` immediately, reads included, and the parent gets a `RuntimeWarning`. The same goes for a fork from code running inside a cache call that has its connection out, such as a pickle hook reading a small value. A child like that would otherwise run without the locks SQLite thinks it holds, reading stale data and losing its writes; [Concurrency and forks](concurrency-and-forks.md#forking-from-inside-your-own-transaction) has the details.


# Transactions


## D-029: `tx` is the cache, and every handle shares it

diskcache's `with cache.transact() as tx:` binds `tx` to `None`, and a second [Cache](../reference/Cache.md#diskcache_oxide.Cache) on the same directory has its own connection, so its [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact) inside the first one's block waits for the write lock until it times out. In diskcache-oxide `tx` is the cache itself, and on the thread that entered the block every call on that directory runs in the transaction, through any handle: a [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact) on a second handle joins the outer one instead of waiting. Other threads' calls never join it. See [Transactions](transactions.md).


## D-030: [TransactionBusy](../reference/TransactionBusy.md#diskcache_oxide.TransactionBusy), and what `retry=True` retries

Inside one cache's transaction, diskcache's [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact) on a second cache waits for its write lock until it times out, and `retry=True` loops on any `sqlite3.OperationalError`. When another thread holds that lock, diskcache-oxide raises [TransactionBusy](../reference/TransactionBusy.md#diskcache_oxide.TransactionBusy), a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) subclass, at once: that thread could be waiting for a lock this one holds, and no timeout setting fixes that. `retry=True` retries a plain [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) and never [TransactionBusy](../reference/TransactionBusy.md#diskcache_oxide.TransactionBusy), and checks for `Ctrl-C` between attempts.


## D-031: a transaction can end on another thread

diskcache says a transaction "may not be shared between threads". In diskcache-oxide any thread may commit or roll back the owner's transaction through its [__exit__](../reference/Cache.__exit__.md#diskcache_oxide.Cache.__exit__), within the transaction's [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout). A commit that can't run in time raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) and rolls back, and the owner's own exit afterwards raises [TransactionAborted](../reference/TransactionAborted.md#diskcache_oxide.TransactionAborted) (a `RuntimeError`) unless the transaction committed, so a `with` block never exits cleanly when its writes are gone. An owner's exit during another thread's commit waits for the outcome.


# Resources


## D-017 and D-018: bounded connections

diskcache opens a connection for every thread that uses a cache, so 64 threads hold 131 files open in the cache directory, and [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) closes only the calling thread's connection. diskcache-oxide uses a pool per database file, at most `max_connections` (default 8), and the last [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) closes every connection, so the directory is safe to move or delete afterwards.


## D-019: opening doesn't write

Opening an existing diskcache commits a write transaction even when nothing changed. diskcache-oxide's open, and reads after it, never write, so a read-mostly worker doesn't take the write lock just by opening its cache. Background maintenance (D-061) is the one writer you didn't call: it writes when it has work, and once an hour per cache to coordinate the processes, even with none. For a read-only replica or a backup, pass `maintenance_interval=0`. Maintenance is off for a cache in a process only when every handle opened on it there asked for 0; an earlier handle that asked for an interval keeps it on until every handle on the cache has closed.


## D-023: bounded SQLite memory

diskcache's default is a 32 MiB page cache and a 64 MiB memory map per connection, with one connection per thread. diskcache-oxide's `sqlite_cache_size` defaults to 256 pages (1 MiB) per pooled connection, so SQLite's memory per directory stays around 8 MiB per process.


## D-024: a WAL that shrinks

With readers in other processes, a burst of writes makes SQLite's write-ahead log grow to fit the burst and stay that size: hundreds of MiB to over 1 GiB beside a database of a few MiB. diskcache-oxide trims the log whenever it resets (`wal_size_limit`), offers [checkpoint()](../reference/Cache.checkpoint.md#diskcache_oxide.Cache.checkpoint) to empty it on demand, checkpoints a large log at [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close), and can checkpoint automatically with `wal_checkpoint='auto'`, which tries a few times in a row so that a reader in flight in another process doesn't defeat it. Background maintenance (D-061) also checkpoints a log grown past half of `wal_size_limit`, in `manual` mode too. Its checkpoint never waits for readers: with busy readers in other processes it copies what it can each interval but doesn't keep the log bounded, so `auto` or an explicit [checkpoint()](../reference/Cache.checkpoint.md#diskcache_oxide.Cache.checkpoint) is still the answer there. See [Storage and WAL](storage-and-wal.md).


# API differences

- **D-002:** the database file is `diskcache-oxide.sqlite`, so the two libraries never misread each other's files.
- **D-003:** the clock is read natively; pass `clock=` to control it in tests.
- **D-004:** keys are `str`, `bytes`, `int` (64-bit), `float`, `bool`, `None`, or tuples of those, nested up to 32 deep. Only those exact types: a subclass (`IntEnum`, `StrEnum`, a `namedtuple`), a `list`, a `frozenset` or an int past 64 bits raises `TypeError`, and a NaN raises `ValueError`. Keys are never pickled.
- **D-005:** [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) must be at least 1 MiB. In diskcache, a limit below the empty database's size silently evicts every value, including the one just stored.
- **D-006:** an empty cache's [volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume) differs, so a [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) leaves slightly different room.
- **D-007:** [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) subclasses `TimeoutError`, so `except TimeoutError` catches it too.
- **D-009:** `bool(Cache)` is always True and `bool(NullCache)` is False, so `if cache:` means "caching is on".
- **D-022:** there's no `disk=` and there won't be: a Python `Disk` class would put Python code on every read and write; `serializer=` and [register_type()](../reference/register_type.md#diskcache_oxide.register_type) cover what it was for. `eviction_policy=` is `'least-recently-stored'` (the default) or `'none'`, stored in the cache and read inside every write, so a change made by one process applies to every other at its next write. Least-recently-used and least-frequently-used raise `ValueError`, because they make every [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) a write (see the [roadmap](roadmap.md)). Tags are always indexed, so there's no `tag_index` setting.
- **D-041:** a type the codec doesn't know is registered per type with `register_type(cls, name=..., encode=..., decode=...)` (a dataclass needs only a name), process-wide or per cache with `types=`. It's stored as a tagged value and read back only where the name is registered, so nothing is imported by name; a registered type is never pickled; a `decode` error about the row is a [CorruptValueError](../reference/CorruptValueError.md#diskcache_oxide.CorruptValueError) with yours as `__cause__`. See [Your own types](serialization.md#your-own-types).
- **D-028:** `Cache(..., durable=True)` has no counterpart in diskcache. It answers an outage on a single-key call as a miss or `False`, and it can drop writes. Beginning a transaction, and anything inside one, still raises. See [A cache that can't take a request down](getting-started.md#a-cache-that-cant-take-a-request-down).
- **D-042:** a large value's file sits one folder deep, in at most 256 folders. A delete removes only the file; the last close in a process removes folders left empty and untouched for 30 seconds, [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear) removes the ones it emptied, and background maintenance (D-061) runs the same sweep hourly, on a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache)'s shards too (their close skips it). Before this, empty folders were never removed and a long-lived cache could hold 65,536 of them, about 257 MiB on ext4. See [Storage and WAL](storage-and-wal.md).
- **D-043:** if a cache's folder is deleted while a process has it open, that process's next large write raises `OSError` instead of re-creating the folder. Delete a cache's folder only with every process stopped.
- **D-044:** keys are compared by exact type: `1`, `1.0` and `True` are three keys, as are `0` and `False`, while `0.0` and `-0.0` are one. diskcache compares through SQLite, so `1` and `1.0` are one key there.
- **D-045:** `memoize(typed=True)` adds each argument type's name (`'builtins.int'`) to the key, where diskcache adds the class itself, which can't be a key without pickle.
- **D-046:** [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys) gives every `str` key first, in code-point order, then `None`, `False`, `True`, ints, floats, bytes and tuples, each in value order; `prefix=` walks `str` keys only. It's the order of the stored bytes, so it's an index scan and the same across a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache)'s shards.
- **D-047:** `retry=` is keyword-only and a strict `bool`, and retries only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout). Dict syntax never retries: `cache[k]` raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) after [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout), where diskcache's waits forever.
- **D-048:** a memoized function's arguments must be key types, checked before the function runs; leave out one that can't be (a connection, a client) with `ignore=`.
- **D-049:** [stats()](../reference/Cache.stats.md#diskcache_oxide.Cache.stats) counts hits and misses per process, in memory, so a [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) never writes. Every handle on a directory in one process shares the counts; other processes' aren't included, and a restart or a forked child starts at zero.
- **D-050:** [check()](../reference/Cache.check.md#diskcache_oxide.Cache.check) doesn't report empty value folders (normal on an open cache) and leaves files under an hour old alone, since a writer may own them. A value file of the wrong size was cut short by a crash, so `fix=True` removes its entry rather than correct the size and serve the short bytes.
- **D-051:** the coordination recipes refuse a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) or `durable=True` cache, refuse to wait inside their own cache's transaction, give [RLock](../reference/RLock.md#diskcache_oxide.RLock) a per-process owner nonce, and fix [throttle](../reference/throttle.md#diskcache_oxide.throttle)'s two bugs (upstream bugs 13 and 14). See [Coordination](coordination.md).
- **D-052:** tags are compared by exact type, as keys are: `1`, `1.0` and `True` are three tags, and a tuple can be one. diskcache compares them through SQLite, so its `evict(1)` removes all three and a `True` tag reads back as `1`. `tag=` is keyword-only on [set](../reference/Cache.set.md#diskcache_oxide.Cache.set) and [add](../reference/Cache.add.md#diskcache_oxide.Cache.add).
- **D-053:** under `eviction_policy='none'`, [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) returns how many expired entries it removed; diskcache's returns 0 (upstream bug 15).
- **D-054 to D-057:** the queue calls. A queue's items are only keys of its exact shape, so floats, ordinary keys that share the prefix and nested queues never mix in (upstream bugs 17 and 18); [peek()](../reference/Cache.peek.md#diskcache_oxide.Cache.peek) and [peekitem()](../reference/Cache.peekitem.md#diskcache_oxide.Cache.peekitem) write only what [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) would and never hang on a missing value file (bug 16); [pull()](../reference/Cache.pull.md#diskcache_oxide.Cache.pull) decodes before it deletes, on every path, so an item this process can't read stays queued; and [push()](../reference/Cache.push.md#diskcache_oxide.Cache.push) raises `OverflowError` rather than leave its range or overwrite a key. See [Work queues](../recipes/work-queues.md).
- **D-058:** on Windows, diskcache can't delete a value file while any reader has it open (Python's `open()` doesn't share delete) and ignores the failure, so the file stays with nothing pointing at it (upstream bug 19); one test left 154 files for 6 entries. diskcache-oxide's readers allow the delete, so nothing leaks.
- **D-059:** when a cache directory holds a cache in another diskcache-oxide format (after an upgrade or a rollback), the cache opens in the subdirectory `diskcache-oxide-format-N` with a warning, and every later open uses it; [directory](../reference/Cache.directory.md#diskcache_oxide.Cache.directory) reports where the cache really is. [remove_old_formats()](../reference/Cache.remove_old_formats.md#diskcache_oxide.Cache.remove_old_formats) cleans up older formats once the old workers are gone. See [Upgrading across a format change](../recipes/upgrading.md).
- **D-060:** an expired entry leaves `len()`, [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys), `iter()` and `reversed()` the moment it expires, as it already left [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) and `in`. diskcache keeps counting and listing it until a [set()](../reference/Cache.set.md#diskcache_oxide.Cache.set), [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) or [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) removes its row. Nothing is written by the check: the row and its space, in [volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume), stay until a [set()](../reference/Cache.set.md#diskcache_oxide.Cache.set), [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) or [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) removes them, or background maintenance does (D-061).
- **D-061:** one thread per process removes expired entries, trims a cache left over its size limit, checkpoints a grown write-ahead log and clears stray temporary files, every `maintenance_interval` (default 5 minutes, 0 for off), with the caches and the processes taking turns. It never waits for a lock and holds the write lock only for short chunks, so a request in the same process waits at most one chunk (about 130 µs for 100 small rows); a writer in another process can wait for a few chunks, never past the turn's 50 ms. So an explicit [expire()](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) or [cull()](../reference/Cache.cull.md#diskcache_oxide.Cache.cull) can return less than diskcache's would, [volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume) changes between calls, and a cache held open for an hour is written once to coordinate, even with nothing to do. See [Background maintenance](storage-and-wal.md#background-maintenance).
- **D-062:** the Django backend is diskcache-oxide's own, not a port of `diskcache.DjangoCache`: `'BACKEND': 'diskcache_oxide.DjangoCache'` with `OPTIONS` in [Cache](../reference/Cache.md#diskcache_oxide.Cache)'s keyword names, a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache) unless `OPTIONS['shards']`, a 1.0 s lock wait and errors that raise unless [durable](../reference/Cache.durable.md#diskcache_oxide.Cache.durable) (diskcache's is always a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), 8 shards by default, and its writes retry a 10 ms wait silently, for as long as the lock is held), [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) a no-op, `MAX_ENTRIES` refused rather than ignored, `pickle=True` by default (Django caches responses and model instances), and [incr](../reference/Cache.incr.md#diskcache_oxide.Cache.incr) the engine's atomic one, so a `bool`, `Decimal`, `IntEnum` or an int past 64 bits raises `TypeError` where Django's locmem backend adds it. No `read=`, `deque()`, `index()`, `cache(name)`, [memoize](../reference/Cache.memoize.md#diskcache_oxide.Cache.memoize) or tag-index calls. See [Django cache backend](django.md).
- **D-063:** an int past Python's int-to-str digit limit (4,300 digits by default, `sys.get_int_max_str_digits()`), top-level or nested, raises `ValueError` at [set](../reference/Cache.set.md#diskcache_oxide.Cache.set) even with `pickle=True`, where diskcache pickles it. Big ints are stored as decimal text, and only a type the format can't hold or a lone surrogate inside a value falls back to pickle. Raising the interpreter's limit lifts it.
- **D-064:** [incr](../reference/Cache.incr.md#diskcache_oxide.Cache.incr) and [decr](../reference/Cache.decr.md#diskcache_oxide.Cache.decr) raise `ValueError` for a `delta` or `default` that is an infinity or a NaN. diskcache adds it, and a counter that reaches NaN that way is stored as NULL: it reads back as `None`, and the next [incr](../reference/Cache.incr.md#diskcache_oxide.Cache.incr) raises `TypeError`. A counter that overflows still becomes an infinity, and stays readable.
- **D-065:** `read=True` means "this value is a source": a binary file object, or an iterable of bytes-like chunks, which diskcache refuses. `bytes` is still stored as itself. A `str`, or a source that yields one (a file opened in text mode), raises `TypeError` with nothing stored, where diskcache fails part way through the write. [read](../reference/Cache.read.md#diskcache_oxide.Cache.read) is keyword-only. See [Large values](large-values.md).
- **D-066:** [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) and `get(key, read=True)` return a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) for every `bytes` value, wherever it's stored, and raise `TypeError` for any other type. diskcache returns a file handle only when the value happens to live in a file and the value itself otherwise ([bug 20](https://github.com/mikeckennedy/diskcache-oxide/blob/main/upstream/README.md)), so the caller can't know what it will get. A [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) is a stream, not a file: no `name`, no `fileno()`, and iterating it yields 1 MiB chunks. It keeps the version it opened, and is the one thing that holds a file open after [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close).
- **D-067:** a source is read with nothing held, then committed in one step. So [expire](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) counts from the commit, a slow source holds up nobody, a `retry=True` call reads its source once, and `read=True` inside this thread's [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact) raises `RuntimeError`: diskcache reads the source there with the write lock held for as long as it takes.
- **D-068:** a value stored from a source is compressed with zstd in its file, at the cache's [compress](../reference/Cache.compress.md#diskcache_oxide.Cache.compress) level (3 by default), unless its first MiB doesn't shrink by a fifth. Values passed whole compress only with `compress_all=True` or `compress=` on the call. Every read returns what was stored; a reader over a compressed value reads forwards only, and [volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume) counts bytes on disk. Releases before 0.6.10 raise [ForeignValueError](../reference/ForeignValueError.md#diskcache_oxide.ForeignValueError) on a compressed value and leave it alone.
- **D-069:** an [add](../reference/Cache.add.md#diskcache_oxide.Cache.add) whose value is 64 KiB or more first checks, without waiting, whether the key is there. If it is, the [add](../reference/Cache.add.md#diskcache_oxide.Cache.add) returns `False` at once and writes nothing, even while another thread or process holds a write transaction, where diskcache waits for the lock and raises [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout). A smaller or streamed [add](../reference/Cache.add.md#diskcache_oxide.Cache.add) still waits.
- **D-070:** the file of a large value that was deleted or replaced is removed by a thread of the library's own just after the call returns, so the call never waits on the filesystem. The value is gone at once; only a directory listing can see the file for a moment. [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close), [clear()](../reference/Cache.clear.md#diskcache_oxide.Cache.clear), [check()](../reference/Cache.check.md#diskcache_oxide.Cache.check) and interpreter exit wait for queued removals.
- **D-025:** `iter(cache)` and [iterkeys()](../reference/Cache.iterkeys.md#diskcache_oxide.Cache.iterkeys) return a native iterator, not a generator. Two threads calling `next()` on the same one at once get `ValueError` at once, as with a shared generator.


## FanoutCache (D-032 to D-040)

These are covered together in [FanoutCache: sharded caches](fanoutcache.md), and listed against diskcache's in [Switching from python-diskcache](switching-from-diskcache.md#fanoutcache).

- **D-032:** the shard count is part of where every key lives, so it's recorded, and a different `shards=` never changes it: the cache opens with the stored count and logs a warning, or raises [LayoutMismatchError](../reference/LayoutMismatchError.md#diskcache_oxide.LayoutMismatchError) with `raise_on_mismatch=True`, instead of quietly losing data and atomicity.
- **D-033:** the hash is fixed by its definition and part of the format, and `iterkeys(prefix=)` gives [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) the ordered listing [Cache](../reference/Cache.md#diskcache_oxide.Cache) has.
- **D-034:** a silently dropped write and a hang are both worse than an error the caller chose how to handle; `durable=True` is that choice.
- **D-035:** a maintenance job must finish in bounded time, and when it can't, it must say what it did.
- **D-036 and D-037:** budgets (size, connections, file descriptors) follow configuration, not the number of threads or shards. With 8 shards and every thread touching every shard, diskcache's [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) holds 40 file descriptors at 1 thread, 152 at 8, 536 at 32 and 1,048 at 64; diskcache-oxide's holds 32 at every count. Under a 256-descriptor limit (a macOS shell over ssh, many launchd jobs and containers) diskcache's [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) fails at 15 threads with `sqlite3.OperationalError: unable to open database file`, and sooner once [close()](../reference/Cache.close.md#diskcache_oxide.Cache.close) has left connections open (D-018).
- **D-038:** a typo shouldn't leave a directory that neither kind of cache can open, or a shard written behind the [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache)'s back.
- **D-039:** [shards](../reference/FanoutCache.shards.md#diskcache_oxide.FanoutCache.shards) is keyword-only so that the second positional argument is [timeout](../reference/Cache.timeout.md#diskcache_oxide.Cache.timeout), as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). The sub-collections would need their own design across shards, so they aren't copied from diskcache (see the [roadmap](roadmap.md)). Everything else on [Cache](../reference/Cache.md#diskcache_oxide.Cache), apart from the queue calls, works on a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) too.
- **D-040:** holding every shard's lock would serialize the whole cache behind one transaction, which is what sharding exists to avoid.


# diskcache-community

[diskcache-community](https://github.com/secondwindoss/diskcache-community) is an actively maintained fork of diskcache, and the conformance suite can run against it too. It has fixed some of the same bugs (D-012, D-018, D-019, and the `0700` directories of D-015) and keeps others (D-008, D-016, D-017). The full comparison is at the end of [tests/DIVERGENCES.md](https://github.com/mikeckennedy/diskcache-oxide/blob/main/tests/DIVERGENCES.md).
