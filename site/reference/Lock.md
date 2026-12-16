# Lock

A lock shared by every thread and process on the cache: `acquire()`, `release()`, [locked()](../reference/Lock.md#diskcache_oxide.Lock.locked), or `with lock:`. Not reentrant (see [RLock](../reference/RLock.md#diskcache_oxide.RLock)); any holder of the key can release it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L133-L167)

``` python
Lock(
    cache,
    key,
    expire=None,
    tag=None,
)
```

`acquire()` polls every millisecond until it gets the lock. Give it an `expire` so a holder that dies without releasing doesn't keep it forever.

## Methods

| Name | Description |
|----|----|
| [acquire()](#diskcache_oxide.Lock.acquire) | Wait for the lock and take it. |
| [locked()](#diskcache_oxide.Lock.locked) | Whether someone holds the lock. |
| [release()](#diskcache_oxide.Lock.release) | Release the lock. |

### acquire()

Wait for the lock and take it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L149-L153)

``` python
acquire()
```

### locked()

Whether someone holds the lock.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L159-L161)

``` python
locked()
```

### release()

Release the lock.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L155-L157)

``` python
release()
```
