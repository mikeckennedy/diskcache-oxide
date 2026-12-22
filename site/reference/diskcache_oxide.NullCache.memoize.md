# NullCache.memoize()

As [Cache.memoize](../reference/diskcache_oxide.Cache.memoize.md), but every call runs the function, as every entry has already expired. The arguments are still checked as keys, so a call that would fail on a real cache fails here.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L795-L807)

``` python
NullCache.memoize(
    name=None,
    typed=False,
    expire=None,
    tag=None,
    ignore=(),
)
```
