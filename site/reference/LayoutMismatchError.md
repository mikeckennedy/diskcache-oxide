# LayoutMismatchError

The directory's layout doesn't match how it was opened: a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache) on a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) root or shard, a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) on a plain [Cache](../reference/Cache.md#diskcache_oxide.Cache)'s directory, a shard opened as another index or count than it records, or a `shards=` that differs from the stored count. Also a `ValueError`, which is what these raised before.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L89-L92)

``` python
LayoutMismatchError()
```
