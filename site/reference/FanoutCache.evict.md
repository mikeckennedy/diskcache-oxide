# FanoutCache.evict()

Remove every entry tagged `tag` that existed when the call started, from every shard, as [Cache.evict](../reference/diskcache_oxide.Cache.evict.md).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1820-L1836)

``` python
FanoutCache.evict(
    tag,
    *,
    timeout=None,
    retry=False,
)
```

## Parameters

`tag: Key`  
The tag.

`timeout: Optional[float] = None`  
As for `expire`: one budget for the whole call.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Returns

`int`  
How many entries were removed.

## Raises

`TypeError`  
`tag` isn't a key type.

`Timeout`  
As for `expire`, with `removed` and `failed_shards`.
