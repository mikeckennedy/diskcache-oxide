# Caches

A registry of named caches under one base directory.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/caches.py#L154-L628)

``` python
Caches(
    base_dir,
    *,
    on_open_error=None,
    retry_open_after=10.0,
    _monotonic=time.monotonic,
    **defaults,
)
```

`Caches[Literal['general', 'show_pages']]` makes a misspelled name a type error.

## Parameters

`base_dir: str | os.PathLike[str]`  
Where the caches live: each one in `base_dir/<name>` unless `register` says otherwise. Created when the first cache opens.

`on_open_error: Optional[Callable[[str, Exception], object]] = None`  
Called as `on_open_error(name, exc)` when a cache can't open (default: log at ERROR on the `diskcache_oxide` logger, or at WARNING with no traceback for a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout)). Whatever it raises is logged.

`retry_open_after: float = 10.0`  
Seconds before a cache that failed to open is tried again (default 10). Lookups in between get a [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) without trying. A [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout) means busy rather than broken, so that's tried again after at most 1 s.

`**defaults: Any`  
[Cache](../reference/Cache.md#diskcache_oxide.Cache) settings for every cache, such as `timeout=1.0`, `durable=True` or `on_decode_error='miss'`. `register` can override them. A callable `on_decode_error` here is called as `(name, key, exc)`, so one reporter can tell the caches apart.

## Examples

``` python
from diskcache_oxide import Caches

caches = Caches('/var/lib/my-app/cache', durable=True, timeout=1.0)
caches.register('general')
caches.register('pages', size_limit=2 * 2**30)
caches.register('rate_limits', shards=8)

caches['general'].set('greeting', 'hello')
caches.fanout('rate_limits').incr('ip:203.0.113.7')
caches.stats()['pages'].count
```

## Functions

| Name | Description |
|----|----|
| [\_\_contains\_\_()](diskcache_oxide.Caches.__contains__.md) | Whether `name` is registered. |
| [\_\_enter\_\_()](diskcache_oxide.Caches.__enter__.md) | Return the registry, for `with Caches(...) as caches:`. |
| [\_\_exit\_\_()](diskcache_oxide.Caches.__exit__.md) | Close every opened cache, as [close_all()](../reference/diskcache_oxide.Caches.close_all.md) does. |
| [\_\_getitem\_\_()](diskcache_oxide.Caches.__getitem__.md) | The named plain cache: opened on first use, then the same object every time. |
| [\_\_iter\_\_()](diskcache_oxide.Caches.__iter__.md) | The registered names, in registration order. |
| [\_\_len\_\_()](diskcache_oxide.Caches.__len__.md) | How many caches are registered. |
| [\_\_repr\_\_()](diskcache_oxide.Caches.__repr__.md) | Shows the base directory and the registered names. |
| [clear()](diskcache_oxide.Caches.clear.md) | Clear the real cache, even while it's disabled. Returns how many entries were removed. |
| [close_all()](diskcache_oxide.Caches.close_all.md) | Close every opened cache and forget it; a later lookup opens it again. |
| [directory()](diskcache_oxide.Caches.directory.md) | The directory the named cache is registered at. After a format change the cache itself is in that directory's `diskcache-oxide-format-N` subdirectory; its handle's `directory` says where. |
| [disable()](diskcache_oxide.Caches.disable.md) | Later lookups of these caches return `NullCache(invalidate=real)`. |
| [enable()](diskcache_oxide.Caches.enable.md) | Later lookups of these caches return the real cache again. |
| [enabled()](diskcache_oxide.Caches.enabled.md) | Whether lookups of this cache return the real one (it may still fail to open). |
| [expire_all()](diskcache_oxide.Caches.expire_all.md) | Remove expired entries from every cache. Returns how many each removed, or None for a cache that couldn't be opened or expired (logged; the rest still run). |
| [fanout()](diskcache_oxide.Caches.fanout.md) | The named sharded cache (one registered with `shards=`), looked up as `caches[name]` is. |
| [get()](diskcache_oxide.Caches.get.md) | The named plain cache as `caches[name]` returns it, or `default` if no cache by that name is registered. One call instead of `name in caches` and then `caches[name]`. |
| [register()](diskcache_oxide.Caches.register.md) | Register a cache. Nothing opens until its first lookup. |
| [remove_old_formats()](diskcache_oxide.Caches.remove_old_formats.md) | Run `remove_old_formats()` on every registered cache, opening each one, even while it's disabled. Returns what each removed, or None for a cache that couldn't be opened or cleaned (logged; the rest still run). |
| [stats()](diskcache_oxide.Caches.stats.md) | Count and volume for every registered cache, opening each one. Never raises for a cache that can't be read: its `error` says why. |
