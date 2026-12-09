## NullCache.reset()


Read [size_limit](Cache.size_limit.md#diskcache_oxide.Cache.size_limit), [cull_limit](Cache.cull_limit.md#diskcache_oxide.Cache.cull_limit), [eviction_policy](Cache.eviction_policy.md#diskcache_oxide.Cache.eviction_policy), [compress](Cache.compress.md#diskcache_oxide.Cache.compress) or [compress_all](Cache.compress_all.md#diskcache_oxide.Cache.compress_all), or set it


Usage

``` python
NullCache.reset(self, key: Literal['size_limit', 'cull_limit', 'compress'], value: Any = ..., update: bool = True) -> int
 
NullCache.reset(self, key: Literal['eviction_policy'], value: Any = ..., update: bool = True) -> Literal['least-recently-stored', 'none']
 
NullCache.reset(self, key: Literal['compress_all'], value: Any = ..., update: bool = True) -> bool
 
NullCache.reset(self, key: str, value: Any = ..., update: bool = True) -> int | str
```


(checked as [Cache](Cache.md#diskcache_oxide.Cache) checks it) and return it.
