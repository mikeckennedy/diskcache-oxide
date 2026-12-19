# Cache.peek()

The item at `side` of a queue, without removing it, as diskcache's `peek`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1358-L1372)

``` python
Cache.peek(
    prefix=None,
    default=(None, None),
    side="front",
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```

Writes only what `get` would (D-055): expired items are passed over and left for `expire()`. Arguments and return values as for `pull()`.
