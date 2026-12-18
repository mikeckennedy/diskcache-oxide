# NullCache.read()

Always raises `KeyError`, as every entry has already expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L478-L482)

``` python
NullCache.read(
    key,
    *,
    retry=False,
)
```
