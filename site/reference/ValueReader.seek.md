## ValueReader.seek()


Move to `offset` from the start (`whence=0`), the current position (1) or the end (2),


Usage

``` python
ValueReader.seek(
    offset,
    whence=0,
)
```


and return the new position.


## Raises


`ValueError`  
The position would be negative, or `whence` isn't 0, 1 or 2.

`io.UnsupportedOperation`  
The value was stored compressed.
