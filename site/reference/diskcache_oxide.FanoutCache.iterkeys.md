# FanoutCache.iterkeys()

Iterate over keys in sorted order, optionally only those starting with `prefix`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1998-L2017)

``` python
FanoutCache.iterkeys(
    *,
    prefix,
    reverse=False,
)
```

The same order [Cache.iterkeys](../reference/diskcache_oxide.Cache.iterkeys.md) gives for the same keys (code-point order, like `sorted()`): a merge of every shard's sorted keys. Each shard keeps a small page of keys buffered, so the first `next()` reads every shard once, and later ones read a shard only when its page runs out. No connection or lock is held between `next()` calls. As on [Cache](../reference/Cache.md#diskcache_oxide.Cache), it isn't a snapshot: a key stored or deleted while it runs may or may not be yielded, but none is yielded twice and the order holds. Expired entries are skipped, as on [Cache](../reference/Cache.md#diskcache_oxide.Cache). `next()` raises `ValueError` while another thread is inside it.

## Parameters

`prefix: str`  
Only yield keys that start with this string.

`reverse: bool = False`  
Yield keys in descending order.

## Raises

`Timeout`  
A shard stayed locked, or a fork stayed pending, for longer than `timeout` during one `next()` (which shares that one budget across the shards it reads).
