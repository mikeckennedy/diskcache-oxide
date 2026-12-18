# FanoutCache.reset()

Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored now, or persist a new value and return it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1965-L1984)

``` python
FanoutCache.reset(
    key,
    value=...,
    update=True,
)
```

## Parameters

`key: bool`  
`'size_limit'`, `'cull_limit'`, `'eviction_policy'`, `'compress'` or `'compress_all'`.

`value: Any = …`  
The new value, checked as the constructor checks it; leave it out (or pass [ENOVAL](../reference/ENOVAL.md#diskcache_oxide.ENOVAL)) to read. On a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) a `size_limit` is a total, split across the shards.

`update: bool = True`  
Must be True: there's no SQLite pragma to skip (diskcache's `update=False`).

## Returns

`int | Literal['least-recently-stored', 'none'] | bool | int | str`  
The setting: an `int` for a limit or for `compress` (the level, 0 for none), the

policy's name for `eviction_policy`, a `bool` for `compress_all`.

## Raises

`ValueError`  
Another key, `update=False`, or a value the constructor would refuse.

`TypeError`  
A limit that isn't an `int`, a policy that isn't a `str`, a `compress` that isn't an `int` or a `bool`, or a `compress_all` that isn't a `bool`.
