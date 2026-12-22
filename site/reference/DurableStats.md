# DurableStats

The failures `durable=True` has answered as a miss or False on one handle: `durable_stats()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_types.py#L48-L63)

``` python
DurableStats
```

`busy` and `broken` count by operation (`'get'`, `'set'`, `'delete'` and so on; `key in cache` is `'in'`): `busy` is a lock or a fork that outlasted `timeout`, `broken` everything else (a full disk, an I/O error, a damaged database). Every operation is there, 0 if it never failed, and a later 1.x release may add one. `lost_deletes` is how many `delete` calls failed in all, each counted under its cause too: the entry stays and can be served stale.

The counts only go up, for the life of the cache object: kept across `close()` and reuse, never reset. Subtract two readings for a rate.
