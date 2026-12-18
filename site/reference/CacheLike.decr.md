# CacheLike.decr()

Subtract `delta` from the number under `key`, atomically, and return the result.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L166-L167)

``` python
CacheLike.decr(
    key,
    delta=1,
    default=0,
    *,
    retry=False,
)
```
