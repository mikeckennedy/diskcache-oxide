# CacheLike.reset()

Read or set `size_limit`, `cull_limit` or `eviction_policy`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L199-L200)

``` python
CacheLike.reset(
    self,
    key: Literal["size_limit", "cull_limit"],
    value: Any = ...,
    update: bool = True,
) -> int
CacheLike.reset(
    self,
    key: Literal["eviction_policy"],
    value: Any = ...,
    update: bool = True,
) -> Literal["least-recently-stored", "none"]
CacheLike.reset(
    self,
    key: str,
    value: Any = ...,
    update: bool = True,
) -> int | str
```
