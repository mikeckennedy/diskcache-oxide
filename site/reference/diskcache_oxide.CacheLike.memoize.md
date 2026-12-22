# CacheLike.memoize()

A decorator caching a function's results in this cache (diskcache's `memoize`).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L205-L213)

``` python
CacheLike.memoize(
    name=None,
    typed=False,
    expire=None,
    tag=None,
    ignore=(),
)
```
