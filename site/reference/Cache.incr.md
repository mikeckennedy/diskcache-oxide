# Cache.incr()

Add `delta` to the number stored under `key`, atomically, and return the result.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L859-L891)

``` python
Cache.incr(
    key,
    delta=...,
    default=...,
    *,
    retry=False,
)
```

Atomic across threads and processes, so concurrent increments are never lost. The entry keeps its existing expiry.

## Parameters

`key: Key`  
The key.

`delta: float = …`  
The amount to add (default 1). An int or a finite float.

`default: Optional[float] = …`  
The starting value for a missing or expired key (default 0), an int or a finite float. Pass None to raise `KeyError` instead.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole `timeout`, a `durable=True` handle included. Only [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) is retried.

## Returns

`int | float`  
The new value. With `durable=True`, `default + delta` if the call failed, whatever was

stored, so a rate limiter fails open. Don't use that number as an id: two callers can

get the same one.

## Raises

`KeyError`  
The key is missing and `default` is None, or with `durable=True`, the call failed and `default` is None.

`TypeError`  
The stored value isn't a number.

`ValueError`  
`delta` or `default` is an infinity or a NaN. Nothing is read or written.

`Timeout`  
Another process held the write lock for longer than `timeout`.

## Examples

``` python
cache.incr('page_views')                       # 1 on a missing key, then 2, 3, ...
cache.add('rate:203.0.113.7:1731', 0, expire=120)   # a windowed counter: create it with an expiry,
allowed = cache.incr('rate:203.0.113.7:1731') <= 100  # then count; incr keeps the expiry
```
