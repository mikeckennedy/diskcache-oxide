## Cache.read()


Open the `bytes` value stored for `key` as a binary stream.


Usage

``` python
Cache.read(
    key,
    *,
    retry=False,
)
```


The same as `get(key, read=True)`, except that a missing or expired key raises `KeyError`. The reader takes the value in pieces, so a value of any size costs about a megabyte of memory to read. It works for every `bytes` value, however it was stored: with [set()](Cache.set.md#diskcache_oxide.Cache.set), with `set(read=True)`, large or small.

The reader keeps reading the value that was stored when it was opened, even if the key is overwritten, deleted or evicted meanwhile. It holds one file descriptor until it is closed (none for a value small enough to live in the database), and stays usable after the cache itself is closed. Use it in a `with` block.


## Parameters


`key: Key`  
The key to open.

`retry: bool = ``False`  
On a [Timeout](Timeout.md#diskcache_oxide.Timeout), try again until the call gets through, each round with the whole [timeout](Cache.timeout.md#diskcache_oxide.Cache.timeout). Only [Timeout](Timeout.md#diskcache_oxide.Timeout) is retried.


## Returns


`ValueReader`  
A [ValueReader](ValueReader.md#diskcache_oxide.ValueReader).


## Raises


`KeyError`  
The key is missing or expired. With `durable=True`, also when the cache couldn't be read.

`TypeError`  
The value isn't `bytes` (a `str`, a number, a list and so on have no stream; read them with [get()](Cache.get.md#diskcache_oxide.Cache.get)).

`Timeout`  
Opening the value kept losing to concurrent overwrites until [timeout](Cache.timeout.md#diskcache_oxide.Cache.timeout), or a pending fork outlasted it.


## Examples

``` python
with cache.read('export:2026-12') as reader:
    for chunk in reader:                 # 1 MiB pieces
        response.write(chunk)

with cache.read('video:intro') as reader:
    reader.seek(1_000_000)
    part = reader.read(65536)
```
