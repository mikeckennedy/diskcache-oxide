# RLock

A reentrant lock shared by every thread and process on the cache: the thread holding it may take it again, and must release it as many times. Another thread or process waits.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L170-L211)

``` python
RLock(
    cache,
    key,
    expire=None,
    tag=None,
)
```

## Methods

| Name | Description |
|----|----|
| [acquire()](#diskcache_oxide.RLock.acquire) | Wait for the lock, or take it again if this thread holds it. |
| [release()](#diskcache_oxide.RLock.release) | Release once. Raises `AssertionError` if this thread doesn't hold the lock. |

### acquire()

Wait for the lock, or take it again if this thread holds it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L186-L196)

``` python
acquire()
```

### release()

Release once. Raises `AssertionError` if this thread doesn't hold the lock.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L198-L205)

``` python
release()
```
