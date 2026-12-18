# DjangoCache.make_and_validate_key()

The key as stored (`prefix:version:key`), checked by [validate_key](../reference/diskcache_oxide.DjangoCache.validate_key.md).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/djangocache.py#L313-L322)

``` python
DjangoCache.make_and_validate_key(
    key,
    version=None,
)
```

A `KEY_FUNCTION`'s `str` subclass becomes a `str`; anything else raises `TypeError`.
