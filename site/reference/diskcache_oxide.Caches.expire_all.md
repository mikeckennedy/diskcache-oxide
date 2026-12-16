# Caches.expire_all()

Remove expired entries from every cache. Returns how many each removed, or None for a cache that couldn't be opened or expired (logged; the rest still run).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L571-L581)

``` python
Caches.expire_all(
    *,
    timeout=None,
)
```
