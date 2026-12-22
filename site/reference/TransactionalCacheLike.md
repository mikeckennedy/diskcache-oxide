# TransactionalCacheLike

A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) with `transact()` and the queue calls (`push`, `pull`, `peek`, `peekitem`), which [Cache](../reference/Cache.md#diskcache_oxide.Cache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) both have and [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) doesn't.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L277-L369)

``` python
TransactionalCacheLike()
```

On a [Cache](../reference/Cache.md#diskcache_oxide.Cache), `with cache.transact() as tx:` runs the block's calls on this thread in one write transaction; `tx` is the cache. On a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) it's a no-op that yields the [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache).

## Examples

``` python
from diskcache_oxide import TransactionalCacheLike

def count(cache: TransactionalCacheLike, path: str) -> None:
    with cache.transact() as tx:
        tx.incr('requests')
        tx.incr(f'requests:{path}')
```

## Methods

| Name | Description |
|----|----|
| [peek()](#diskcache_oxide.TransactionalCacheLike.peek) | `(key, value)` at a queue's end, or `default`, without removing it. |
| [peekitem()](#diskcache_oxide.TransactionalCacheLike.peekitem) | The newest (or oldest) `(key, value)` of any key, without removing it. |
| [pull()](#diskcache_oxide.TransactionalCacheLike.pull) | Remove and return `(key, value)` from a queue, or `default`. |
| [push()](#diskcache_oxide.TransactionalCacheLike.push) | Push `value` onto a queue and return its key (None on a durable outage). |
| [transact()](#diskcache_oxide.TransactionalCacheLike.transact) | A context manager holding a write transaction for the block, yielding the cache. |

### peek()

`(key, value)` at a queue's end, or `default`, without removing it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L356-L366)

``` python
peek(
    prefix=None,
    default=(None, None),
    side="front",
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```

### peekitem()

The newest (or oldest) `(key, value)` of any key, without removing it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L368-L369)

``` python
peekitem(
    last=True,
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```

### pull()

Remove and return `(key, value)` from a queue, or `default`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L344-L354)

``` python
pull(
    prefix=None,
    default=(None, None),
    side="front",
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```

### push()

Push `value` onto a queue and return its key (None on a durable outage).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L332-L342)

``` python
push(
    self,
    value: Any,
    prefix: None = None,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> Optional[int]
push(
    self,
    value: Any,
    prefix: str,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> Optional[str]
push(
    self,
    value: Any,
    prefix: Optional[str] = None,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> Optional[int | str]
```

### transact()

A context manager holding a write transaction for the block, yielding the cache.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L296-L297)

``` python
transact(retry=False)
```
