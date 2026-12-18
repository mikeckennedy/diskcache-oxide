# BoundedSemaphore

A semaphore shared by every thread and process on the cache: at most `value` holders at once. Releasing more than were acquired raises `AssertionError`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L214-L250)

``` python
BoundedSemaphore(
    cache,
    key,
    value=1,
    expire=None,
    tag=None,
)
```

## Methods

| Name | Description |
|----|----|
| [acquire()](#diskcache_oxide.BoundedSemaphore.acquire) | Wait for a free slot and take it. |
| [release()](#diskcache_oxide.BoundedSemaphore.release) | Give a slot back. |

### acquire()

Wait for a free slot and take it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L227-L236)

``` python
acquire()
```

### release()

Give a slot back.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L238-L244)

``` python
release()
```
