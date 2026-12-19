# Cache

A disk cache backed by SQLite, shared safely across threads and processes.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L275-L1452)

``` python
Cache(
    directory,
    timeout=None,
    *,
    size_limit=None,
    cull_limit=None,
    eviction_policy=None,
    compress=None,
    compress_all=None,
    serializer="msgpack",
    pickle=False,
    types=None,
    clock=None,
    max_connections=None,
    sqlite_cache_size=None,
    wal_size_limit=None,
    wal_checkpoint="manual",
    on_decode_error=None,
    durable=False,
    maintenance_interval=None,
)
```

Every thread and process that opens the same directory shares one cache. The API follows `diskcache.Cache`; the deliberate differences are listed in the Divergences guide.

## Parameters

`directory: str | os.PathLike[str]`  
The cache directory. It's created (owner-only, `0700`, on Unix; on Windows it inherits its parent's permissions) if it doesn't exist. If it holds a cache in another on-disk format (an older or newer release's), the cache opens in its subdirectory `diskcache-oxide-format-N` instead, N being this release's format, and logs a warning on the `diskcache_oxide` logger once per process. Once that subdirectory exists, every later open uses it. See the upgrading recipe.

`timeout: Optional[float] = None`  
Seconds a call waits for a lock or a pending fork before raising [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) (default 60). It has to exceed work in flight plus a fork: see the Concurrency and Forks guide.

`size_limit: Optional[int] = None`  
The disk budget in bytes, database plus value files (default 1 GiB, minimum 1 MiB). Stored in the cache, so it applies to every process.

`cull_limit: Optional[int] = None`  
How many least-recently-stored entries a `set()` evicts when the cache is over `size_limit` (default 10).

`eviction_policy: Optional[Literal["least-recently-stored", "none"]] = None`  
`'least-recently-stored'` (a new cache's default) evicts the oldest stored entries when over `size_limit`; `'none'` never evicts for size, only removing expired entries, so the cache can grow past `size_limit`. Stored in the cache, so it applies to every process, and every write reads it afresh. None keeps the stored one. `'least-recently-used'` and `'least-frequently-used'` raise `ValueError` (D-022).

`compress: Optional[int | bool] = None`  
The zstd level, 1 to 9, at which a value stored from a source (`set(..., read=True)`) is compressed in its file: 3 for a new cache. `True` means 3; `False` or 0 stores such values as they are. Whatever the level, a value is stored as it is unless its first MiB shrinks to 4/5 of its size or less (a fifth smaller), and a value under 64 KiB lives in the database, uncompressed. Reads don't change: every value comes back as the bytes that were stored. Stored in the cache, so it applies to every process, each by the copy it last read: when it first opened the cache, when a handle opened naming a setting, or at a `reset('compress')`. None keeps the stored one.

`compress_all: Optional[bool] = None`  
Also compress every other value that goes to a file: one passed to `set()`, `add()` or `push()` (or stored by `memoize()`) that is 64 KiB or more once encoded, whatever its type, at the `compress` level and by the same test. Off for a new cache: compressing costs such a write far more time than storing the bytes as they are. Numbers and smaller values are never compressed. Stored in the cache, as `compress` is. None keeps the stored one.

`serializer: str = "msgpack"`  
`'msgpack'` (the default) or `'json'`, for values that aren't plain `str` or `bytes`.

`pickle: bool = False`  
Allow pickle for values the serializer can't represent exactly. Without it, such values raise `TypeError` (`UnicodeEncodeError` for a `str` with a lone surrogate nested inside a value) and pickled values are never read. A lone surrogate in a top-level `str` raises `UnicodeEncodeError` either way. Once the encoder has used a registration (`types`, or the global [registry](../reference/registry.md#diskcache_oxide.registry)) for any part of a value, that value is never pickled: it is stored through the registration, or raises.

`types: Optional[TypeRegistry] = None`  
A [TypeRegistry](../reference/TypeRegistry.md#diskcache_oxide.TypeRegistry) consulted before the process-wide [diskcache_oxide.registry](../reference/registry.md#diskcache_oxide.registry), for a cache that needs its own encoding of a type. Register types at import time, in every process that opens the directory, since a row written through a registration can only be read where it is registered.

`clock: Optional[Callable[[], float]] = None`  
A function returning the current time in seconds, used instead of the native clock. Tests pass `clock=lambda: time.time()` to follow a patched `time.time`. A cache with its own clock gets no background maintenance in this process, which only knows the wall clock (see `maintenance_interval`).

`max_connections: Optional[int] = None`  
The most SQLite connections this process opens for the directory, shared by every handle on it (default 8).

`sqlite_cache_size: Optional[int] = None`  
SQLite's page cache per connection, in 4 KiB pages (default 256, 1 MiB).

`wal_size_limit: Optional[int] = None`  
The write-ahead log is trimmed back to half this many bytes whenever it resets (default 64 MiB, minimum 1 MiB).

`wal_checkpoint: Literal["manual", "auto"] = "manual"`  
`'manual'` (the default) leaves checkpoints to `checkpoint()`, `close()` and background maintenance, which checkpoints a log grown past half of `wal_size_limit`. `'auto'` also checkpoints after writes once the log is over `wal_size_limit`.

`on_decode_error: Optional[Literal["raise", "miss"] | Callable[[str, Exception], object]] = None`  
What a read does with a stored value it can't decode. `'raise'` (the default, unless `durable=True`, where it's `'miss'`) raises. `'miss'` treats it as a miss, logs a warning on the `diskcache_oxide` logger, and deletes the row if no build could ever read it (a class removed since it was pickled, malformed bytes). A row another version or host might read ([ForeignValueError](../reference/ForeignValueError.md#diskcache_oxide.ForeignValueError)) is left in place. A callable does the same as `'miss'`, but is called with `(key, exc)` instead of the warning, after the row is dealt with; whatever it raises is logged. [UnsafeValueError](../reference/UnsafeValueError.md#diskcache_oxide.UnsafeValueError), [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), `MemoryError` and other errors that aren't about the stored bytes raise, though under `durable=True` a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), `OSError` or `RecursionError` from a pickle hook is a miss, with the row kept, and so is a `RecursionError` from a value too deep for this thread's stack. Covers `get`, `cache[key]` and `pop`, which decodes before it deletes, so it keeps a row it can't read. Under `'raise'`, `pop` still deletes a value no build could read, then raises.

`durable: bool = False`  
Keep the cache from taking a request down, for an app whose every caller can fall back to its source of truth (default False). An outage on a single-key call (a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), a full disk, an I/O error, a damaged database) doesn't raise: `get`, `pop` and `in` give the default or False, `set`, `add`, `touch` and `delete` give False, and `incr` and `decr` give `default + delta`. It's reported on the `diskcache_oxide` logger, at most once a minute per kind of failure. Bugs still raise (`TypeError`, `ValueError`, [UnsafeValueError](../reference/UnsafeValueError.md#diskcache_oxide.UnsafeValueError)), as do `MemoryError` and `KeyboardInterrupt`, a `RecursionError` from encoding a value too deep for this thread's stack, the `RuntimeError` of a child that a fork left unable to use the cache, the constructor, admin calls (`len`, `volume`, `clear`, `expire`, `cull`, `checkpoint`, iteration) and anything inside a transaction held on this cache. This isn't durability in the database sense: this option can drop writes, and a dropped `set`, `delete`, `pop` or `incr` means stale data until the entry expires, or forever if it has no expiry. See "A cache that can't take a request down" in the Getting Started guide before you use it.

`maintenance_interval: Optional[float] = None`  
How often, in seconds, background maintenance looks after this cache in this process (default None: every 5 minutes; 0 turns it off; otherwise from 1 second to a day). A thread of the library's own, one per process, removes expired entries and their value files, trims a cache left over `size_limit` (`cull_limit` entries at a time; never under `eviction_policy='none'` or with `cull_limit` 0), checkpoints a write-ahead log grown past its trim size (except on a cache with `max_connections=1`), and hourly clears stray temporary files and empty value folders. It never waits for a lock itself and holds the write lock only for short chunks. The caches in a process take turns across the interval, and the processes sharing a cache take turns too, so eight workers don't all do the same work. The first turn comes one to two intervals after the cache is first opened in the process. The setting is per process and isn't stored in the cache (it's not a `reset()` key): the shortest nonzero interval any handle on the directory asked for applies, and it never lengthens until every handle has closed. A handle that passes 0 doesn't count, so maintenance is off only when every handle on the directory in this process passed 0. Even a cache with nothing to do is written once an hour, to claim the folder sweep, so a read-only replica or backup should pass 0. With `clock`, there's no background maintenance for the directory in this process while that handle is open, and an interval other than 0 raises `ValueError`. The thread stops for every `os.fork()` and starts again after it; a process that forks without Python's at-fork hooks should pass

0.  See `maintenance_stats()`.

## Raises

`ValueError`  
A setting is out of range, such as a `size_limit` under 1 MiB.

`TypeError`  
An argument has the wrong type, including a `bool` for `timeout`.

`FormatMismatchError`  
The versioned subdirectory holds a database in a format this version can't read (another format in the directory itself opens the subdirectory instead).

`LayoutMismatchError`  
The directory is a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) root or one of its shards, in any format. Also a `ValueError`, and a [FormatMismatchError](../reference/FormatMismatchError.md#diskcache_oxide.FormatMismatchError).

`Timeout`  
Another process held the database locked, or a fork stayed pending, for longer than `timeout`.

## Examples

``` python
from diskcache_oxide import Cache

cache = Cache('/var/cache/my-app', timeout=1.0)  # every worker opens the same directory

cache.set('user:42', {'name': 'Sam', 'roles': {'admin'}}, expire=300)
cache.get('user:42')             # the dict, with roles still a set; None on a miss
cache['greeting'] = 'hello'      # never expires
if cache.add('job:nightly', 1, expire=3600):  # exactly one process wins
    run_nightly_job()
cache.close()                    # or `with Cache(...) as cache:`
```

## Attributes

| Name | Description |
|----|----|
| [compress](diskcache_oxide.Cache.compress.md) | The zstd level a value stored from a source is compressed at, 0 for none, as this handle last saw it stored (at open or its own `reset`). Writes choose by this copy, so another process's change applies here once this handle reads the setting with `reset('compress')` or the cache is opened again. |
| [compress_all](diskcache_oxide.Cache.compress_all.md) | Whether every value that goes to a file is compressed, not only one stored from a source, as this handle last saw it stored. |
| [cull_limit](diskcache_oxide.Cache.cull_limit.md) | The most entries a single `set()` evicts when the cache is over `size_limit`. |
| [directory](diskcache_oxide.Cache.directory.md) | The directory the cache is in: the one given to the constructor, or its `diskcache-oxide-format-N` subdirectory when the given one holds another format. To open the same cache again, pass the original directory, not this one: it picks the right subdirectory for whichever release opens it. |
| [durable](diskcache_oxide.Cache.durable.md) | True for a `durable=True` handle. |
| [enabled](diskcache_oxide.Cache.enabled.md) | Always True for a real cache; False for a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [eviction_policy](diskcache_oxide.Cache.eviction_policy.md) | `'least-recently-stored'` or `'none'`, as this handle last saw it stored (at open or its own `reset`). Writes read the stored policy afresh, so another process's change applies at once. |
| [size_limit](diskcache_oxide.Cache.size_limit.md) | The disk budget in bytes. A `set()` that finds the cache over it evicts entries. |
| [timeout](diskcache_oxide.Cache.timeout.md) | Seconds a call waits for a lock or a pending fork before raising [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout). |

## Functions

| Name | Description |
|----|----|
| [\_\_bool\_\_()](diskcache_oxide.Cache.__bool__.md) | Always True, even when empty, so `if cache:` means "caching is on". |
| [\_\_contains\_\_()](diskcache_oxide.Cache.__contains__.md) | `key in cache`: True if the key holds a live (unexpired) value. False if the check failed under `durable=True`. |
| [\_\_delitem\_\_()](diskcache_oxide.Cache.__delitem__.md) | `del cache[key]`: remove the entry, or raise `KeyError` if it's missing or expired, or the delete failed under `durable=True`. |
| [\_\_enter\_\_()](diskcache_oxide.Cache.__enter__.md) | Return the cache, for `with Cache(...) as cache:`. |
| [\_\_exit\_\_()](diskcache_oxide.Cache.__exit__.md) | Close the cache, as `close()` does. |
| [\_\_getitem\_\_()](diskcache_oxide.Cache.__getitem__.md) | `cache[key]`: the value, or `KeyError` if it's missing or expired, or the read failed under `durable=True`. |
| [\_\_iter\_\_()](diskcache_oxide.Cache.__iter__.md) | Iterate over keys in insertion order. An overwrite keeps its key's place. The walk covers the entries there when it began: one stored meanwhile isn't yielded, and one deleted and stored again is yielded once, as in diskcache. |
| [\_\_len\_\_()](diskcache_oxide.Cache.__len__.md) | The number of live entries. An entry stops counting the moment it expires, whether or not its row has been removed yet (D-060). |
| [\_\_reversed\_\_()](diskcache_oxide.Cache.__reversed__.md) | Keys in insertion order backwards, newest first (a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache): the last shard first). |
| [\_\_setitem\_\_()](diskcache_oxide.Cache.__setitem__.md) | `cache[key] = value`: store a value that never expires, like `set()`. Under `durable=True` a failed write is dropped. |
| [add()](diskcache_oxide.Cache.add.md) | Store `value` only if `key` is missing or expired. |
| [check()](diskcache_oxide.Cache.check.md) | Check the database and the value files against each other, as diskcache's `check()`. |
| [checkpoint()](diskcache_oxide.Cache.checkpoint.md) | Copy the write-ahead log into the database and truncate it to zero. |
| [clear()](diskcache_oxide.Cache.clear.md) | Remove every entry that existed when the call started. |
| [close()](diskcache_oxide.Cache.close.md) | Close this handle and return its connections. |
| [cull()](diskcache_oxide.Cache.cull.md) | Remove expired entries, then evict the least recently stored until under `size_limit`. |
| [decr()](diskcache_oxide.Cache.decr.md) | Subtract `delta` from the number stored under `key`, atomically. See `incr()`. |
| [delete()](diskcache_oxide.Cache.delete.md) | Remove `key`. |
| [durable_stats()](diskcache_oxide.Cache.durable_stats.md) | Every failure `durable=True` has answered as a miss or False on this handle. |
| [evict()](diskcache_oxide.Cache.evict.md) | Remove every entry tagged `tag` that existed when the call started. |
| [expire()](diskcache_oxide.Cache.expire.md) | Remove every expired entry, and its value file. |
| [get()](diskcache_oxide.Cache.get.md) | Return the value stored for `key`, or `default` if it's missing or expired. |
| [incr()](diskcache_oxide.Cache.incr.md) | Add `delta` to the number stored under `key`, atomically, and return the result. |
| [iterkeys()](diskcache_oxide.Cache.iterkeys.md) | Iterate over keys in sorted order, optionally only those starting with `prefix`. |
| [maintenance_stats()](diskcache_oxide.Cache.maintenance_stats.md) | How background maintenance has gone on this cache in this process (see `maintenance_interval`): its interval in seconds (0 when off here, or closed), the turns that ran, the entries they removed, failures, and the last failure's message. A failure is also logged once per streak, as a WARNING on the `diskcache_oxide` logger, by the next single-key call on the cache (`get`, `set`, `incr` and the like); a cache nobody calls shows it here only. A thread that couldn't be started counts as failures too. On a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), every shard's counts summed, the largest interval, and the last error of the first shard, in shard order, that has one. |
| [memoize()](diskcache_oxide.Cache.memoize.md) | Return a decorator that caches the function's results in this cache, as diskcache's `memoize`. |
| [peek()](diskcache_oxide.Cache.peek.md) | The item at `side` of a queue, without removing it, as diskcache's `peek`. |
| [peekitem()](diskcache_oxide.Cache.peekitem.md) | The newest entry (or with `last=False`, the oldest) of any key, without removing it, as diskcache's `peekitem`. Writes only what `get` would; expired entries are passed over. |
| [pop()](diskcache_oxide.Cache.pop.md) | Remove `key` and return its value, delivering it to exactly one caller. |
| [pull()](diskcache_oxide.Cache.pull.md) | Remove and return the item at `side` of a queue, as diskcache's `pull`. |
| [push()](diskcache_oxide.Cache.push.md) | Push `value` onto a queue and return its key, as diskcache's `push`. |
| [read()](diskcache_oxide.Cache.read.md) | Open the `bytes` value stored for `key` as a binary stream. |
| [remove_old_formats()](diskcache_oxide.Cache.remove_old_formats.md) | Remove the caches an older diskcache-oxide format left in this cache's directory: the directory's own cache, when it's in an older format than this release's, and any `diskcache-oxide-format-M` subdirectory holding one. Returns the database files, manifests and directories removed (value files inside a removed value folder aren't listed one by one); `[]` when there's nothing old. |
| [reset()](diskcache_oxide.Cache.reset.md) | Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored now, or persist a new value and return it. |
| [set()](diskcache_oxide.Cache.set.md) | Store `value` under `key`, replacing any existing value. |
| [stats()](diskcache_oxide.Cache.stats.md) | `(hits, misses)` of `get` and `cache[key]` in this process, as diskcache's `stats()`. |
| [touch()](diskcache_oxide.Cache.touch.md) | Change the expiry of an existing entry without rewriting its value. |
| [transact()](diskcache_oxide.Cache.transact.md) | A write transaction, for `with cache.transact() as tx:`. |
| [volume()](diskcache_oxide.Cache.volume.md) | The cache's size on disk in bytes: the database plus value files. |
