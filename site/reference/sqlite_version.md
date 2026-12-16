# sqlite_version()

The SQLite version reported at runtime by `sqlite3_libversion()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L101-L109)

``` python
sqlite_version()
```

## Examples

``` python
import diskcache_oxide
diskcache_oxide.sqlite_version()   # '3.55.0', the bundled library, whatever the system has
```
