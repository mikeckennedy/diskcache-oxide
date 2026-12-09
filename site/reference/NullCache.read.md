## NullCache.read()


Always raises `KeyError`, as every entry has already expired.


Usage

``` python
NullCache.read(
    key,
    *,
    retry=False,
)
```
