# FanoutCache.checkpoint()

Checkpoint every shard's write-ahead log and truncate it to zero, as [Cache.checkpoint](../reference/diskcache_oxide.Cache.checkpoint.md) does.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1883-L1897)

``` python
FanoutCache.checkpoint(
    *,
    timeout=None,
)
```

## Parameters

`timeout: Optional[float] = None`  
Seconds to keep retrying busy shards, for the whole call (default: the cache's `timeout`). A shard reached after it's spent still gets one try.

## Returns

`bool`  
True if every shard's log was reset, False if readers or writers in other processes, or

a pending fork, kept any of them busy.

## Raises

`OSError`  
A real error, such as a full disk, on some shard, raised after every shard was tried. It carries `failed_shards` (see the class docs).
