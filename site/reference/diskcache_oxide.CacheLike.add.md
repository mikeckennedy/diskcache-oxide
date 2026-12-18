# CacheLike.add()

Store `value` only if `key` is missing or expired. True if it was stored.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L113-L116)

``` python
CacheLike.add(
    key,
    value,
    expire=None,
    *,
    tag=None,
    retry=False,
)
```
