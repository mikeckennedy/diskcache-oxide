# NullCache.set()

Return True without storing anything: the write succeeds, then expires instantly.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L536-L559)

``` python
NullCache.set(
    key,
    value,
    expire=None,
    *,
    read=False,
    tag=None,
    retry=False,
    compress=None,
)
```

With `read=True` the source is checked as a real cache checks it (`TypeError` for a `str` or a text-mode file) and is not read, so it's still at its start afterwards.
