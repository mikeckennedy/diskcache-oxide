# Memoized

A function wrapped by `memoize`: called as the function was, plus [\_\_cache_key\_\_](../reference/Memoized.md#diskcache_oxide.Memoized.__cache_key__).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_types.py#L12-L21)

``` python
Memoized()
```

## Methods

| Name | Description |
|----|----|
| [\_\_cache_key\_\_()](#diskcache_oxide.Memoized.__cache_key__) | The cache key a call with these arguments uses, for `cache.delete(f.__cache_key__(...))`. |

### \_\_cache_key\_\_()

The cache key a call with these arguments uses, for `cache.delete(f.__cache_key__(...))`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_types.py#L19-L21)

``` python
__cache_key__(
    *args,
    **kwargs,
)
```
