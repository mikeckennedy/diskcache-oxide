# FanoutCache.volume()

The total disk use in bytes of every shard (databases plus value files).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1801-L1805)

``` python
FanoutCache.volume()
```

Raises on any shard's failure, under `durable=True` too.
