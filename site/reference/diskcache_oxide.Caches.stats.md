# Caches.stats()

Count and volume for every registered cache, opening each one. Never raises for a cache that can't be read: its `error` says why.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L539-L559)

``` python
Caches.stats()
```

## Examples

``` python
for name, stat in caches.stats().items():
    print(name, stat.count, stat.volume, stat.error or 'ok')
```
