# Caches.\_\_getitem\_\_()

The named plain cache: opened on first use, then the same object every time.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L309-L327)

``` python
Caches.__getitem__(name)
```

A [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) while it can't be opened (see the class docs), or `NullCache(invalidate=real)` while it's disabled. The type is [TransactionalCacheLike](../reference/TransactionalCacheLike.md#diskcache_oxide.TransactionalCacheLike), so `caches[name].transact()` checks; a cache registered with `shards=` is read with [fanout()](../reference/diskcache_oxide.Caches.fanout.md), whose `transact` takes a key.

## Raises

`KeyError`  
No cache by that name is registered.

`TypeError`  
The cache was registered with `shards=` (use `fanout(name)`), or its settings are invalid.

`ValueError`  
Its settings are invalid.
