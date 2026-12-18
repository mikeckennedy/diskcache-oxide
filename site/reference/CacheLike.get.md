# CacheLike.get()

Return the value for `key`, or `default` if it's missing or expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L103-L106)

``` python
CacheLike.get(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[False] = False,
    retry: bool = False,
) -> Any
CacheLike.get(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[False] = False,
    retry: bool = False,
) -> tuple[Any, Optional[float]]
CacheLike.get(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[False] = False,
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Key]
CacheLike.get(
    self,
    key: Key,
    default: Any = None,
    expire_time: Literal[True],
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Optional[float], Key]
```
