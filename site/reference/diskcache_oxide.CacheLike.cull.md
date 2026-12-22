# CacheLike.cull()

Remove expired entries, then evict until under `size_limit`. Returns how many.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L231-L232)

``` python
CacheLike.cull(
    *,
    timeout=None,
    retry=False,
)
```
