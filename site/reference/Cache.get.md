# Cache.get()

Return the value stored for `key`, or `default` if it's missing or expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L466-L514)

``` python
Cache.get(
    key,
    default=None,
    *,
    read=False,
    expire_time=False,
    tag=False,
    retry=False,
)
```

Reads never write, so any number of threads and processes can read at once.

## Parameters

`key: Key`  
The key to look up.

`default: Any = None`  
Returned when the key is missing or expired.

`read: bool = False`  
Return a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) over the value instead of the value: an open binary stream that reads it in pieces, so a large value is never in memory at once. Only a `bytes` value can be read this way. See `read()`, which is the same with a `KeyError` on a miss and a precise return type.

`expire_time: bool = False`  
Also return the entry's expiry time.

`tag: bool = False`  
Also return the entry's tag.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Returns

`Any | tuple[Any, Optional[float]] | tuple[Any, Key] | tuple[Any, Optional[float], Key]`  
The value, or `default`. With `read=True`, a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) in the value's place (still

`default` on a miss). With `expire_time=True`, a `(value, expire_time)` tuple, where

`expire_time` is a Unix timestamp, or None for an entry that never expires (or a miss).

With `tag=True`, `(value, tag)`, the tag None when untagged (or a miss); with both,

`(value, expire_time, tag)`.

## Raises

`UnsafeValueError`  
The value was stored with pickle and this cache has `pickle=False`.

`CorruptValueError`  
The stored bytes can't be decoded.

`TypeError`  
`read=True` and the value isn't `bytes`.

`Timeout`  
Reading a large value kept losing to concurrent overwrites until `timeout`, or a pending fork outlasted it. `durable=True` returns `default` instead.

## Examples

``` python
user = cache.get('user:42')                     # None on a miss
user = cache.get('user:42', default={})         # {} on a miss
value, expires_at = cache.get('user:42', expire_time=True)
value, tag = cache.get('user:42', tag=True)
```
