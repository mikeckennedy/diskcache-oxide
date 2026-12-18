# DjangoCache.add()

Django's `add`, plus `tag=`: an entry tagged here can be removed with `evict(tag)`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/djangocache.py#L345-L350)

``` python
DjangoCache.add(
    key,
    value,
    timeout=DEFAULT_TIMEOUT,
    version=None,
    tag=None,
)
```
