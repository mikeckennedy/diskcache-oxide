# ValueReader.read()

Return the next `size` bytes, or everything left if `size` is None or negative.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L221-L229)

``` python
ValueReader.read(
    size=None,
    /,
)
```

Fewer than `size` bytes only at the end of the value; `b''` once it has ended.

## Raises

`ValueError`  
The reader is closed.

`CorruptValueError`  
A compressed value's file is damaged.
