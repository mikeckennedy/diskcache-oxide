# NullCache.iterkeys()

Yield nothing, or with `invalidate=`, that cache's keys, so list-then-delete still works.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L813-L817)

``` python
NullCache.iterkeys(
    self,
    prefix: str,
    reverse: bool = False,
) -> Iterator[str]
NullCache.iterkeys(
    self,
    prefix: None = None,
    reverse: bool = False,
) -> Iterator[Key]
```
