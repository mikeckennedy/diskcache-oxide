# NullCache.push()

Store nothing and return the key an empty queue's first item gets: the item expires the instant it's written. Never forwarded to `invalidate=`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L693-L710)

``` python
NullCache.push(
    self,
    value: Any,
    prefix: None = None,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> int
NullCache.push(
    self,
    value: Any,
    prefix: str,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> str
NullCache.push(
    self,
    value: Any,
    prefix: Optional[str] = None,
    side: Literal["front", "back"] = "back",
    expire: Optional[float] = None,
    tag: Key = None,
    retry: bool = False,
) -> int | str
```
