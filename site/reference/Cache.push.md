# Cache.push()

Push `value` onto a queue and return its key, as diskcache's `push`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1222-L1264)

``` python
Cache.push(
    value,
    prefix=None,
    side="back",
    expire=None,
    *,
    tag=None,
    retry=False,
)
```

With `prefix=None` the queue's keys are ints, numbered from 500,000,000,000,000; with a prefix, `str` keys `'{prefix}-'` and 15 digits. `side='back'` takes the next number up, `'front'` the next down. Only keys of exactly that shape belong to the queue: a float, an ordinary key that shares the prefix, or a nested prefix's items are ignored (D-054), so use a prefix no other key starts with. The number is found and the item stored in one write transaction, so concurrent pushes in any process never collide, and a push never overwrites a key.

## Parameters

`value: Any`  
The value, as for `set()`. One of 64 KiB or more is compressed in its file if the cache's `compress_all` is on, as by a `set()` that names no `compress`.

`prefix: None = None`  
The queue's name, or None for the int queue.

`side: bool = "back"`  
`'back'` (the default) or `'front'`.

`expire: Optional[float] = None`  
Seconds until the item expires, or None for never.

`tag: Key = None`  
The item's tag, as for `set()`.

`retry: bool = False`  
As for `set()`.

## Returns

`Optional[int] | Optional[str] | Optional[int | str]`  
The item's key. With `durable=True`, None if the write failed (nothing was stored).

## Raises

`OverflowError`  
The queue's numbers are used up on that side (D-057).

`ValueError`  
`side` isn't `'front'` or `'back'`.

`TypeError`  
`prefix` isn't a `str` or None, or as for `set()`.

## Examples

``` python
jobs = Cache('/var/lib/my-app/state/jobs', timeout=3.0, eviction_policy='none')
jobs.push({'episode': 512}, prefix='transcode')   # 'transcode-500000000000000'
```
