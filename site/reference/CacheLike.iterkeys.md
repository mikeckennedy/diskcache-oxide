# CacheLike.iterkeys()

Iterate over keys in sorted order, optionally only those starting with `prefix`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L219-L220)

``` python
CacheLike.iterkeys(
    self,
    prefix: str,
    reverse: bool = False,
) -> Iterator[str]
CacheLike.iterkeys(
    self,
    prefix: None = None,
    reverse: bool = False,
) -> Iterator[Key]
```
