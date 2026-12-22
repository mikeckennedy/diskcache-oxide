# FanoutCache.add()

As [Cache.add](../reference/diskcache_oxide.Cache.add.md), on the key's shard: atomic across threads and processes.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1746-L1757)

``` python
FanoutCache.add(
    key,
    value,
    expire=None,
    *,
    read=False,
    tag=None,
    retry=False,
    compress=None,
)
```
