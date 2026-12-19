# FanoutCache

A disk cache split over several SQLite databases (shards), so reads and writes on different keys don't queue on one file's locks.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1454-L2129)

``` python
FanoutCache(
    directory,
    *,
    timeout=None,
    shards=None,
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
    raise_on_mismatch=False,
    maintenance_interval=None,
)
```

Each key lives in exactly one shard, chosen by a hash that is part of the on-disk format: every process, and every release, sends a key to the same shard. The root records its shard count, so every handle agrees on it. Single-key calls behave exactly as on [Cache](../reference/Cache.md#diskcache_oxide.Cache), on the key's shard. `len()` and `volume()` add up every shard under one `timeout`.

`clear()`, `expire()`, `cull()` and `checkpoint()` run on every shard in turn, under one `timeout` for the whole call. If a shard fails, the others are still done, and then the first failure raises, as its own type (so `except Timeout` still works), with two extra attributes and a note naming them:

- `failed_shards`: a tuple of the indexes of the shards that failed, in order.
- `removed` (not on `checkpoint()`): how many entries the call removed in all, from every shard, including what a failed shard removed before it failed.

## Parameters

`directory: str | os.PathLike[str]`  
The root directory. It holds the manifest (`diskcache-oxide-fanout`) and one directory per shard, `000` to `NNN`. It must not be a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache)'s directory. If its manifest or any shard is in another on-disk format, the whole cache opens in the root's `diskcache-oxide-format-N` subdirectory instead, as for [Cache](../reference/Cache.md#diskcache_oxide.Cache), never one shard alone.

`timeout: Optional[float] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache) (default 60), but keyword-only: diskcache's second positional argument is the shard count, so `FanoutCache(path, 4)` raises `TypeError`. Opening, `len()`, `volume()`, `clear()`, `expire()`, `cull()`, `checkpoint()` and `close()` share one `timeout` across every shard, not one each.

`shards: Optional[int] = None`  
How many shards, 1 to 256. `None` (the default) uses the count the root records, or 8 for a new root. A count that differs from the recorded one opens with the recorded count and logs a `WARNING` on the `diskcache_oxide` logger, once per process; changing the count needs a new directory. Each shard takes about 4 file descriptors to open, and 2 more per connection it opens in use, so 256 shards need over 1,024: more than Linux's default `ulimit -n`. Too few raises `OSError` (`EMFILE`) with the numbers.

`size_limit: Optional[int] = None`  
The disk budget in bytes for the whole cache, split evenly (floored) across the shards, each of which culls on its own. Each shard needs at least 1 MiB, so the total must be at least [shards](../reference/diskcache_oxide.FanoutCache.shards.md) MiB. With none given, a new root gets 1 GiB in all.

`cull_limit: Optional[int] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), per shard.

`eviction_policy: Optional[Literal["least-recently-stored", "none"]] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), on every shard.

`compress: Optional[int | bool] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), on every shard.

`compress_all: Optional[bool] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), on every shard.

`serializer: str = "msgpack"`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`pickle: bool = False`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`types: Optional[TypeRegistry] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`clock: Optional[Callable[[], float]] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`max_connections: Optional[int] = None`  
The most SQLite connections this process opens for the whole cache, split across the shards (the first `max_connections % shards` get one more). At least [shards](../reference/diskcache_oxide.FanoutCache.shards.md). The default is two per shard, and never fewer than 8 in all.

`sqlite_cache_size: Optional[int] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), per connection.

`wal_size_limit: Optional[int] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache), per shard (each shard has its own write-ahead log).

`wal_checkpoint: Literal["manual", "auto"] = "manual"`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`on_decode_error: Optional[Literal["raise", "miss"] | Callable[[str, Exception], object]] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache).

`durable: bool = False`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache): single-key calls on a shard that fails give their miss values. One report covers every shard, named by the root directory.

`raise_on_mismatch: bool = False`  
Raise [LayoutMismatchError](../reference/LayoutMismatchError.md#diskcache_oxide.LayoutMismatchError) (a `ValueError`) when [shards](../reference/diskcache_oxide.FanoutCache.shards.md) differs from the root's recorded count, instead of using the recorded count with a warning (default False). It covers the count only: a root in another on-disk format still opens in its `diskcache-oxide-format-N` subdirectory.

`maintenance_interval: Optional[float] = None`  
As for [Cache](../reference/Cache.md#diskcache_oxide.Cache); each shard takes its own turn across the interval.

## Raises

`ValueError`  
A setting is out of range, or `max_connections` is below [shards](../reference/diskcache_oxide.FanoutCache.shards.md).

`LayoutMismatchError`  
[shards](../reference/diskcache_oxide.FanoutCache.shards.md) differs from the root's and `raise_on_mismatch` is True; or it differs, and a `size_limit` or `max_connections` that fits [shards](../reference/diskcache_oxide.FanoutCache.shards.md) doesn't split over the root's count; or the directory belongs to a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache) (or a shard of it does). Also a `ValueError`, and a [FormatMismatchError](../reference/FormatMismatchError.md#diskcache_oxide.FormatMismatchError).

`TypeError`  
An argument has the wrong type, including a `bool` for `timeout` or [shards](../reference/diskcache_oxide.FanoutCache.shards.md).

`FormatMismatchError`  
Inside the versioned subdirectory, the manifest or a shard's database is in a format this version can't read (another format at the root itself opens the subdirectory instead).

`OSError`  
The filesystem doesn't support hard links, which creating the manifest needs, or the process can't open enough files for every shard (`ulimit -n`).

`Timeout`  
A shard stayed locked, or a fork stayed pending, for longer than `timeout`.

## Examples

``` python
from diskcache_oxide import FanoutCache

cache = FanoutCache('/var/cache/my-app-counters', shards=8)   # only the directory is positional
cache.incr('ip:203.0.113.7')          # as on Cache, on the key's shard
cache.shard_of('ip:203.0.113.7')      # 0 to 7, the same in every process and release
with cache.transact(key='totals') as tx:   # one shard's write lock, not all of them
    tx.set('totals', tx.get('totals', 0) + 1)
```

## Attributes

| Name | Description |
|----|----|
| [compress](diskcache_oxide.FanoutCache.compress.md) | Shard 0's compression level, as for `cull_limit`. |
| [compress_all](diskcache_oxide.FanoutCache.compress_all.md) | Shard 0's `compress_all`, as for `cull_limit`. |
| [cull_limit](diskcache_oxide.FanoutCache.cull_limit.md) | The most entries a single `set()` evicts from its shard when that shard is over its share. |
| [directory](diskcache_oxide.FanoutCache.directory.md) | The root directory: the one given to the constructor, or its `diskcache-oxide-format-N` subdirectory when the given one holds another format. |
| [durable](diskcache_oxide.FanoutCache.durable.md) | True for a `durable=True` handle. |
| [enabled](diskcache_oxide.FanoutCache.enabled.md) | Always True for a real cache; False for a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [eviction_policy](diskcache_oxide.FanoutCache.eviction_policy.md) | Shard 0's eviction policy, as for `cull_limit`. |
| [shards](diskcache_oxide.FanoutCache.shards.md) | How many shards the root has. |
| [size_limit](diskcache_oxide.FanoutCache.size_limit.md) | The disk budget in bytes: the sum of every shard's. |
| [timeout](diskcache_oxide.FanoutCache.timeout.md) | Seconds a call waits for a lock or a pending fork before raising [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout). |

## Functions

| Name | Description |
|----|----|
| [\_\_bool\_\_()](diskcache_oxide.FanoutCache.__bool__.md) | Always True, even when empty, so `if cache:` means "caching is on". |
| [\_\_contains\_\_()](diskcache_oxide.FanoutCache.__contains__.md) | `key in cache`, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). |
| [\_\_delitem\_\_()](diskcache_oxide.FanoutCache.__delitem__.md) | `del cache[key]`, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). |
| [\_\_enter\_\_()](diskcache_oxide.FanoutCache.__enter__.md) | Return the cache, for `with FanoutCache(...) as cache:`. |
| [\_\_exit\_\_()](diskcache_oxide.FanoutCache.__exit__.md) | Close the cache, as `close()` does. |
| [\_\_getitem\_\_()](diskcache_oxide.FanoutCache.__getitem__.md) | `cache[key]`, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). |
| [\_\_iter\_\_()](diskcache_oxide.FanoutCache.__iter__.md) | Iterate over every key once: shard 0's in insertion order, then shard 1's, and so on. |
| [\_\_len\_\_()](diskcache_oxide.FanoutCache.__len__.md) | The number of live entries in every shard: expired ones don't count, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). |
| [\_\_reversed\_\_()](diskcache_oxide.FanoutCache.__reversed__.md) | Keys in insertion order backwards, newest first (a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache): the last shard first). |
| [\_\_setitem\_\_()](diskcache_oxide.FanoutCache.__setitem__.md) | `cache[key] = value`, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). |
| [add()](diskcache_oxide.FanoutCache.add.md) | As [Cache.add](../reference/diskcache_oxide.Cache.add.md), on the key's shard: atomic across threads and processes. |
| [check()](diskcache_oxide.FanoutCache.check.md) | Check the database and the value files against each other, as diskcache's `check()`. |
| [checkpoint()](diskcache_oxide.FanoutCache.checkpoint.md) | Checkpoint every shard's write-ahead log and truncate it to zero, as [Cache.checkpoint](../reference/diskcache_oxide.Cache.checkpoint.md) does. |
| [clear()](diskcache_oxide.FanoutCache.clear.md) | Remove every entry that existed when the call started, from every shard. |
| [close()](diskcache_oxide.FanoutCache.close.md) | Close this handle on every shard, as [Cache.close()](../reference/diskcache_oxide.Cache.close.md) does for one. |
| [cull()](diskcache_oxide.FanoutCache.cull.md) | Remove expired entries, then evict the least recently stored from each shard until it's under its share of `size_limit`. |
| [decr()](diskcache_oxide.FanoutCache.decr.md) | As [Cache.decr](../reference/diskcache_oxide.Cache.decr.md), on the key's shard. |
| [delete()](diskcache_oxide.FanoutCache.delete.md) | As [Cache.delete](../reference/diskcache_oxide.Cache.delete.md), on the key's shard. |
| [durable_stats()](diskcache_oxide.FanoutCache.durable_stats.md) | Every failure `durable=True` has answered as a miss or False on this handle, all shards together. |
| [evict()](diskcache_oxide.FanoutCache.evict.md) | Remove every entry tagged `tag` that existed when the call started, from every shard, as [Cache.evict](../reference/diskcache_oxide.Cache.evict.md). |
| [expire()](diskcache_oxide.FanoutCache.expire.md) | Remove every expired entry from every shard, and its value file, as [Cache.expire](../reference/diskcache_oxide.Cache.expire.md) does. |
| [get()](diskcache_oxide.FanoutCache.get.md) | As [Cache.get](../reference/diskcache_oxide.Cache.get.md), on the key's shard. |
| [incr()](diskcache_oxide.FanoutCache.incr.md) | As [Cache.incr](../reference/diskcache_oxide.Cache.incr.md), on the key's shard: atomic across threads and processes. |
| [iterkeys()](diskcache_oxide.FanoutCache.iterkeys.md) | Iterate over keys in sorted order, optionally only those starting with `prefix`. |
| [maintenance_stats()](diskcache_oxide.FanoutCache.maintenance_stats.md) | How background maintenance has gone on this cache in this process (see `maintenance_interval`): its interval in seconds (0 when off here, or closed), the turns that ran, the entries they removed, failures, and the last failure's message. A failure is also logged once per streak, as a WARNING on the `diskcache_oxide` logger, by the next single-key call on the cache (`get`, `set`, `incr` and the like); a cache nobody calls shows it here only. A thread that couldn't be started counts as failures too. On a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), every shard's counts summed, the largest interval, and the last error of the first shard, in shard order, that has one. |
| [memoize()](diskcache_oxide.FanoutCache.memoize.md) | Return a decorator that caches the function's results in this cache, as diskcache's `memoize`. |
| [pop()](diskcache_oxide.FanoutCache.pop.md) | As [Cache.pop](../reference/diskcache_oxide.Cache.pop.md), on the key's shard. |
| [read()](diskcache_oxide.FanoutCache.read.md) | As [Cache.read](../reference/diskcache_oxide.Cache.read.md), on the key's shard. |
| [remove_old_formats()](diskcache_oxide.FanoutCache.remove_old_formats.md) | As [Cache.remove_old_formats()](../reference/diskcache_oxide.Cache.remove_old_formats.md), for this cache's root directory: an older format's FanoutCache there goes as a whole, its shards highest first and the manifest last. |
| [reset()](diskcache_oxide.FanoutCache.reset.md) | Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored now, or persist a new value and return it. |
| [set()](diskcache_oxide.FanoutCache.set.md) | As [Cache.set](../reference/diskcache_oxide.Cache.set.md), on the key's shard. |
| [shard_of()](diskcache_oxide.FanoutCache.shard_of.md) | The shard `key` lives in, from 0 to `shards - 1`: the same in every process and release. |
| [stats()](diskcache_oxide.FanoutCache.stats.md) | `(hits, misses)` of `get` and `cache[key]` in this process, as diskcache's `stats()`. |
| [touch()](diskcache_oxide.FanoutCache.touch.md) | As [Cache.touch](../reference/diskcache_oxide.Cache.touch.md), on the key's shard. |
| [transact()](diskcache_oxide.FanoutCache.transact.md) | A write transaction on the shard `key` lives in, for `with cache.transact(key='total') as tx:`. |
| [volume()](diskcache_oxide.FanoutCache.volume.md) | The total disk use in bytes of every shard (databases plus value files). |
