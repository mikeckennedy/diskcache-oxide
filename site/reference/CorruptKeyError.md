# CorruptKeyError

A stored key couldn't be read: its bytes aren't a key this build wrote (a damaged page or file). Raised by iteration, which never skips a key it can't read.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L75-L77)

``` python
CorruptKeyError()
```
