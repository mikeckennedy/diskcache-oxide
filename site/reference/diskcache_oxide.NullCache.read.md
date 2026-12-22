# NullCache.read()

Always raises `KeyError`, as every entry has already expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L494-L498)

``` python
NullCache.read(
    key,
    *,
    retry=False,
)
```
