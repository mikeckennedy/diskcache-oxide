# NullCache.evict()

0, or with `invalidate=`, evict `tag` from that cache (passing `timeout` on) and return its count.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L764-L777)

``` python
NullCache.evict(
    tag,
    *,
    timeout=None,
    retry=False,
)
```
