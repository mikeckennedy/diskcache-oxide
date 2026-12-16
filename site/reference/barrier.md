# barrier()

A decorator running the function under a lock made by `lock_factory(cache, key, expire=...)` ([Lock](../reference/Lock.md#diskcache_oxide.Lock), [RLock](../reference/RLock.md#diskcache_oxide.RLock), [BoundedSemaphore](../reference/BoundedSemaphore.md#diskcache_oxide.BoundedSemaphore), or one of your own): one caller at a time, everywhere.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L301-L325)

``` python
barrier(
    cache,
    lock_factory,
    name=None,
    expire=None,
    tag=None,
)
```
