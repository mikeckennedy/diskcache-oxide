# NullCache

A switched-off cache, so app code needs no `if cache is None` checks.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L207-L871)

``` python
NullCache(
    directory=None,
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
    max_connections=8,
    sqlite_cache_size=None,
    wal_size_limit=None,
    wal_checkpoint="manual",
    on_decode_error=None,
    durable=False,
    maintenance_interval=None,
    invalidate=None,
)
```

It behaves like a real cache in which every entry expires the instant it's written and is swept straight away: reads miss, writes succeed, and it's always empty. It's falsy, and its `enabled` is False.

## Parameters

`directory: Optional[str | os.PathLike[str]] = None`  
Accepted and ignored, like every other [Cache](../reference/Cache.md#diskcache_oxide.Cache) argument, so switching between the two is a one-line change.

`invalidate: Optional[CacheLike] = None`  
A real cache to forward removals to (`delete`, `pop`, `clear`, `evict` and `iterkeys`), so invalidation by removal still lands while caching is off. Writes aren't forwarded: an overwriting `set` or a version-bump `incr` is dropped, and the old value is served once caching is back on.

## Examples

``` python
from diskcache_oxide import Cache, NullCache

cache = NullCache()
cache.set('k', 1)        # True, and nothing is stored
cache.get('k', 'miss')   # 'miss'
cache.add('job', 1)      # True: don't claim jobs on a cache that might be off

real = Cache('/var/cache/my-app')
off = NullCache(invalidate=real)
off.delete('user:42')    # removed from `real`; off.get('user:42') is still None
```

## Attributes

| Name | Description |
|----|----|
| [compress](diskcache_oxide.NullCache.compress.md) | The compression level passed to the constructor (default 3). Unused. |
| [compress_all](diskcache_oxide.NullCache.compress_all.md) | The `compress_all` passed to the constructor (default False). Unused. |
| [cull_limit](diskcache_oxide.NullCache.cull_limit.md) | The cull limit passed to the constructor (default 10). Unused. |
| [directory](diskcache_oxide.NullCache.directory.md) | The directory passed to the constructor, or None. Nothing is created there. |
| [durable](diskcache_oxide.NullCache.durable.md) | Always False: a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) has no outages to answer. |
| [enabled](diskcache_oxide.NullCache.enabled.md) | Always False: caching is off. |
| [eviction_policy](diskcache_oxide.NullCache.eviction_policy.md) | The eviction policy passed to the constructor (default 'least-recently-stored'). Unused. |
| [size_limit](diskcache_oxide.NullCache.size_limit.md) | The size limit passed to the constructor (default 1 GiB). Unused. |
| [timeout](diskcache_oxide.NullCache.timeout.md) | The timeout passed to the constructor (default 60). Unused. |

## Functions

| Name | Description |
|----|----|
| [\_\_bool\_\_()](diskcache_oxide.NullCache.__bool__.md) | Always False, so `if cache:` means "caching is on". |
| [\_\_contains\_\_()](diskcache_oxide.NullCache.__contains__.md) | Always False. |
| [\_\_delitem\_\_()](diskcache_oxide.NullCache.__delitem__.md) | Raise `KeyError`, or with `invalidate=`, delete the key from that cache. |
| [\_\_enter\_\_()](diskcache_oxide.NullCache.__enter__.md) | Return the cache, for `with NullCache() as cache:`. |
| [\_\_exit\_\_()](diskcache_oxide.NullCache.__exit__.md) | Do nothing, as `close()` does. |
| [\_\_getitem\_\_()](diskcache_oxide.NullCache.__getitem__.md) | Always raises `KeyError`, as every entry has already expired. |
| [\_\_iter\_\_()](diskcache_oxide.NullCache.__iter__.md) | Yields nothing. |
| [\_\_len\_\_()](diskcache_oxide.NullCache.__len__.md) | Always 0. |
| [\_\_repr\_\_()](diskcache_oxide.NullCache.__repr__.md) | Shows the directory and any `invalidate=` cache. |
| [\_\_reversed\_\_()](diskcache_oxide.NullCache.__reversed__.md) | Yields nothing. |
| [\_\_setitem\_\_()](diskcache_oxide.NullCache.__setitem__.md) | Store nothing, as `set()` does. |
| [add()](diskcache_oxide.NullCache.add.md) | Return True without storing anything: the key is always absent, so the add succeeds. |
| [check()](diskcache_oxide.NullCache.check.md) | Always `[]`: there is nothing to check. |
| [checkpoint()](diskcache_oxide.NullCache.checkpoint.md) | Always True: there is no write-ahead log to reset. |
| [clear()](diskcache_oxide.NullCache.clear.md) | 0, or with `invalidate=`, clear that cache (passing `timeout` on) and return its count. |
| [close()](diskcache_oxide.NullCache.close.md) | Do nothing. An `invalidate=` cache is never closed: it belongs to whoever created it. |
| [cull()](diskcache_oxide.NullCache.cull.md) | Always 0. |
| [decr()](diskcache_oxide.NullCache.decr.md) | Return `default - delta`. See `incr()`. |
| [delete()](diskcache_oxide.NullCache.delete.md) | False, or with `invalidate=`, delete the key from that cache and return its result. |
| [durable_stats()](diskcache_oxide.NullCache.durable_stats.md) | The `invalidate=` cache's counts, since removals are forwarded to it and can be lost there; all zero without one: a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) has no outages of its own to answer. |
| [evict()](diskcache_oxide.NullCache.evict.md) | 0, or with `invalidate=`, evict `tag` from that cache (passing `timeout` on) and return its count. |
| [expire()](diskcache_oxide.NullCache.expire.md) | Always 0. |
| [get()](diskcache_oxide.NullCache.get.md) | Return `default`, as every entry has already expired. With `expire_time=True` or `tag=True`, `(default, None)`; with both, `(default, None, None)`. `read=True` changes nothing: there is never a value to open a reader on. |
| [incr()](diskcache_oxide.NullCache.incr.md) | Return `default + delta`, since every count starts again from `default`. |
| [iterkeys()](diskcache_oxide.NullCache.iterkeys.md) | Yield nothing, or with `invalidate=`, that cache's keys, so list-then-delete still works. |
| [maintenance_stats()](diskcache_oxide.NullCache.maintenance_stats.md) | All zero: a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) has nothing to maintain. |
| [memoize()](diskcache_oxide.NullCache.memoize.md) | As [Cache.memoize](../reference/diskcache_oxide.Cache.memoize.md), but every call runs the function, as every entry has already expired. The arguments are still checked as keys, so a call that would fail on a real cache fails here. |
| [peek()](diskcache_oxide.NullCache.peek.md) | Return `default`, as `pull` does. |
| [peekitem()](diskcache_oxide.NullCache.peekitem.md) | Raise `KeyError`: the cache is always empty. |
| [pop()](diskcache_oxide.NullCache.pop.md) | Return `default`, shaped as `get()` returns it. With `invalidate=`, also delete the key from that cache. |
| [pull()](diskcache_oxide.NullCache.pull.md) | Return `default` (widened as [Cache.pull](../reference/diskcache_oxide.Cache.pull.md) widens it): the queue is always empty. Never forwarded to `invalidate=`, which a switched-off cache must not consume. |
| [push()](diskcache_oxide.NullCache.push.md) | Store nothing and return the key an empty queue's first item gets: the item expires the instant it's written. Never forwarded to `invalidate=`. |
| [read()](diskcache_oxide.NullCache.read.md) | Always raises `KeyError`, as every entry has already expired. |
| [remove_old_formats()](diskcache_oxide.NullCache.remove_old_formats.md) | Always `[]`: a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) has no directory to clean up. |
| [reset()](diskcache_oxide.NullCache.reset.md) | Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all`, or set it (checked as [Cache](../reference/Cache.md#diskcache_oxide.Cache) checks it) and return it. |
| [set()](diskcache_oxide.NullCache.set.md) | Return True without storing anything: the write succeeds, then expires instantly. |
| [stats()](diskcache_oxide.NullCache.stats.md) | Always `(0, 0)`: nothing is looked up. |
| [touch()](diskcache_oxide.NullCache.touch.md) | Always False: the key never exists. |
| [transact()](diskcache_oxide.NullCache.transact.md) | A no-op context manager that yields this [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [volume()](diskcache_oxide.NullCache.volume.md) | Always 0: a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) uses no disk. |
