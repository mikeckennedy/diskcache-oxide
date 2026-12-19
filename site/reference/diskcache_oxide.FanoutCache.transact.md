# FanoutCache.transact()

A write transaction on the shard `key` lives in, for `with cache.transact(key='total') as tx:`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1602-L1642)

``` python
FanoutCache.transact(
    *,
    key,
    retry=False,
)
```

It is [Cache.transact()](../reference/diskcache_oxide.Cache.transact.md) on that one shard: `tx` is this FanoutCache, calls on this thread inside the block for keys on that shard run in the transaction (through any handle on the root), it commits when the block exits and rolls back if the block raises, and a nested `transact` for a key on the same shard joins it. Other threads' and processes' writes to that shard wait for it; the other shards are not locked.

Inside the block, a call on this thread for a key on any other shard raises `ValueError`, reads included, through any handle on the root, and so does a `transact` for a key on another shard (its writes could not be in the transaction). Use [shard_of](../reference/diskcache_oxide.FanoutCache.shard_of.md) to check that keys share a shard. Calls over every shard raise `ValueError` on this thread inside the block too: `len()`, `volume()`, `iter()`, `iterkeys()` (and `next()` on an iterator made before the block), `clear()`, `expire()`, `cull()` and `checkpoint()`. They would run inside the transaction on its shard and outside it on the others.

The check costs one atomic load while no transaction is open anywhere in the process; while one is (any thread's, any cache's), keyed calls, calls over every shard and iterator `next()`s also look at each shard that holds one.

As on [Cache](../reference/Cache.md#diskcache_oxide.Cache), a transaction belongs to a thread, not an asyncio task, a block that didn't commit raises [TransactionAborted](../reference/TransactionAborted.md#diskcache_oxide.TransactionAborted) at its exit, and under `durable=True` a failure to begin, or inside the block, raises.

## Parameters

`key: Key`  
Keyword-only. Any key on the shard to hold; it needn't exist.

`retry: bool = False`  
As for [Cache.transact()](../reference/diskcache_oxide.Cache.transact.md).

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Raises

`TypeError`  
`key` isn't a key type, or `retry` isn't a `bool`.

## Examples

``` python
with cache.transact(key='totals:2026-11') as tx:
    n = tx.get('totals:2026-11', 0)
    tx.set('totals:2026-11', n + 1)
```
