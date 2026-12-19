# CacheLike.evict()

Remove every entry tagged `tag` that existed when the call started. Returns how many.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L228-L229)

``` python
CacheLike.evict(
    tag,
    *,
    timeout=None,
    retry=False,
)
```
