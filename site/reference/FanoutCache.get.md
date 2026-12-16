# FanoutCache.get()

As [Cache.get](../reference/diskcache_oxide.Cache.get.md), on the key's shard.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1612-L1623)

``` python
FanoutCache.get(
    key,
    default=None,
    *,
    read=False,
    expire_time=False,
    tag=False,
    retry=False,
)
```
