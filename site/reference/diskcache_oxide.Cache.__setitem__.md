# Cache.\_\_setitem\_\_()

`cache[key] = value`: store a value that never expires, like `set()`. Under `durable=True` a failed write is dropped.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1391-L1393)

``` python
Cache.__setitem__(
    key,
    value,
    /,
)
```
