# NullCache.reset()

Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all`, or set it (checked as [Cache](../reference/Cache.md#diskcache_oxide.Cache) checks it) and return it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L373-L413)

``` python
NullCache.reset(
    self,
    key: Literal["size_limit", "cull_limit", "compress"],
    value: Any = ...,
    update: bool = True,
) -> int
NullCache.reset(
    self,
    key: Literal["eviction_policy"],
    value: Any = ...,
    update: bool = True,
) -> Literal["least-recently-stored", "none"]
NullCache.reset(
    self,
    key: Literal["compress_all"],
    value: Any = ...,
    update: bool = True,
) -> bool
NullCache.reset(
    self,
    key: str,
    value: Any = ...,
    update: bool = True,
) -> int | str
```
