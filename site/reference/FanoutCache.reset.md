## FanoutCache.reset()


Read [size_limit](Cache.size_limit.md#diskcache_oxide.Cache.size_limit), [cull_limit](Cache.cull_limit.md#diskcache_oxide.Cache.cull_limit), [eviction_policy](Cache.eviction_policy.md#diskcache_oxide.Cache.eviction_policy), [compress](Cache.compress.md#diskcache_oxide.Cache.compress) or [compress_all](Cache.compress_all.md#diskcache_oxide.Cache.compress_all) as stored


Usage

``` python
FanoutCache.reset(
    key,
    value=...,
    update=True,
)
```


now, or persist a new value and return it.


## Parameters


`key: bool`  
`'size_limit'`, `'cull_limit'`, `'eviction_policy'`, `'compress'` or `'compress_all'`.

`value: Any = …`  
The new value, checked as the constructor checks it; leave it out (or pass [ENOVAL](ENOVAL.md#diskcache_oxide.ENOVAL)) to read. On a [FanoutCache](FanoutCache.md#diskcache_oxide.FanoutCache) a [size_limit](Cache.size_limit.md#diskcache_oxide.Cache.size_limit) is a total, split across the shards.

`update: bool = ``True`  
Must be True: there's no SQLite pragma to skip (diskcache's `update=False`).


## Returns


`int | Literal['least-recently-stored', 'none'] | bool | int | str`  
The setting: an `int` for a limit or for [compress](Cache.compress.md#diskcache_oxide.Cache.compress) (the level, 0 for none), the

policy's name for [eviction_policy](Cache.eviction_policy.md#diskcache_oxide.Cache.eviction_policy), a `bool` for [compress_all](Cache.compress_all.md#diskcache_oxide.Cache.compress_all).


## Raises


`ValueError`  
Another key, `update=False`, or a value the constructor would refuse.

`TypeError`  
A limit that isn't an `int`, a policy that isn't a `str`, a [compress](Cache.compress.md#diskcache_oxide.Cache.compress) that isn't an `int` or a `bool`, or a [compress_all](Cache.compress_all.md#diskcache_oxide.Cache.compress_all) that isn't a `bool`.
