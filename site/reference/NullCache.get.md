# NullCache.get()

Return `default`, as every entry has already expired. With `expire_time=True` or `tag=True`, `(default, None)`; with both, `(default, None, None)`. `read=True` changes nothing: there is never a value to open a reader on.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L477-L492)

``` python
NullCache.get(
    self,
    key: Key,
    default: Any = None,
    read: bool = False,
    expire_time: Literal[False] = False,
    tag: Literal[False] = False,
    retry: bool = False,
) -> Any
NullCache.get(
    self,
    key: Key,
    default: Any = None,
    read: bool = False,
    expire_time: Literal[True],
    tag: Literal[False] = False,
    retry: bool = False,
) -> tuple[Any, Optional[float]]
NullCache.get(
    self,
    key: Key,
    default: Any = None,
    read: bool = False,
    expire_time: Literal[False] = False,
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Key]
NullCache.get(
    self,
    key: Key,
    default: Any = None,
    read: bool = False,
    expire_time: Literal[True],
    tag: Literal[True],
    retry: bool = False,
) -> tuple[Any, Optional[float], Key]
```
