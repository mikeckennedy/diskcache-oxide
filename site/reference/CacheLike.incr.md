# CacheLike.incr()

Add `delta` to the number under `key`, atomically, and return the result.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L163-L164)

``` python
CacheLike.incr(
    key,
    delta=1,
    default=0,
    *,
    retry=False,
)
```
