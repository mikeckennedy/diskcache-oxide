# CacheLike.set()

Store `value` under `key`, with an optional expiry in seconds.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L108-L111)

``` python
CacheLike.set(
    key,
    value,
    expire=None,
    *,
    tag=None,
    retry=False,
)
```
