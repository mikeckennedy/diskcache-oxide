# Cache.add()

Store `value` only if `key` is missing or expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L700-L746)

``` python
Cache.add(
    key,
    value,
    expire=None,
    *,
    read=False,
    tag=None,
    retry=False,
    compress=None,
)
```

Atomic across threads and processes: when several callers race to add one key, exactly one succeeds. That makes it a simple way to claim a job or take a lock.

## Parameters

`key: Key`  
The key.

`value: Any`  
The value, as for `set()`.

`expire: Optional[float] = None`  
Seconds until the entry expires, or None for never.

`read: bool = False`  
Read the value from a source, as for `set()`. The source is read to its end before the key is checked, so a caller that loses the race has still consumed it.

`tag: Key = None`  
The entry's tag, as for `set()`. A live entry keeps its own.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

`compress: Optional[int | bool] = None`  
The zstd level for this value's file, as for `set()`.

## Returns

`bool`  
True if the value was stored, False if the key already held a live value. A value of

64 KiB or more (not read from a source) is checked first without waiting, so on a live

key that's False at once, with no file written, even while another thread or process

holds the write lock (D-069). With `durable=True`, also False if the write failed, so a

claim fails closed. A [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) returns True, so use a non-durable handle for claims

and locks.

## Raises

`TypeError`  
The value can't be stored exactly without pickle, or `expire` is a `bool`.

`UnicodeEncodeError`  
The value is a `str` with a lone surrogate, or holds one and the cache has no pickle.

`Timeout`  
Another process held the write lock for longer than `timeout`.

## Examples

``` python
if cache.add('job:hourly-cleanup', os.getpid(), expire=55 * 60):
    remove_stale_sessions()   # only the worker whose add() returned True gets here
```
