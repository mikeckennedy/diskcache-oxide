# NullCache.add()

Return True without storing anything: the key is always absent, so the add succeeds.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L565-L588)

``` python
NullCache.add(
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

With caching off, every caller's `add()` succeeds, so don't rely on it for job claims or locks. A `Cache(durable=True)` does the opposite when a write fails: its `add()` returns False.
