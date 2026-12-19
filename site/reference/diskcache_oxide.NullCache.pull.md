# NullCache.pull()

Return `default` (widened as [Cache.pull](../reference/diskcache_oxide.Cache.pull.md) widens it): the queue is always empty. Never forwarded to `invalidate=`, which a switched-off cache must not consume.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/null.py#L728-L743)

``` python
NullCache.pull(
    prefix=None,
    default=(None, None),
    side="front",
    *,
    expire_time=False,
    tag=False,
    retry=False,
)
```
