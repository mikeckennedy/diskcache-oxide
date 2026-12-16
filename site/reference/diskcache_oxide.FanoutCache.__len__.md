# FanoutCache.\_\_len\_\_()

The number of live entries in every shard: expired ones don't count, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L2050-L2054)

``` python
FanoutCache.__len__()
```

Raises on any shard's failure, under `durable=True` too.
