# StreamingCacheLike

A [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) that stores a value from a source and reads it back as a stream, which [Cache](../reference/Cache.md#diskcache_oxide.Cache), [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) all do.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L393-L447)

``` python
StreamingCacheLike()
```

`set(key, source, read=True)` reads a binary file object or an iterable of `bytes` chunks to its end and stores it without holding it in memory, compressed with zstd if it shrinks; `read(key)` returns a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) over a stored `bytes` value. On a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) the write checks its source and stores nothing, and `read` always raises `KeyError`. Kept apart from [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) so a cache of your own that conforms to [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike) doesn't have to grow these.

## Examples

``` python
from diskcache_oxide import StreamingCacheLike

def export(cache: StreamingCacheLike, key: str, path: str) -> None:
    with open(path, 'rb') as source:
        cache.set(key, source, read=True, expire=3600)

def send(cache: StreamingCacheLike, key: str, out) -> None:
    with cache.read(key) as reader:
        for chunk in reader:
            out.write(chunk)
```

## Methods

| Name | Description |
|----|----|
| [add()](#diskcache_oxide.StreamingCacheLike.add) | Store `value` only if `key` is missing or expired; with `read=True`, read it from a source. |
| [read()](#diskcache_oxide.StreamingCacheLike.read) | A reader over the `bytes` value of `key`; `KeyError` if it's missing or expired. |
| [set()](#diskcache_oxide.StreamingCacheLike.set) | Store `value` under `key`; with `read=True`, read it from a source. `compress` is the zstd level for the value's file (see [Cache.set](../reference/diskcache_oxide.Cache.set.md)). |

### add()

Store `value` only if `key` is missing or expired; with `read=True`, read it from a source.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L433-L444)

``` python
add(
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

### read()

A reader over the `bytes` value of `key`; `KeyError` if it's missing or expired.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L446-L447)

``` python
read(
    key,
    *,
    retry=False,
)
```

### set()

Store `value` under `key`; with `read=True`, read it from a source. `compress` is the zstd level for the value's file (see [Cache.set](../reference/diskcache_oxide.Cache.set.md)).

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/protocol.py#L419-L431)

``` python
set(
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
