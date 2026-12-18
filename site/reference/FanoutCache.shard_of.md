# FanoutCache.shard_of()

The shard `key` lives in, from 0 to `shards - 1`: the same in every process and release.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1563-L1570)

``` python
FanoutCache.shard_of(key)
```

## Examples

``` python
cache.shard_of('user:42') == cache.shard_of('user:42:profile')   # usually False: no grouping by prefix
```
