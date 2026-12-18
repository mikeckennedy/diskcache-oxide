# DjangoCache.set()

Django's `set`, plus `tag=`: an entry tagged here can be removed with `evict(tag)`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/djangocache.py#L357-L362)

``` python
DjangoCache.set(
    key,
    value,
    timeout=DEFAULT_TIMEOUT,
    version=None,
    tag=None,
)
```
