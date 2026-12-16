# Caches.disable()

Later lookups of these caches return `NullCache(invalidate=real)`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L508-L522)

``` python
Caches.disable(*names)
```

## Examples

``` python
caches.disable('pages')       # reads miss, writes are dropped, deletes still land
caches['pages'].get('/about') # None
caches.enable('pages')
```
