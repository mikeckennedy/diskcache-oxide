# NullCache.pop()

Return `default`, shaped as `get()` returns it. With `invalidate=`, also delete the key from that cache.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L647-L656)

``` python
NullCache.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[False] = False,
    retry: bool = False,
) -> Any
NullCache.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[False] = False,
    retry: bool = False,
) -> tuple[Any, Optional[float]]
NullCache.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Key]
NullCache.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Optional[float], Key]
```
