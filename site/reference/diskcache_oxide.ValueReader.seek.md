# ValueReader.seek()

Move to `offset` from the start (`whence=0`), the current position (1) or the end (2), and return the new position.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L237-L244)

``` python
ValueReader.seek(
    offset,
    whence=0,
    /,
)
```

## Raises

`ValueError`  
The position would be negative, or `whence` isn't 0, 1 or 2.

`io.UnsupportedOperation`  
The value was stored compressed.
