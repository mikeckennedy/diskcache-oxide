# FanoutCache.maintenance_stats()

How background maintenance has gone on this cache in this process (see `maintenance_interval`): its interval in seconds (0 when off here, or closed), the turns that ran, the entries they removed, failures, and the last failure's message. A failure is also logged once per streak, as a WARNING on the `diskcache_oxide` logger, by the next single-key call on the cache (`get`, `set`, `incr` and the like); a cache nobody calls shows it here only. A thread that couldn't be started counts as failures too. On a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), every shard's counts summed, the largest interval, and the last error of the first shard, in shard order, that has one.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1939-L1947)

``` python
FanoutCache.maintenance_stats()
```
