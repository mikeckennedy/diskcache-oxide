# TransactionBusy

A thread holding one cache's transaction couldn't begin another's, because another thread holds its write lock. It fails at once rather than waiting, since the holder could be waiting on a lock this thread holds.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L59-L61)

``` python
TransactionBusy()
```
