# FanoutCache.cull()

Remove expired entries, then evict the least recently stored from each shard until it's under its share of `size_limit`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1868-L1882)

``` python
FanoutCache.cull(
    *,
    timeout=None,
    retry=False,
)
```

## Parameters

`timeout: Optional[float] = None`  
As for `expire`: one budget for the whole call.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Returns

`int`  
How many entries were removed.

## Raises

`Timeout`  
As for `expire`, with `removed` and `failed_shards`.
