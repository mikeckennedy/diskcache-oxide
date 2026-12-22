# DjangoCache

A Django cache backend on a diskcache-oxide [Cache](../reference/Cache.md#diskcache_oxide.Cache) (or a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) with `OPTIONS['shards']`).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/djangocache.py#L247-L625)

``` python
DjangoCache(
    location,
    params,
)
```

`'BACKEND': 'diskcache_oxide.DjangoCache'`. `OPTIONS` takes [Cache](../reference/Cache.md#diskcache_oxide.Cache)'s keyword names; the defaults are a 1.0 s lock wait (`OPTIONS['timeout']`) and `pickle=True`. Errors raise ([Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) for a held lock) unless `OPTIONS['durable']` is set, which drops single-key writes instead. Every instance and alias on a directory shares one handle per process, and `close()` does nothing. See the Django cache backend guide for the recommended setup.

## Parameters

`location: str | os.PathLike[str]`  
The cache directory, Django's `LOCATION`. Required.

`params: dict[str, Any]`  
The rest of the alias's settings, as Django passes them.

## Raises

`ImproperlyConfigured`  
No `LOCATION`, an unknown or refused option, another alias on the same directory with different `OPTIONS`, or a `durable=True` alias that the cache or cached_db session engine stores sessions in.

## Attributes

| Name | Description |
|----|----|
| [cache](diskcache_oxide.DjangoCache.cache.md) | The [Cache](../reference/Cache.md#diskcache_oxide.Cache) (or [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache)) under this backend, shared by every alias on its directory. |

## Functions

| Name | Description |
|----|----|
| [aadd()](diskcache_oxide.DjangoCache.aadd.md) | `add`, run in one `sync_to_async` call. |
| [aclear()](diskcache_oxide.DjangoCache.aclear.md) | `clear`, run in one `sync_to_async` call. |
| [aclose()](diskcache_oxide.DjangoCache.aclose.md) | Nothing, without a thread hop: `close()` does nothing. |
| [add()](diskcache_oxide.DjangoCache.add.md) | Django's `add`, plus `tag=`: an entry tagged here can be removed with `evict(tag)`. |
| [adecr()](diskcache_oxide.DjangoCache.adecr.md) | `decr`, run in one `sync_to_async` call. |
| [adelete()](diskcache_oxide.DjangoCache.adelete.md) | `delete`, run in one `sync_to_async` call. |
| [adelete_many()](diskcache_oxide.DjangoCache.adelete_many.md) | [delete_many](../reference/diskcache_oxide.DjangoCache.delete_many.md), run in one `sync_to_async` call. |
| [aget()](diskcache_oxide.DjangoCache.aget.md) | `get`, run in one `sync_to_async` call. |
| [aget_many()](diskcache_oxide.DjangoCache.aget_many.md) | [get_many](../reference/diskcache_oxide.DjangoCache.get_many.md), run in one `sync_to_async` call. |
| [ahas_key()](diskcache_oxide.DjangoCache.ahas_key.md) | [has_key](../reference/diskcache_oxide.DjangoCache.has_key.md), run in one `sync_to_async` call. |
| [aincr()](diskcache_oxide.DjangoCache.aincr.md) | `incr`, run in one `sync_to_async` call. |
| [aset()](diskcache_oxide.DjangoCache.aset.md) | `set`, run in one `sync_to_async` call. |
| [aset_many()](diskcache_oxide.DjangoCache.aset_many.md) | [set_many](../reference/diskcache_oxide.DjangoCache.set_many.md), run in one `sync_to_async` call. |
| [atouch()](diskcache_oxide.DjangoCache.atouch.md) | `touch`, run in one `sync_to_async` call. |
| [check()](diskcache_oxide.DjangoCache.check.md) | Check the cache's consistency, returning the problems as warnings; see [Cache.check](../reference/diskcache_oxide.Cache.check.md). |
| [clear()](diskcache_oxide.DjangoCache.clear.md) | Remove every entry in the directory: every alias, prefix and version on this `LOCATION`. |
| [close()](diskcache_oxide.DjangoCache.close.md) | Nothing: Django calls it after every request, and the handle lives for the process. |
| [cull()](diskcache_oxide.DjangoCache.cull.md) | Remove expired entries, then evict until the cache is under `size_limit`. Returns how many. |
| [decr()](diskcache_oxide.DjangoCache.decr.md) | Subtract `delta` atomically, as `incr` adds it. |
| [delete()](diskcache_oxide.DjangoCache.delete.md) | Delete the key. Returns whether it was there. |
| [delete_many()](diskcache_oxide.DjangoCache.delete_many.md) | Delete the keys, up to `DELETE_CHUNK` at a time in one transaction (one per shard on a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache); a one-key chunk is a plain delete). Every key is made and validated first, so a `CacheKeyWarning` raised as an error deletes nothing. A [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) part-way leaves the chunks before it deleted, as a loop of deletes would. Inside the caller's own transaction on one shard of a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), keys on another shard raise the engine's `ValueError`. |
| [durable_stats()](diskcache_oxide.DjangoCache.durable_stats.md) | What `OPTIONS['durable']` has answered as a miss or False; see [Cache.durable_stats](../reference/diskcache_oxide.Cache.durable_stats.md). |
| [evict()](diskcache_oxide.DjangoCache.evict.md) | Remove every entry tagged `tag` (with `set(..., tag=)` or `add(..., tag=)`). Returns how many. |
| [expire()](diskcache_oxide.DjangoCache.expire.md) | Remove expired entries now, rather than waiting for background maintenance. Returns how many. |
| [get()](diskcache_oxide.DjangoCache.get.md) | The value, or `default` on a miss (a stored None is returned as None). |
| [get_backend_timeout()](diskcache_oxide.DjangoCache.get_backend_timeout.md) | Seconds from now, or None for forever. Zero or less means "don't store it", as in Django. |
| [get_many()](diskcache_oxide.DjangoCache.get_many.md) | The keys that are there, with their values; a stored None is returned. |
| [has_key()](diskcache_oxide.DjangoCache.has_key.md) | Whether the key is there and unexpired. |
| [incr()](diskcache_oxide.DjangoCache.incr.md) | Add `delta` atomically, across threads and processes, keeping the entry's expiry. |
| [maintenance_stats()](diskcache_oxide.DjangoCache.maintenance_stats.md) | What background maintenance has done; see [Cache.maintenance_stats](../reference/diskcache_oxide.Cache.maintenance_stats.md). |
| [make_and_validate_key()](diskcache_oxide.DjangoCache.make_and_validate_key.md) | The key as stored (`prefix:version:key`), checked by [validate_key](../reference/diskcache_oxide.DjangoCache.validate_key.md). |
| [open_handle()](diskcache_oxide.DjangoCache.open_handle.md) | Open this directory's handle and share it (or a durable alias's NullCache). |
| [pop()](diskcache_oxide.DjangoCache.pop.md) | Remove the key and return its value, or `default` if it's missing, atomically. |
| [serve_null()](diskcache_oxide.DjangoCache.serve_null.md) | Record a durable alias's failed open and log it. Used by [open_handle](../reference/diskcache_oxide.DjangoCache.open_handle.md); not called directly. |
| [set()](diskcache_oxide.DjangoCache.set.md) | Django's `set`, plus `tag=`: an entry tagged here can be removed with `evict(tag)`. |
| [set_many()](diskcache_oxide.DjangoCache.set_many.md) | A `set` per key, not one transaction: a value's pickling can run arbitrary code (load a session, run a query), which mustn't run holding the cache's write lock. Returns the keys that weren't stored, which only a `durable=True` cache can have. A durable `set` behind a held lock waits out the lock wait and returns False, so once one `set` returns False having itself taken half a lock wait, every key after it is returned untried: one wait, not one per key. A failure that comes at once (one value that can't be written) only fails that key, however long the batch has run. With a lock wait of 0 no `set` waits, so every key is tried. |
| [stats()](diskcache_oxide.DjangoCache.stats.md) | `(hits, misses)` since counting was enabled; see [Cache.stats](../reference/diskcache_oxide.Cache.stats.md). |
| [touch()](diskcache_oxide.DjangoCache.touch.md) | Give the key a new timeout. Returns whether it was there. |
| [validate_key()](diskcache_oxide.DjangoCache.validate_key.md) | Warn (`CacheKeyWarning`) about a key memcached couldn't store, as every Django backend does. |
