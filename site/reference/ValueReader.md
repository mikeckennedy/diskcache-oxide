## ValueReader


An open, read-only binary stream over one stored `bytes` value.


Usage

``` python
ValueReader()
```


Returned by `cache.read(key)` and `cache.get(key, read=True)`; it can't be constructed. It behaves like a file opened with `open(path, 'rb')`: `read(n)` returns exactly `n` bytes unless the value ends first, and it can seek. Two things differ from a file. Iterating it yields 1 MiB chunks, not lines, since a value is bytes of any kind. And it has no `name` or `fileno()`: the file it reads belongs to the cache.

A value that was stored compressed is read forwards only: the bytes are the value's own, as always, but [seekable()](ValueReader.seekable.md#diskcache_oxide.ValueReader.seekable) is False and [seek()](ValueReader.seek.md#diskcache_oxide.ValueReader.seek) raises `io.UnsupportedOperation`. Its checksum is checked when the last byte is read. If the file turns out to be damaged before then, that read raises [CorruptValueError](CorruptValueError.md#diskcache_oxide.CorruptValueError), the bytes already returned can't be trusted, and the value is deleted unless the cache was opened with `on_decode_error='raise'` (the default).

It reads the version of the value that was stored when it was opened, whatever happens to the key afterwards, and holds one file descriptor until it is closed (none for a value small enough to live in the database). It stays usable after the cache is closed. Several threads may share one reader: each [read](Cache.read.md#diskcache_oxide.Cache.read) takes the next piece for itself. A reader opened before `fork()` can't be used in the child (`RuntimeError`); open the key again there.


## Examples

``` python
with cache.read('export:2026-12') as reader:
    header = reader.read(4096)
    for chunk in reader:
        out.write(chunk)
```
