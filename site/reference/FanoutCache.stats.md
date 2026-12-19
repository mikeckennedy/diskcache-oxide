# FanoutCache.stats()

`(hits, misses)` of `get` and `cache[key]` in this process, as diskcache's `stats()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1991-L2004)

``` python
FanoutCache.stats(
    enable=True,
    reset=False,
)
```

Returns the counts as they were, then resets them if `reset`, then turns counting on or off with [enable](../reference/diskcache_oxide.Caches.enable.md) (off by default). Counted per process and in memory, never in the database, so a read never writes: other processes' lookups aren't included, the counts start from zero when the process (or a forked child) starts, and every handle on one directory in a process shares them. `in`, `pop` and iteration don't count; a durable outage answered as a miss counts as nothing. A [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) sums its shards.

## Raises

`ForkedInsideTransactionError`  
This process is a child that a fork left unable to use this cache (D-020).
