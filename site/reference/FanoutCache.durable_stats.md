# FanoutCache.durable_stats()

Every failure `durable=True` has answered as a miss or False on this handle, all shards together.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L2079-L2100)

``` python
FanoutCache.durable_stats()
```

`busy` counts by operation the calls a lock or a fork kept waiting past `timeout`; `broken` counts everything else the same way: a full disk, an I/O error, a damaged database. `lost_deletes` is how many `delete` calls failed in all, each counted under its cause too; the entry stays and can be served stale.

Counted in memory for the life of this object: the counts only go up, are never reset, and are kept across `close()` and reuse, so subtract two readings for a rate. Other handles and other processes aren't included, except that a forked child starts with its parent's counts at the fork. An unpickled cache starts at zero. All zero on a handle without `durable=True`, which raises instead.

## Examples

``` python
stats = cache.durable_stats()
lost = stats['lost_deletes']                   # how many invalidations did we lose?
damaged = sum(stats['broken'].values())        # anything but a busy lock
```
