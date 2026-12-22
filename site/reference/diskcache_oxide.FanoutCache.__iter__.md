# FanoutCache.\_\_iter\_\_()

Iterate over every key once: shard 0's in insertion order, then shard 1's, and so on.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L2063-L2068)

``` python
FanoutCache.__iter__()
```

That isn't the order keys were stored in across the cache. Each shard's walk covers the entries there when the walk reached it, as [Cache.\_\_iter\_\_](../reference/diskcache_oxide.Cache.__iter__.md) does. Otherwise as `iterkeys()`.
