# CacheLike.pop()

Remove `key` and return its value, or `default`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L155-L158)

``` python
CacheLike.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[False] = False,
    retry: bool = False,
) -> Any
CacheLike.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[False] = False,
    retry: bool = False,
) -> tuple[Any, Optional[float]]
CacheLike.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Key]
CacheLike.pop(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Optional[float], Key]
```
