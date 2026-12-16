# Cache.peekitem()

The newest entry (or with `last=False`, the oldest) of any key, without removing it, as diskcache's `peekitem`. Writes only what `get` would; expired entries are passed over.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1344-L1353)

``` python
Cache.peekitem(
    last=True,
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```

## Returns

`Any`  
`(key, value)`, widened with `expire_time` and `tag` as for `pull()`.

## Raises

`KeyError`  
The cache has no live entry.
