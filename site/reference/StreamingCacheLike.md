## StreamingCacheLike


A [CacheLike](CacheLike.md#diskcache_oxide.CacheLike) that stores a value from a source and reads it back as a stream, which [Cache](Cache.md#diskcache_oxide.Cache),


Usage

``` python
StreamingCacheLike()
```


[FanoutCache](FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](NullCache.md#diskcache_oxide.NullCache) all do.

`set(key, source, read=True)` reads a binary file object or an iterable of `bytes` chunks to its end and stores it without holding it in memory, compressed with zstd if it shrinks; `read(key)` returns a [ValueReader](ValueReader.md#diskcache_oxide.ValueReader) over a stored `bytes` value. On a [NullCache](NullCache.md#diskcache_oxide.NullCache) the write checks its source and stores nothing, and [read](Cache.read.md#diskcache_oxide.Cache.read) always raises `KeyError`. Kept apart from [CacheLike](CacheLike.md#diskcache_oxide.CacheLike) so a cache of your own that conforms to [CacheLike](CacheLike.md#diskcache_oxide.CacheLike) doesn't have to grow these.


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
| [add()](#add) | Store `value` only if `key` is missing or expired; with `read=True`, read it from a source. |
| [read()](#read) | A reader over the `bytes` value of `key`; `KeyError` if it's missing or expired. |
| [set()](#set) | Store `value` under `key`; with `read=True`, read it from a source. [compress](Cache.compress.md#diskcache_oxide.Cache.compress) is the |

------------------------------------------------------------------------


#### add()


Store `value` only if `key` is missing or expired; with `read=True`, read it from a source.


Usage

``` python
add(
    key,
    value,
    expire=None,
    *,
    read=False,
    tag=None,
    retry=False,
    compress=None
)
```


------------------------------------------------------------------------


#### read()


A reader over the `bytes` value of `key`; `KeyError` if it's missing or expired.


Usage

``` python
read(key, *, retry=False)
```


------------------------------------------------------------------------


#### set()


Store `value` under `key`; with `read=True`, read it from a source. [compress](Cache.compress.md#diskcache_oxide.Cache.compress) is the


Usage

``` python
set(
    key,
    value,
    expire=None,
    *,
    read=False,
    tag=None,
    retry=False,
    compress=None
)
```


zstd level for the value's file (see [Cache.set](Cache.set.md#diskcache_oxide.Cache.set)).
