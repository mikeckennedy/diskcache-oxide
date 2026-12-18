# FanoutCache.incr()

As [Cache.incr](../reference/diskcache_oxide.Cache.incr.md), on the key's shard: atomic across threads and processes.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1766-L1767)

``` python
FanoutCache.incr(
    key,
    delta=...,
    default=...,
    *,
    retry=False,
)
```
