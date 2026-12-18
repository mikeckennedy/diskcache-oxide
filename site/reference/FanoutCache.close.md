# FanoutCache.close()

Close this handle on every shard, as [Cache.close()](../reference/diskcache_oxide.Cache.close.md) does for one.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L2026-L2035)

``` python
FanoutCache.close(
    *,
    checkpoint=True,
)
```

The whole close shares one budget: the checkpoints share at most 1 second, and behind a fork that stays stuck every release together waits at most 1 second more. It never raises. Using the cache again reopens the shards it touches.

## Parameters

`checkpoint: bool = True`  
Checkpoint each shard's write-ahead log first, as [Cache.close](../reference/diskcache_oxide.Cache.close.md) does.
