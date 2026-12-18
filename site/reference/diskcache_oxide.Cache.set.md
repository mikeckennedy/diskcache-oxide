# Cache.set()

Store `value` under `key`, replacing any existing value.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L632-L699)

``` python
Cache.set(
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

Values of 64 KiB or more (after encoding) are stored in their own file. A value stored from a source (`read=True`) is compressed there with zstd if it shrinks (see `compress`).

## Parameters

`key: Key`  
The key.

`value: Any`  
The value: `str`, `bytes`, numbers, `Decimal`, `bool`, `None`, and lists, tuples, dicts, sets, frozensets, datetimes and dates of those, or anything picklable with `pickle=True`.

`expire: Optional[float] = None`  
Seconds until the entry expires, or None for never. With `read=True` it counts from when the source has been read to its end and the value is stored.

`read: bool = False`  
Treat `value` as a source to read the value from: a binary file object (anything with `read()` or [readinto()](../reference/diskcache_oxide.ValueReader.readinto.md)) or an iterable of `bytes` chunks. It is read once, to its end, in 1 MiB pieces, and stored as a `bytes` value without ever being whole in memory. `bytes` (or a `bytearray` or `memoryview`) is stored as itself. Nothing in the cache is locked while the source is read, however slow it is.

`tag: Key = None`  
A label for the entry, which `evict(tag)` removes by: any value a key can be, compared by exact type, so `1`, `1.0` and `True` are three tags. None for none. An overwrite replaces the old tag, so an overwrite without one leaves the entry untagged.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

`compress: Optional[int | bool] = None`  
The zstd level for this value's file, over the cache's settings: 1 to 9, `True` for the cache's `compress` level (3 if the cache's is 0), `False` or 0 for none. None (the default) follows the cache: a value from a source is compressed at the cache's `compress` level, and any other value only if the cache's `compress_all` is on. It applies to a value that goes to a file (64 KiB or more once encoded), whatever its type; a number or a smaller value is stored as it always is.

## Returns

`bool`  
True. With `durable=True`, False if the write failed and was dropped: whatever was

stored under `key` stays, and can be served stale.

## Raises

`TypeError`  
The value can't be stored exactly without pickle, `expire` is a `bool`, or `tag` isn't a valid key type. With `read=True`: the source is a `str`, a text-mode file, or yields something that isn't bytes; nothing is stored, and whatever was under `key` stays. Or `compress` isn't an `int`, a `bool` or None.

`ValueError`  
`compress` is outside 0 to 9.

`RuntimeError`  
`read=True` inside this thread's `transact()` block on this cache: a source is never read while the write lock is held.

`UnicodeEncodeError`  
The value is a `str` with a lone surrogate, or holds one and the cache has no pickle.

`Timeout`  
Another process held the write lock for longer than `timeout`. With `read=True` the source has already been read by then, so the call can't simply be made again with the same file object; pass `retry=True` to have the store retried.

An exception the source itself raises passes through, with nothing stored.

## Examples

``` python
cache.set('episodes:popular', episodes, expire=300)   # expires in 5 minutes
with open('export.csv', 'rb') as f:
    cache.set('export:2026-12', f, read=True)         # streamed from the file
cache.set('user:42:profile', profile, tag='user:42')  # evict('user:42') removes it
cache.set('config', {'retries': 3})                   # never expires
```
