# DjangoCache.incr()

Add `delta` atomically, across threads and processes, keeping the entry's expiry.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/djangocache.py#L379-L390)

``` python
DjangoCache.incr(
    key,
    delta=1,
    version=None,
)
```

## Raises

`ValueError`  
The key is missing or expired.

`TypeError`  
The stored value isn't a number (an `int` or a `float`; a stored `bool` doesn't count).
