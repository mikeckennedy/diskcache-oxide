# Cache.decr()

Subtract `delta` from the number stored under `key`, atomically. See `incr()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L892-L900)

``` python
Cache.decr(
    key,
    delta=...,
    default=...,
    *,
    retry=False,
)
```

## Returns

`int | float`  
The new value.

## Raises

`ValueError`  
`delta` or `default` is an infinity or a NaN, as for `incr()`.
