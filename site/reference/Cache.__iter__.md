# Cache.\_\_iter\_\_()

Iterate over keys in insertion order. An overwrite keeps its key's place. The walk covers the entries there when it began: one stored meanwhile isn't yielded, and one deleted and stored again is yielded once, as in diskcache.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1435-L1442)

``` python
Cache.__iter__()
```

As with `iterkeys()`, expired entries are skipped, and `next()` raises `ValueError` while another thread is inside it.
