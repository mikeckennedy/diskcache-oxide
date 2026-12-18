# EmptyDirWarning

diskcache's warning for an empty folder. Kept for code that imports it: `check()` never issues it, since empty value folders are normal on an open cache (`check(fix=True)` sweeps them).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_warnings.py#L9-L11)

``` python
EmptyDirWarning()
```
