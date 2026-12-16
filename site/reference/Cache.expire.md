# Cache.expire()

Remove every expired entry, and its value file.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1078-L1098)

``` python
Cache.expire(
    *,
    timeout=None,
    retry=False,
)
```

Works in chunks and lets other writers in between them. Background maintenance already does this every `maintenance_interval`, so call it only when you want it done now.

## Parameters

`timeout: Optional[float] = None`  
Seconds each chunk may wait for the write lock (another thread's or another process's), for this call only (default: the cache's `timeout`). It bounds each wait, not the whole call.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Returns

`int`  
How many entries were removed.

## Examples

``` python
removed = cache.expire(timeout=10.0)   # when it has to be done now, with its own timeout
```
