# CacheLike

What application code can rely on from a [Cache](../reference/Cache.md#diskcache_oxide.Cache), a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) or a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L22-L274)

``` python
CacheLike()
```

All three satisfy it, so a factory can return either and callers never need to check which one they got. A test keeps the three signatures identical.

## Examples

``` python
from diskcache_oxide import Cache, CacheLike, NullCache

def make_cache(enabled: bool) -> CacheLike:
    return Cache('/var/cache/my-app') if enabled else NullCache()

def load_user(cache: CacheLike, user_id: str) -> dict:
    if (user := cache.get(f'user:{user_id}')) is not None:
        return user
    user = db.load_user(user_id)
    cache.set(f'user:{user_id}', user, expire=300)
    return user
```

## Attributes

| Name | Description |
|----|----|
| [cull_limit](diskcache_oxide.CacheLike.cull_limit.md) | The most entries one `set()` evicts when over `size_limit`. |
| [directory](diskcache_oxide.CacheLike.directory.md) | The cache directory (None for a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) created without one). |
| [durable](diskcache_oxide.CacheLike.durable.md) | True for a `durable=True` handle (always False on a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache)). |
| [enabled](diskcache_oxide.CacheLike.enabled.md) | True if caching is on ([Cache](../reference/Cache.md#diskcache_oxide.Cache)), False if it's off ([NullCache](../reference/NullCache.md#diskcache_oxide.NullCache)). |
| [eviction_policy](diskcache_oxide.CacheLike.eviction_policy.md) | `'least-recently-stored'` or `'none'`. |
| [size_limit](diskcache_oxide.CacheLike.size_limit.md) | The disk budget in bytes. |
| [timeout](diskcache_oxide.CacheLike.timeout.md) | Seconds a write waits for another process's lock before raising [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout). |

## Functions

| Name | Description |
|----|----|
| [\_\_bool\_\_()](diskcache_oxide.CacheLike.__bool__.md) | True if caching is on, so `if cache:` reads naturally. |
| [\_\_contains\_\_()](diskcache_oxide.CacheLike.__contains__.md) | `key in cache`: True if the key holds a live value. |
| [\_\_delitem\_\_()](diskcache_oxide.CacheLike.__delitem__.md) | `del cache[key]`: remove the entry, or raise `KeyError`. |
| [\_\_enter\_\_()](diskcache_oxide.CacheLike.__enter__.md) | Return the cache, for use in a `with` block. |
| [\_\_exit\_\_()](diskcache_oxide.CacheLike.__exit__.md) | Close the cache. |
| [\_\_getitem\_\_()](diskcache_oxide.CacheLike.__getitem__.md) | `cache[key]`: the value, or `KeyError` if it's missing or expired. |
| [\_\_iter\_\_()](diskcache_oxide.CacheLike.__iter__.md) | Iterate over every key once. A [Cache](../reference/Cache.md#diskcache_oxide.Cache) yields them in insertion order. |
| [\_\_len\_\_()](diskcache_oxide.CacheLike.__len__.md) | The number of live entries: expired ones don't count. |
| [\_\_reversed\_\_()](diskcache_oxide.CacheLike.__reversed__.md) | Keys in insertion order backwards, newest first. |
| [\_\_setitem\_\_()](diskcache_oxide.CacheLike.__setitem__.md) | `cache[key] = value`: store a value that never expires. |
| [add()](diskcache_oxide.CacheLike.add.md) | Store `value` only if `key` is missing or expired. True if it was stored. |
| [check()](diskcache_oxide.CacheLike.check.md) | Check the database and value files against each other; `[]` on a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [checkpoint()](diskcache_oxide.CacheLike.checkpoint.md) | Empty the write-ahead log. True if it was reset, False if other processes kept it busy. |
| [clear()](diskcache_oxide.CacheLike.clear.md) | Remove every entry that existed when the call started. Returns how many. |
| [close()](diskcache_oxide.CacheLike.close.md) | Close this handle and return its connections. |
| [cull()](diskcache_oxide.CacheLike.cull.md) | Remove expired entries, then evict until under `size_limit`. Returns how many. |
| [decr()](diskcache_oxide.CacheLike.decr.md) | Subtract `delta` from the number under `key`, atomically, and return the result. |
| [delete()](diskcache_oxide.CacheLike.delete.md) | Remove `key`. True if a live entry was removed. |
| [durable_stats()](diskcache_oxide.CacheLike.durable_stats.md) | The failures `durable=True` has answered as a miss or False on this handle; all zero without it. |
| [evict()](diskcache_oxide.CacheLike.evict.md) | Remove every entry tagged `tag` that existed when the call started. Returns how many. |
| [expire()](diskcache_oxide.CacheLike.expire.md) | Remove every expired entry. Returns how many were removed. |
| [get()](diskcache_oxide.CacheLike.get.md) | Return the value for `key`, or `default` if it's missing or expired. |
| [incr()](diskcache_oxide.CacheLike.incr.md) | Add `delta` to the number under `key`, atomically, and return the result. |
| [iterkeys()](diskcache_oxide.CacheLike.iterkeys.md) | Iterate over keys in sorted order, optionally only those starting with `prefix`. |
| [maintenance_stats()](diskcache_oxide.CacheLike.maintenance_stats.md) | How background maintenance has gone on this cache in this process; all zero on a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [memoize()](diskcache_oxide.CacheLike.memoize.md) | A decorator caching a function's results in this cache (diskcache's `memoize`). |
| [pop()](diskcache_oxide.CacheLike.pop.md) | Remove `key` and return its value, or `default`. |
| [remove_old_formats()](diskcache_oxide.CacheLike.remove_old_formats.md) | Remove caches an older format left in this cache's directory; `[]` on a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [reset()](diskcache_oxide.CacheLike.reset.md) | Read or set `size_limit`, `cull_limit` or `eviction_policy`. |
| [set()](diskcache_oxide.CacheLike.set.md) | Store `value` under `key`, with an optional expiry in seconds. |
| [stats()](diskcache_oxide.CacheLike.stats.md) | `(hits, misses)` of `get` in this process; `(0, 0)` on a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). |
| [touch()](diskcache_oxide.CacheLike.touch.md) | Change an existing entry's expiry. True if the entry existed. |
| [volume()](diskcache_oxide.CacheLike.volume.md) | The size on disk in bytes. |
