# Large values

Most cached values are small: a rendered fragment, a row, an API response of a few kilobytes. Then one day the thing worth caching is a 400 MB export, a video thumbnail sheet, or a response you're proxying from a slow upstream. `cache.set(key, data)` still works, but look at what it asks for: the whole value in memory as one `bytes` object before the call, and the whole value in memory again when someone calls [get](../reference/Cache.get.md#diskcache_oxide.Cache.get). For a value that started life as a file or a download, that's memory you never needed to spend.

This page is about the other way in and out: hand the cache a *source* and it stores the value as it arrives, ask for a *reader* and take the value back a piece at a time. Along the way the cache compresses what compresses, so a cache of text holds several times more.


# Storing from a source

Pass `read=True` and the value is something to read from, not the value itself:

``` python
from diskcache_oxide import Cache

cache = Cache('/var/cache/my-app/exports')

with open('/tmp/report-2026-12.csv', 'rb') as file:
    cache.set('report:2026-12', file, read=True, expire=86_400)
```

A source is either of two things:

- **A binary file object**: anything with [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) (or only [readinto()](../reference/ValueReader.readinto.md#diskcache_oxide.ValueReader.readinto)), so an open file, a `BytesIO`, an HTTP response body, a `tarfile` member.
- **An iterable of bytes-like chunks**: a generator, `response.iter_bytes()`, a list of `bytes`.

``` python
import httpx

with httpx.stream('GET', url) as response:
    cache.set(('upstream', url), response.iter_bytes(), read=True, expire=300)
```

The cache reads the source once, to its end, in pieces of 1 MiB, and writes each piece to disk as it comes. On an Apple M5 Max, storing a 1 GiB file this way grows the process by about 6 MiB, where `set(key, file.read())` needs the full gigabyte first. `add(key, source, read=True)` works the same way and stores only if the key is missing.

A few things follow from "the cache reads it", and they're worth knowing before the first slow upload:

- **Nothing is held while the source is read.** No lock, no database connection. A source that takes a minute to arrive holds up no other writer, not even one writing the same key. The value is committed in one short step after the source ends, and the last commit wins.
- **[expire](../reference/Cache.expire.md#diskcache_oxide.Cache.expire) counts from the commit**, not from the call. A download that takes 40 seconds with `expire=60` is live for 60 seconds once it's stored, not 20.
- **A source that fails leaves nothing.** If it raises part way, its exception passes through, the partial file is removed, and whatever the key held before is still there. The same goes for a source that yields something that isn't bytes: a `str` (a file opened in text mode is the usual culprit) raises `TypeError`.
- **Not inside [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact).** A source is your code, and it could take any amount of time, so `read=True` inside this thread's transaction on the same cache raises `RuntimeError` before the source is touched. Store the value first, then open the transaction.
- **`bytes` is still `bytes`.** `set(key, b'...', read=True)` stores the bytes as the value, as diskcache does. A `str` raises `TypeError`.
- **A short source is an ordinary value.** One that ends before 64 KiB is stored in the database like any small `bytes`, with no file.


# Reading in pieces

`read(key)` returns a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader), a read-only binary stream over the value:

``` python
with cache.read('report:2026-12') as reader:
    print(len(reader))            # the value's length in bytes
    header = reader.read(4_096)   # exactly 4,096 bytes, unless the value ends first
    for chunk in reader:          # then the rest, 1 MiB at a time
        response.write(chunk)
```

[read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) raises `KeyError` for a missing or expired key, as `cache[key]` does. `get(key, read=True)` is the forgiving form: it returns the reader, or the default on a miss.

``` python
reader = cache.get(('upstream', url), read=True)
if reader is None:
    ...  # fetch it
```

A reader has [read](../reference/Cache.read.md#diskcache_oxide.Cache.read), [read1](../reference/ValueReader.read1.md#diskcache_oxide.ValueReader.read1), [readall](../reference/ValueReader.readall.md#diskcache_oxide.ValueReader.readall), [readinto](../reference/ValueReader.readinto.md#diskcache_oxide.ValueReader.readinto), [seek](../reference/ValueReader.seek.md#diskcache_oxide.ValueReader.seek), [tell](../reference/ValueReader.tell.md#diskcache_oxide.ValueReader.tell), [seekable](../reference/ValueReader.seekable.md#diskcache_oxide.ValueReader.seekable), [close](../reference/Cache.close.md#diskcache_oxide.Cache.close) and `len()`, and works as a context manager. Iterating it yields chunks of 1 MiB, not lines. It works for every `bytes` value, large or small, however it was stored; asking for a reader over a `str`, a number or any other type raises `TypeError`, since there are no bytes to hand out.

Reading 1 GiB back through a reader takes about 5 MiB of memory on that same machine, at around 1.9 GB a second for a compressed value. And when you do want the whole thing, plain [get](../reference/Cache.get.md#diskcache_oxide.Cache.get) reads it straight into the `bytes` object it returns, so the value is in memory once, not twice.


## What a reader holds on to

- **The version it opened.** If the key is overwritten, deleted, evicted or cleared while you're reading, the reader carries on to the end of the value it opened. Nobody gets half of one version and half of the next.
- **One open file.** Each reader over a value in a file holds one file descriptor until it's closed, and it's the one thing that can stay open after `cache.close()`: a reader outlives its cache. Close readers when you're done, or use `with`. A process at its descriptor limit gets `OSError` (too many open files) from the next [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read), and works again once readers close.
- **Its own position, shared safely.** Several threads may read from one reader; each [read](../reference/Cache.read.md#diskcache_oxide.Cache.read) takes the next piece for itself. Usually you want one reader per thread.
- **Nothing across a fork.** In a forked child, a reader the parent opened raises `RuntimeError`. Open a new one in the child.

On Windows, a deleted value's file name stays in the directory until the last reader on it closes, so a cache directory can't be removed while a reader is open.


# Compression

A value stored from a source is compressed in its file with [zstd](https://facebook.github.io/zstd/), if it shrinks. Nothing about that shows in the API: every read hands back the bytes you stored. What you see is the disk. On that same M5 Max, 1 GiB of JSON lines took 220 MiB (4.7 times smaller) and still went in at about 550 MiB a second; source code shrank 19 times, CSV a little over 2.

Not everything shrinks. A JPEG, a video or a `.gz` is already compressed, and squeezing it again costs time for nothing. So the cache looks at the first MiB of each value: if that doesn't come out at least a fifth smaller, the whole value is stored as it is, at full speed. You don't have to sort your values into kinds.

The setting is [compress](../reference/Cache.compress.md#diskcache_oxide.Cache.compress), a zstd level from 1 to 9:

``` python
cache = Cache(directory)                  # 3, the default: streams compress
cache = Cache(directory, compress=6)      # smaller files, slower writes
cache = Cache(directory, compress=False)  # streams aren't compressed
```

Level 3 is zstd's own default and the right place to start. Higher levels write more slowly for a little less disk; reads cost the same at every level.

Values passed whole (`cache.set(key, value)`, [add](../reference/Cache.add.md#diskcache_oxide.Cache.add), [push](../reference/Cache.push.md#diskcache_oxide.Cache.push), and what [memoize](../reference/Cache.memoize.md#diskcache_oxide.Cache.memoize) stores) are **not** compressed by default, because compressing costs a plain write far more than storing the bytes does, and a cache shouldn't get slower in an upgrade. Turn it on for a cache where disk matters more:

``` python
cache = Cache(directory, compress_all=True)
```

With [compress_all](../reference/Cache.compress_all.md#diskcache_oxide.Cache.compress_all), every value that goes to a file is compressed by the same test: `bytes`, a `str`, or any serialized value of 64 KiB or more. Smaller values, and numbers, live in the database and are never compressed.

One call can decide for itself, either way:

``` python
cache.set('archive', big_bytes, compress=True)             # compress this one, at the cache's level
cache.set('archive', big_bytes, compress=9)                # at this level
cache.set('video', file, read=True, compress=False)        # store this stream as it is
```


## What compression changes

- **A reader over a compressed value reads forwards only.** `reader.seekable()` is `False` and [seek()](../reference/ValueReader.seek.md#diskcache_oxide.ValueReader.seek) raises `io.UnsupportedOperation`; [read](../reference/Cache.read.md#diskcache_oxide.Cache.read), [readinto](../reference/ValueReader.readinto.md#diskcache_oxide.ValueReader.readinto), iteration and [tell](../reference/ValueReader.tell.md#diskcache_oxide.ValueReader.tell) work as ever. If you need to seek within a value (ranged HTTP responses, say), store it with `compress=False`.
- **[volume()](../reference/Cache.volume.md#diskcache_oxide.Cache.volume) and [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit) count bytes on disk**, so a cache of compressible values holds more of them before it evicts.
- **Damage is caught.** Each compressed file carries a checksum. A file that doesn't inflate to the value its entry describes raises [CorruptValueError](../reference/CorruptValueError.md#diskcache_oxide.CorruptValueError), or is a miss under `on_decode_error='miss'`, like any value that can't be read; a reader that meets the damage part way raises there, since the bytes it already gave you can't be taken back.
- **The settings live in the cache.** [compress](../reference/Cache.compress.md#diskcache_oxide.Cache.compress) and [compress_all](../reference/Cache.compress_all.md#diskcache_oxide.Cache.compress_all) are stored with it, so a process that opens the cache follows them without passing them. Unlike [size_limit](../reference/Cache.size_limit.md#diskcache_oxide.Cache.size_limit), though, a running process doesn't notice a change: it writes by the copy it read when it first opened the cache. `cache.reset('compress', 6)` changes the stored setting and this process's copy; another process already running keeps its old copy until it restarts, opens the cache naming the setting, or calls `cache.reset('compress')` to read it again.


## Rolling out to workers on an older release

Compressed values are new in 0.6.10, in the same on-disk format as before: the upgrade keeps your cache warm, and old and new workers share it. But a worker on 0.5.8 or earlier can't read a compressed value. It raises [ForeignValueError](../reference/ForeignValueError.md#diskcache_oxide.ForeignValueError) for that key (a miss under `on_decode_error='miss'` or `durable=True`), leaves the entry alone, and still deletes, overwrites and evicts it correctly.

Nothing is compressed until you use something new, so the order takes care of itself: upgrade every worker to 0.6.10 first, and only then start storing with `read=True` or turn on [compress_all](../reference/Cache.compress_all.md#diskcache_oxide.Cache.compress_all). If new code has to ship while old workers are still running, have every new worker open the cache with `compress=False` until they're gone, and don't pass `compress=` on a call meanwhile (a call that asks for compression gets it, whatever the cache's setting). The setting is stored in the cache, so dropping the argument later leaves it off: turn compression back on by opening with `compress=3`, which each worker picks up as it restarts.


# With [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) and [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache)

[FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) has the same calls. A value streams to the key's own shard, and its reader comes from there. The two settings apply to every shard.

[NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) takes the same arguments so call sites don't change. `set(..., read=True)` checks that the source is a source and returns `True` without reading it; [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) raises `KeyError` and `get(key, read=True)` returns the default. If your code relies on the source being consumed (a response body that must be drained), drain it yourself when caching is off.


# Coming from diskcache

The names are diskcache's, so `set(key, file, read=True)`, `get(key, read=True)` and `read(key)` port as they are. The differences ([D-065 to D-068](divergences.md)):

- [read()](../reference/Cache.read.md#diskcache_oxide.Cache.read) always returns a [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) for a `bytes` value. diskcache returns a file only when the value happens to live in one, and the value itself otherwise, so code that calls `.read()` on the result breaks on the first short value.
- A [ValueReader](../reference/ValueReader.md#diskcache_oxide.ValueReader) has no `name` and no `fileno()`: it's a stream, not a path. Iterating yields 1 MiB chunks, not lines.
- A source can be an iterable of chunks, which diskcache refuses.
- [read](../reference/Cache.read.md#diskcache_oxide.Cache.read) is keyword-only, and `read=True` is refused inside [transact()](../reference/Cache.transact.md#diskcache_oxide.Cache.transact).
- Values are compressed unless you say otherwise, and a compressed value's reader doesn't seek.
