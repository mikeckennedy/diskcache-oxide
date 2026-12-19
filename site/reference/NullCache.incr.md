# NullCache.incr()

Return `default + delta`, since every count starts again from `default`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L597-L607)

``` python
NullCache.incr(
    key,
    delta=1,
    default=0,
    *,
    retry=False,
)
```

## Raises

`KeyError`  
`default` is None.
