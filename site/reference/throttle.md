# throttle()

A decorator allowing at most `count` calls every `seconds`, across every thread and process on the cache: a token bucket stored under `name` (the function's qualified name by default). A call with no token waits (`sleep_func`) until one is due.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L253-L298)

``` python
throttle(
    cache,
    count,
    seconds,
    name=None,
    expire=None,
    tag=None,
    time_func=time.time,
    sleep_func=time.sleep,
)
```
