# Caches.remove_old_formats()

Run `remove_old_formats()` on every registered cache, opening each one, even while it's disabled. Returns what each removed, or None for a cache that couldn't be opened or cleaned (logged; the rest still run).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L583-L598)

``` python
Caches.remove_old_formats()
```

It doesn't check whether an older diskcache-oxide still uses those files: call it once no older worker is left. See [Cache.remove_old_formats()](../reference/diskcache_oxide.Cache.remove_old_formats.md).
