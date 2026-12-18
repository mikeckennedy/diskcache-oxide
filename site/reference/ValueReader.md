# ValueReader

An open, read-only binary stream over one stored `bytes` value.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L190-L273)

``` python
ValueReader()
```

Returned by `cache.read(key)` and `cache.get(key, read=True)`; it can't be constructed. It behaves like a file opened with `open(path, 'rb')`: `read(n)` returns exactly `n` bytes unless the value ends first, and it can seek. Two things differ from a file. Iterating it yields 1 MiB chunks, not lines, since a value is bytes of any kind. And it has no `name` or `fileno()`: the file it reads belongs to the cache.

A value that was stored compressed is read forwards only: the bytes are the value's own, as always, but [seekable()](../reference/diskcache_oxide.ValueReader.seekable.md) is False and [seek()](../reference/diskcache_oxide.ValueReader.seek.md) raises `io.UnsupportedOperation`. Its checksum is checked when the last byte is read. If the file turns out to be damaged before then, that read raises [CorruptValueError](../reference/CorruptValueError.md#diskcache_oxide.CorruptValueError), the bytes already returned can't be trusted, and the value is deleted unless the cache was opened with `on_decode_error='raise'` (the default).

It reads the version of the value that was stored when it was opened, whatever happens to the key afterwards, and holds one file descriptor until it is closed (none for a value small enough to live in the database). It stays usable after the cache is closed. Several threads may share one reader: each `read` takes the next piece for itself. A reader opened before `fork()` can't be used in the child (`RuntimeError`); open the key again there.

## Examples

``` python
with cache.read('export:2026-12') as reader:
    header = reader.read(4096)
    for chunk in reader:
        out.write(chunk)
```

## Attributes

| Name | Description |
|----|----|
| [closed](diskcache_oxide.ValueReader.closed.md) | Whether `close()` has been called. |

## Functions

| Name | Description |
|----|----|
| [\_\_enter\_\_()](diskcache_oxide.ValueReader.__enter__.md) | The reader itself, so `with cache.read(key) as reader:` closes it at the end of the block. |
| [\_\_exit\_\_()](diskcache_oxide.ValueReader.__exit__.md) | Closes the reader. |
| [\_\_iter\_\_()](diskcache_oxide.ValueReader.__iter__.md) | The reader itself: iterating it yields chunks of up to 1 MiB, not lines. |
| [\_\_len\_\_()](diskcache_oxide.ValueReader.__len__.md) | The value's length in bytes. |
| [\_\_next\_\_()](diskcache_oxide.ValueReader.__next__.md) | The next chunk, up to 1 MiB. |
| [close()](diskcache_oxide.ValueReader.close.md) | Close the reader and release its file descriptor. Closing twice is fine. |
| [read()](diskcache_oxide.ValueReader.read.md) | Return the next `size` bytes, or everything left if `size` is None or negative. |
| [read1()](diskcache_oxide.ValueReader.read1.md) | The same as `read()`. |
| [readable()](diskcache_oxide.ValueReader.readable.md) | True. |
| [readall()](diskcache_oxide.ValueReader.readall.md) | Return everything left. |
| [readinto()](diskcache_oxide.ValueReader.readinto.md) | Read into a writable buffer (a `bytearray`, a `memoryview`) and return how many bytes were read: the buffer's length, or fewer at the end of the value. |
| [seek()](diskcache_oxide.ValueReader.seek.md) | Move to `offset` from the start (`whence=0`), the current position (1) or the end (2), and return the new position. |
| [seekable()](diskcache_oxide.ValueReader.seekable.md) | Whether [seek()](../reference/diskcache_oxide.ValueReader.seek.md) works: True, or False for a value that was stored compressed. |
| [tell()](diskcache_oxide.ValueReader.tell.md) | The current position, in bytes from the start. |
| [writable()](diskcache_oxide.ValueReader.writable.md) | False. |
