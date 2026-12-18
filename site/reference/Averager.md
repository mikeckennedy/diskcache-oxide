# Averager

A running average stored under `key`: `add(value)`, `get()`, `pop()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L101-L130)

``` python
Averager(
    cache,
    key,
    expire=None,
    tag=None,
)
```

The total and count are updated together in one transaction, so every thread and process adding to it agrees. `None` while nothing has been added.

## Methods

| Name | Description |
|----|----|
| [add()](#diskcache_oxide.Averager.add) | Add `value` to the average. |
| [get()](#diskcache_oxide.Averager.get) | The current average, or None if nothing has been added. |
| [pop()](#diskcache_oxide.Averager.pop) | The current average, removing it. |

### add()

Add `value` to the average.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L116-L120)

``` python
add(value)
```

### get()

The current average, or None if nothing has been added.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L122-L125)

``` python
get()
```

### pop()

The current average, removing it.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/recipes.py#L127-L130)

``` python
pop()
```
