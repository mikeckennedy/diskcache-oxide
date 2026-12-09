## Cache.compress


The zstd level a value stored from a source is compressed at, 0 for none, as this handle


`Cache.compress: int`


last saw it stored (at open or its own [reset](Cache.reset.md#diskcache_oxide.Cache.reset)). Writes choose by this copy, so another process's change applies here once this handle reads the setting with `reset('compress')` or the cache is opened again.
