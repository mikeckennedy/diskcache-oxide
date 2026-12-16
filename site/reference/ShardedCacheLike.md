# ShardedCacheLike

A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) with a sharded cache's `transact(*, key, retry=False)`, which [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) both have.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L369-L390)

``` python
ShardedCacheLike()
```

On a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), `with cache.transact(key='total') as tx:` runs the block's calls on this thread for keys on `key`'s shard in one write transaction, and refuses keys on other shards (`ValueError`); `tx` is the cache. On a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) it's a no-op that yields the [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache). `key` is keyword-only, so `transact('total')` is a type error rather than a `retry` of 'total'.

## Examples

``` python
from diskcache_oxide import ShardedCacheLike

def bump(cache: ShardedCacheLike, key: Key) -> None:
    with cache.transact(key=key) as tx:
        tx.set(key, tx.get(key, 0) + 1)
```

## Methods

| Name | Description |
|----|----|
| [transact()](#diskcache_oxide.ShardedCacheLike.transact) | A context manager holding a write transaction on `key`'s shard for the block, yielding the cache. |

### transact()

A context manager holding a write transaction on `key`'s shard for the block, yielding the cache.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L389-L390)

``` python
transact(
    *,
    key,
    retry=False,
)
```
