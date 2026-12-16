# CacheLike.checkpoint()

Empty the write-ahead log. True if it was reset, False if other processes kept it busy.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L234-L235)

``` python
CacheLike.checkpoint(
    *,
    timeout=None,
)
```
