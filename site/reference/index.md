# API Reference

The public API of diskcache-oxide: Cache, FanoutCache, NullCache, ValueReader, the CacheLike, TransactionalCacheLike, ShardedCacheLike and StreamingCacheLike protocols, the Caches registry, exceptions, types and serialization, memoize, the coordination recipes, and SQLite utilities.

## Cache

Disk-backed cache backed by SQLite, shared safely across threads and processes.

[Cache](Cache.md#diskcache_oxide.Cache)  
A disk cache backed by SQLite, shared safely across threads and processes.

## Large values

The stream cache.read(key) returns, for a value read in pieces instead of all at once.

[ValueReader](ValueReader.md#diskcache_oxide.ValueReader)  
An open, read-only binary stream over one stored `bytes` value.

## FanoutCache

A cache sharded over several SQLite databases, so writers in many processes stop queueing on one write lock.

[FanoutCache](FanoutCache.md#diskcache_oxide.FanoutCache)  
A disk cache split over several SQLite databases (shards), so reads and writes on different keys don't queue on one file's locks.

## NullCache

Switched-off cache behaving as if every entry expires instantly.

[NullCache](NullCache.md#diskcache_oxide.NullCache)  
A switched-off cache, so app code needs no `if cache is None` checks.

[CacheLike](CacheLike.md#diskcache_oxide.CacheLike)  
What application code can rely on from a [Cache](../reference/Cache.md#diskcache_oxide.Cache), a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) or a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache).

[TransactionalCacheLike](TransactionalCacheLike.md#diskcache_oxide.TransactionalCacheLike)  
A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) with `transact()` and the queue calls (`push`, `pull`, `peek`, `peekitem`), which [Cache](../reference/Cache.md#diskcache_oxide.Cache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) both have and [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) doesn't.

[ShardedCacheLike](ShardedCacheLike.md#diskcache_oxide.ShardedCacheLike)  
A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) with a sharded cache's `transact(*, key, retry=False)`, which [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) both have.

[StreamingCacheLike](StreamingCacheLike.md#diskcache_oxide.StreamingCacheLike)  
A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) that stores a value from a source and reads it back as a stream, which [Cache](../reference/Cache.md#diskcache_oxide.Cache), [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) all do.

## DjangoCache

diskcache-oxide as a Django cache backend: 'BACKEND': 'diskcache_oxide.DjangoCache'.

[DjangoCache](DjangoCache.md#diskcache_oxide.DjangoCache)  
A Django cache backend on a diskcache-oxide [Cache](../reference/Cache.md#diskcache_oxide.Cache) (or a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) with `OPTIONS['shards']`).

## Caches

A registry of named caches under one base directory.

[Caches](Caches.md#diskcache_oxide.Caches)  
A registry of named caches under one base directory.

[CacheStats](CacheStats.md#diskcache_oxide.CacheStats)  
One cache's numbers, for an admin page. `error` says why it couldn't be read, if it couldn't.

[MaintenanceStats](MaintenanceStats.md#diskcache_oxide.MaintenanceStats)  
How background maintenance has gone on a cache in this process: `maintenance_stats()`.

[DurableStats](DurableStats.md#diskcache_oxide.DurableStats)  
The failures `durable=True` has answered as a miss or False on one handle: `durable_stats()`.

## Errors

Exceptions raised by cache operations.

[Timeout](Timeout.md#diskcache_oxide.Timeout)  
A lock stayed held, or a fork stayed pending, for longer than the cache's timeout.

[TransactionBusy](TransactionBusy.md#diskcache_oxide.TransactionBusy)  
A thread holding one cache's transaction couldn't begin another's, because another thread holds its write lock. It fails at once rather than waiting, since the holder could be waiting on a lock this thread holds.

[UnsafeValueError](UnsafeValueError.md#diskcache_oxide.UnsafeValueError)  
A pickle=False cache read a value that was stored with pickle.

[CorruptValueError](CorruptValueError.md#diskcache_oxide.CorruptValueError)  
A stored value couldn't be decoded: an unknown mode, or bytes that don't parse.

[ForeignValueError](ForeignValueError.md#diskcache_oxide.ForeignValueError)  
A stored value this build can't read but another might: an unknown mode, tag or extension (a newer version wrote it), or a time zone missing from this host.

[FormatMismatchError](FormatMismatchError.md#diskcache_oxide.FormatMismatchError)  
A database or manifest in a format this version doesn't support, where opening the cache's versioned subdirectory can't help: inside that subdirectory itself, or (from 0.2.3 and earlier) any cache made by a newer release. A cache directory that merely holds another format opens in its `diskcache-oxide-format-N` subdirectory instead (see the upgrading recipe).

[LayoutMismatchError](LayoutMismatchError.md#diskcache_oxide.LayoutMismatchError)  
The directory's layout doesn't match how it was opened: a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache) on a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) root or shard, a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) on a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache)'s directory, a shard opened as another index or count than it records, or a `shards=` that differs from the stored count. Also a `ValueError`, which is what these raised before.

[ForkedInsideTransactionError](ForkedInsideTransactionError.md#diskcache_oxide.ForkedInsideTransactionError)  
This process can't use the cache: it's the child of a fork that happened while a connection to the cache was open, inside a `transact()` block or from a hook running inside a cache call. Every call on that cache raises this in the child, reads included, for the life of the process, on a `durable=True` handle too, and so does leaving the inherited `transact()` block. The parent is unaffected. Fork outside the transaction, or start the process with spawn or forkserver (D-020).

[TransactionAborted](TransactionAborted.md#diskcache_oxide.TransactionAborted)  
A held transaction didn't commit and can't: it was rolled back (after an error inside it, or by another thread or an earlier exit), so nothing written in it will be committed. Raised by a write inside a transaction SQLite already rolled back (a full disk, an I/O error), and by a `with` block's exit, with no exception passing, when the block didn't commit. A `RuntimeError`, so code that catches that keeps working.

[CorruptKeyError](CorruptKeyError.md#diskcache_oxide.CorruptKeyError)  
A stored key couldn't be read: its bytes aren't a key this build wrote (a damaged page or file). Raised by iteration, which never skips a key it can't read.

[UnknownFileWarning](UnknownFileWarning.md#diskcache_oxide.UnknownFileWarning)  
`check()` found a file in a cache directory that no entry names (removed with `fix=True` when it's in a value folder and over an hour old).

[EmptyDirWarning](EmptyDirWarning.md#diskcache_oxide.EmptyDirWarning)  
diskcache's warning for an empty folder. Kept for code that imports it: `check()` never issues it, since empty value folders are normal on an open cache (`check(fix=True)` sweeps them).

## Types and serialization

Storing your own types without pickle, and the key type.

[register_type()](register_type.md#diskcache_oxide.register_type)  
Register `cls` in the process-wide [registry](../reference/registry.md#diskcache_oxide.registry), so every cache can store it without pickle.

[unregister_type()](unregister_type.md#diskcache_oxide.unregister_type)  
Remove `cls` from the process-wide [registry](../reference/registry.md#diskcache_oxide.registry). Returns whether it was registered.

[registered_types()](registered_types.md#diskcache_oxide.registered_types)  
The process-wide registrations, as `{name: cls}`.

[registry](registry.md#diskcache_oxide.registry)  
The process-wide [TypeRegistry](../reference/TypeRegistry.md#diskcache_oxide.TypeRegistry), consulted by every cache after the one passed as `types=`.

[TypeRegistry](TypeRegistry.md#diskcache_oxide.TypeRegistry)  
Types the codecs can store without pickle: per-type `encode` and `decode` functions, or a dataclass's fields.

[Key](Key.md#diskcache_oxide.Key)  
A cache key: `str`, `bytes`, `int` (64-bit), `float` (not NaN), `bool`, `None`, or a tuple of those, nested up to 32 deep. Only the exact types; keys compare by exact type, so `1`, `1.0` and `True` are three keys.

## Memoize

The typed wrapper memoize() returns, and its sentinels.

[Memoized](Memoized.md#diskcache_oxide.Memoized)  
A function wrapped by `memoize`: called as the function was, plus [\_\_cache_key\_\_](../reference/Memoized.md#diskcache_oxide.Memoized.__cache_key__).

[Memoizer](Memoizer.md#diskcache_oxide.Memoizer)  
What `cache.memoize(...)` returns: a decorator.

[ENOVAL](ENOVAL.md#diskcache_oxide.ENOVAL)  
diskcache's "no value" sentinel. Pass it as `default=` to tell a miss from a stored `None` (`cache.get(key, ENOVAL) is ENOVAL` only on a miss); `reset(key)` without a value reads the setting. A singleton that pickles by reference, and can't be stored as a value.

[UNKNOWN](UNKNOWN.md#diskcache_oxide.UNKNOWN)  
diskcache's "unknown value" sentinel, kept for code written against diskcache. A singleton that pickles by reference, and can't be stored as a value.

## Coordination

Locks, semaphores, throttles and other recipes that hold across every process on the machine.

[Lock](Lock.md#diskcache_oxide.Lock)  
A lock shared by every thread and process on the cache: `acquire()`, `release()`, [locked()](../reference/Lock.md#diskcache_oxide.Lock.locked), or `with lock:`. Not reentrant (see [RLock](../reference/RLock.md#diskcache_oxide.RLock)); any holder of the key can release it.

[RLock](RLock.md#diskcache_oxide.RLock)  
A reentrant lock shared by every thread and process on the cache: the thread holding it may take it again, and must release it as many times. Another thread or process waits.

[BoundedSemaphore](BoundedSemaphore.md#diskcache_oxide.BoundedSemaphore)  
A semaphore shared by every thread and process on the cache: at most `value` holders at once. Releasing more than were acquired raises `AssertionError`.

[throttle()](throttle.md#diskcache_oxide.throttle)  
A decorator allowing at most `count` calls every `seconds`, across every thread and process on the cache: a token bucket stored under `name` (the function's qualified name by default). A call with no token waits (`sleep_func`) until one is due.

[barrier()](barrier.md#diskcache_oxide.barrier)  
A decorator running the function under a lock made by `lock_factory(cache, key, expire=...)` ([Lock](../reference/Lock.md#diskcache_oxide.Lock), [RLock](../reference/RLock.md#diskcache_oxide.RLock), [BoundedSemaphore](../reference/BoundedSemaphore.md#diskcache_oxide.BoundedSemaphore), or one of your own): one caller at a time, everywhere.

[Averager](Averager.md#diskcache_oxide.Averager)  
A running average stored under `key`: `add(value)`, `get()`, `pop()`.

[memoize_stampede()](memoize_stampede.md#diskcache_oxide.memoize_stampede)  
`memoize` with cache stampede protection, as diskcache's: a result close to expiry is recomputed early, in a background thread, by one caller (Vattani et al., VLDB 2015), while every caller keeps getting the cached result. Results are stored as `(result, seconds it took)`.

## SQLite and System

Information about the bundled SQLite and environment.

[sqlite_version()](sqlite_version.md#diskcache_oxide.sqlite_version)  
The SQLite version reported at runtime by `sqlite3_libversion()`.

[sqlite_compile_options()](sqlite_compile_options.md#diskcache_oxide.sqlite_compile_options)  
The compile-time options of the linked SQLite (`PRAGMA compile_options`).

[BUNDLED_SQLITE_VERSION](BUNDLED_SQLITE_VERSION.md#diskcache_oxide.BUNDLED_SQLITE_VERSION)  
The SQLite version the bundled library was compiled from (the `SQLITE_VERSION` macro).
