"""Type stubs for the compiled `diskcache_oxide._core` extension (hand-written, checked by tests/unit/test_stubs.py)."""

import os
import warnings
from collections.abc import Callable, Iterable, Iterator
from types import TracebackType
from typing import Any, Literal, Optional, Self, final, overload

from diskcache_oxide._types import DurableStats, Key, MaintenanceStats, Memoizer

# PyO3 generates __all__ from everything the module adds, in the order it adds them.
__all__ = [  # noqa: RUF022 (PyO3's order, checked by test_stubs.py)
    '__version__',
    'BUNDLED_SQLITE_VERSION',
    '_DEBUG_BUILD',
    'Timeout',
    'TransactionBusy',
    'TransactionAborted',
    'UnsafeValueError',
    'CorruptValueError',
    'ForeignValueError',
    'CorruptKeyError',
    'sqlite_version',
    'sqlite_compile_options',
    '_encode',
    '_decode',
    '_sqlite_memory',
    '_gate_stats',
    '_set_maintenance_floor',
    '_set_io_delay_for_tests',
    '_wait_for_deletes',
    '_fail_next_maintenance_turns',
    '_set_default_maintenance_interval',
    '_maintenance_totals',
    '_open_fanout_keeping_stored',
    '_sqlite_error',
    '_held_stores',
    '_sqlite_mutex_status',
    'FormatMismatchError',
    'LayoutMismatchError',
    'ForkedInsideTransactionError',
    'ValueReader',
    'Cache',
    'FanoutCache',
    'Transaction',
    'TypeRegistry',
    'registry',
]

__version__: str
BUNDLED_SQLITE_VERSION: str
"""The SQLite version the bundled library was compiled from (the `SQLITE_VERSION` macro)."""
_DEBUG_BUILD: bool
"""True for an unoptimized (debug) build of the extension."""

class Timeout(TimeoutError):
    """A lock stayed held, or a fork stayed pending, for longer than the cache's timeout."""

class TransactionBusy(Timeout):
    """A thread holding one cache's transaction couldn't begin another's, because another thread holds its write
    lock. It fails at once rather than waiting, since the holder could be waiting on a lock this thread holds."""

class TransactionAborted(RuntimeError):
    """A held transaction didn't commit and can't: it was rolled back (after an error inside it, or by another thread
    or an earlier exit), so nothing written in it will be committed. Raised by a write inside a transaction SQLite
    already rolled back (a full disk, an I/O error), and by a `with` block's exit, with no exception passing, when the
    block didn't commit. A `RuntimeError`, so code that catches that keeps working."""

class UnsafeValueError(TypeError):
    """A pickle=False cache read a value that was stored with pickle."""

class CorruptValueError(ValueError):
    """A stored value couldn't be decoded: an unknown mode, or bytes that don't parse."""

class CorruptKeyError(CorruptValueError):
    """A stored key couldn't be read: its bytes aren't a key this build wrote (a damaged page or file). Raised by
    iteration, which never skips a key it can't read."""

class ForeignValueError(CorruptValueError):
    """A stored value this build can't read but another might: an unknown mode, tag or extension (a newer version wrote
    it), or a time zone missing from this host."""

class FormatMismatchError(RuntimeError):
    """A database or manifest in a format this version doesn't support, where opening the cache's
    versioned subdirectory can't help: inside that subdirectory itself, or (from 0.2.3 and earlier)
    any cache made by a newer release. A cache directory that merely holds another format opens in
    its `diskcache-oxide-format-N` subdirectory instead (see the upgrading recipe)."""

class LayoutMismatchError(FormatMismatchError, ValueError):
    """The directory's layout doesn't match how it was opened: a plain `Cache` on a `FanoutCache` root or shard, a
    `FanoutCache` on a plain `Cache`'s directory, a shard opened as another index or count than it records, or a
    `shards=` that differs from the stored count. Also a `ValueError`, which is what these raised before."""

class ForkedInsideTransactionError(RuntimeError):
    """This process can't use the cache: it's the child of a fork that happened while a connection to
    the cache was open, inside a `transact()` block or from a hook running inside a cache call. Every
    call on that cache raises this in the child, reads included, for the life of the process, on a
    `durable=True` handle too, and so does leaving the inherited `transact()` block. The parent is
    unaffected. Fork outside the transaction, or start the process with spawn or forkserver (D-020)."""

def sqlite_version() -> str:
    """The SQLite version reported at runtime by `sqlite3_libversion()`.

    Examples:
        ```python
        import diskcache_oxide
        diskcache_oxide.sqlite_version()   # '3.55.0', the bundled library, whatever the system has
        ```
    """

def sqlite_compile_options() -> list[str]:
    """The compile-time options of the linked SQLite (`PRAGMA compile_options`)."""

def _encode(
    value: object, serializer: str = 'msgpack', pickle: bool = False, types: Optional[TypeRegistry] = None
) -> tuple[int, bytes | int | float]:
    """Test hook: `_core._encode(value, serializer='msgpack', pickle=False, types=None) -> (mode, payload)`."""

def _gate_stats() -> dict[str, Any]:
    """Test hook: the fork gate's state and counters (pending, holders, parked, fork_timeouts, deferred)."""

def _set_maintenance_floor(seconds: float) -> None:
    """Test hook: lets `maintenance_interval` go below a second, so tests can watch maintenance run."""

def _set_io_delay_for_tests(call: str, seconds: float) -> None:
    """Test hook: every value-file call of kind `call` (create, rename, open, stat, touch, remove, close) sleeps
    `seconds` first, with the interpreter released."""

def _wait_for_deletes(seconds: float) -> bool:
    """Test hook: waits up to `seconds` for this process's queued value-file unlinks; whether the queue emptied."""

def _fail_next_maintenance_turns(turns: int) -> None:
    """Test hook: the next `turns` background maintenance turns in this process fail."""

def _set_default_maintenance_interval(seconds: float) -> None:
    """Test hook: the interval a cache opened with no `maintenance_interval` gets (0 for off)."""

def _maintenance_totals() -> tuple[int, int]:
    """Test hook: `(turns, rows removed)` by background maintenance in this process."""

def _open_fanout_keeping_stored(
    directory: str | os.PathLike[str],
    *,
    timeout: Optional[float] = None,
    shards: int,
    size_limit: Optional[int] = None,
    cull_limit: Optional[int] = None,
    eviction_policy: Optional[Literal['least-recently-stored', 'none']] = None,
    compress: Optional[int | bool] = None,
    compress_all: Optional[bool] = None,
    serializer: str = 'msgpack',
    pickle: bool = False,
    types: Optional[TypeRegistry] = None,
    clock: Optional[Callable[[], float]] = None,
    max_connections: Optional[int] = None,
    sqlite_cache_size: Optional[int] = None,
    wal_size_limit: Optional[int] = None,
    wal_checkpoint: Literal['manual', 'auto'] = 'manual',
    on_decode_error: Optional[Literal['raise', 'miss'] | Callable[[str, Exception], object]] = None,
    durable: bool = False,
    raise_on_mismatch: bool = False,
    maintenance_interval: Optional[float] = None,
) -> FanoutCache:
    """For the `Caches` registry: `FanoutCache(...)`, but `shards` is the count for a new root only.

    An existing root keeps its stored count, with no warning (the registry reports it); compare the
    result's `shards` with the one passed. With `raise_on_mismatch=True` another count raises
    `LayoutMismatchError` instead. A setting that fits `shards` but not the stored count
    raises `LayoutMismatchError` (plan 15).
    """

def _held_stores() -> int:
    """Test hook: how many stores in this process have a held transaction, on any thread."""

def _sqlite_mutex_status() -> Literal['installed', 'too_late', 'raced', 'init_failed', 'native', 'not_attempted']:
    """Test hook: whether SQLite runs on the extension's own mutex methods (live); 'native' on Windows."""

def _sqlite_error(code: int) -> BaseException:
    """Test hook: the exception a SQLite result code becomes, as a store call would raise it."""

def _sqlite_memory(reset: bool = False) -> tuple[int, int]:
    """Test hook: the bundled SQLite's (bytes in use, high-water mark), optionally resetting the mark."""

def _decode(
    mode: int, payload: bytes | float, allow_pickle: bool = False, types: Optional[TypeRegistry] = None
) -> object:
    """Test hook: `_core._decode(mode, payload, allow_pickle=False, types=None)`, with the payload a
    `bytes`, `int` or `float` standing for a BLOB, INTEGER or REAL column."""

@final
class ValueReader:
    """An open, read-only binary stream over one stored `bytes` value.

    Returned by `cache.read(key)` and `cache.get(key, read=True)`; it can't be constructed. It
    behaves like a file opened with `open(path, 'rb')`: `read(n)` returns exactly `n` bytes unless
    the value ends first, and it can seek. Two things differ from a file. Iterating it yields 1 MiB
    chunks, not lines, since a value is bytes of any kind. And it has no `name` or `fileno()`: the
    file it reads belongs to the cache.

    A value that was stored compressed is read forwards only: the bytes are the value's own, as
    always, but `seekable()` is False and `seek()` raises `io.UnsupportedOperation`. Its checksum
    is checked when the last byte is read. If the file turns out to be damaged before then, that
    read raises `CorruptValueError`, the bytes already returned can't be trusted, and the value is
    deleted unless the cache was opened with `on_decode_error='raise'` (the default).

    It reads the version of the value that was stored when it was opened, whatever happens to the
    key afterwards, and holds one file descriptor until it is closed (none for a value small
    enough to live in the database). It stays usable after the cache is closed. Several threads may
    share one reader: each `read` takes the next piece for itself. A reader opened before `fork()`
    can't be used in the child (`RuntimeError`); open the key again there.

    Examples:
        ```python
        with cache.read('export:2026-12') as reader:
            header = reader.read(4096)
            for chunk in reader:
                out.write(chunk)
        ```
    """

    def read(self, size: Optional[int] = None, /) -> bytes:
        """Return the next `size` bytes, or everything left if `size` is None or negative.

        Fewer than `size` bytes only at the end of the value; `b''` once it has ended.

        Raises:
            ValueError: The reader is closed.
            CorruptValueError: A compressed value's file is damaged.
        """
    def read1(self, size: Optional[int] = None, /) -> bytes:
        """The same as `read()`."""
    def readall(self) -> bytes:
        """Return everything left."""
    def readinto(self, buffer: Any, /) -> int:
        """Read into a writable buffer (a `bytearray`, a `memoryview`) and return how many bytes
        were read: the buffer's length, or fewer at the end of the value."""
    def seek(self, offset: int, whence: int = 0, /) -> int:
        """Move to `offset` from the start (`whence=0`), the current position (1) or the end (2),
        and return the new position.

        Raises:
            ValueError: The position would be negative, or `whence` isn't 0, 1 or 2.
            io.UnsupportedOperation: The value was stored compressed.
        """
    def tell(self) -> int:
        """The current position, in bytes from the start."""
    def seekable(self) -> bool:
        """Whether `seek()` works: True, or False for a value that was stored compressed."""
    def readable(self) -> bool:
        """True."""
    def writable(self) -> bool:
        """False."""
    @property
    def closed(self) -> bool:
        """Whether `close()` has been called."""
    def close(self) -> None:
        """Close the reader and release its file descriptor. Closing twice is fine."""
    def __len__(self) -> int:
        """The value's length in bytes."""
    def __enter__(self) -> Self:
        """The reader itself, so `with cache.read(key) as reader:` closes it at the end of the block."""
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
        /,
    ) -> None:
        """Closes the reader."""
    def __iter__(self) -> Self:
        """The reader itself: iterating it yields chunks of up to 1 MiB, not lines."""
    def __next__(self) -> bytes:
        """The next chunk, up to 1 MiB."""

@final
class Cache:
    """A disk cache backed by SQLite, shared safely across threads and processes.

    Every thread and process that opens the same directory shares one cache. The API follows
    `diskcache.Cache`; the deliberate differences are listed in the Divergences guide.

    Args:
        directory: The cache directory. It's created (owner-only, `0700`, on Unix; on Windows it inherits its parent's
            permissions) if it doesn't exist. If
            it holds a cache in another on-disk format (an older or newer release's), the cache
            opens in its subdirectory `diskcache-oxide-format-N` instead, N being this release's
            format, and logs a warning on the `diskcache_oxide` logger once per process. Once that
            subdirectory exists, every later open uses it. See the upgrading recipe.
        timeout: Seconds a call waits for a lock or a pending fork before raising `Timeout`
            (default 60). It has to exceed work in flight plus a fork: see the Concurrency and
            Forks guide.
        size_limit: The disk budget in bytes, database plus value files (default 1 GiB, minimum
            1 MiB). Stored in the cache, so it applies to every process.
        cull_limit: How many least-recently-stored entries a `set()` evicts when the cache is over
            `size_limit` (default 10).
        eviction_policy: `'least-recently-stored'` (a new cache's default) evicts the oldest stored
            entries when over `size_limit`; `'none'` never evicts for size, only removing expired
            entries, so the cache can grow past `size_limit`. Stored in the cache, so it applies to
            every process, and every write reads it afresh. None keeps the stored one.
            `'least-recently-used'` and `'least-frequently-used'` raise `ValueError` (D-022).
        compress: The zstd level, 1 to 9, at which a value stored from a source (`set(..., read=True)`)
            is compressed in its file: 3 for a new cache. `True` means 3; `False` or 0 stores such
            values as they are. Whatever the level, a value is stored as it is unless its first MiB
            shrinks to 4/5 of its size or less (a fifth smaller), and a value under 64 KiB lives
            in the database, uncompressed. Reads don't change: every value comes back as the bytes
            that were stored. Stored in the cache, so it applies to every process, each by the copy
            it last read: when it first opened the cache, when a handle opened naming a setting, or
            at a `reset('compress')`. None keeps the stored one.
        compress_all: Also compress every other value that goes to a file: one passed to `set()`,
            `add()` or `push()` (or stored by `memoize()`) that is 64 KiB or more once encoded,
            whatever its type, at the `compress` level and by the same test. Off for a new cache:
            compressing costs such a write far more time than storing the bytes as they are.
            Numbers and smaller values are never compressed. Stored in the cache, as `compress`
            is. None keeps the stored one.
        serializer: `'msgpack'` (the default) or `'json'`, for values that aren't plain `str` or
            `bytes`.
        pickle: Allow pickle for values the serializer can't represent exactly. Without it, such
            values raise `TypeError` (`UnicodeEncodeError` for a `str` with a lone surrogate nested
            inside a value) and pickled values are never read. A lone surrogate in a top-level `str`
            raises `UnicodeEncodeError` either way. Once the encoder has used a
            registration (`types`, or the global `registry`) for any part of a value, that value is
            never pickled: it is stored through the registration, or raises.
        types: A `TypeRegistry` consulted before the process-wide `diskcache_oxide.registry`, for a
            cache that needs its own encoding of a type. Register types at import time, in every
            process that opens the directory, since a row written through a registration can only
            be read where it is registered.
        clock: A function returning the current time in seconds, used instead of the native clock.
            Tests pass `clock=lambda: time.time()` to follow a patched `time.time`. A cache with its
            own clock gets no background maintenance in this process, which only knows the wall clock
            (see `maintenance_interval`).
        max_connections: The most SQLite connections this process opens for the directory, shared
            by every handle on it (default 8).
        sqlite_cache_size: SQLite's page cache per connection, in 4 KiB pages (default 256, 1 MiB).
        wal_size_limit: The write-ahead log is trimmed back to half this many bytes whenever it
            resets (default 64 MiB, minimum 1 MiB).
        wal_checkpoint: `'manual'` (the default) leaves checkpoints to `checkpoint()`, `close()` and
            background maintenance, which checkpoints a log grown past half of `wal_size_limit`.
            `'auto'` also checkpoints after writes once the log is over `wal_size_limit`.
        on_decode_error: What a read does with a stored value it can't decode. `'raise'` (the
            default, unless `durable=True`, where it's `'miss'`) raises. `'miss'` treats it as a miss, logs a warning
            on the `diskcache_oxide`
            logger, and deletes the row if no build could ever read it (a class removed since it
            was pickled, malformed bytes). A row another version or host might read
            (`ForeignValueError`) is left in place. A callable does the same as `'miss'`, but is
            called with `(key, exc)` instead of the warning, after the row is dealt with; whatever
            it raises is logged. `UnsafeValueError`, `Timeout`, `MemoryError` and other errors that
            aren't about the stored bytes raise, though under `durable=True` a `Timeout`, `OSError`
            or `RecursionError` from a pickle hook is a miss, with the row kept, and so is a
            `RecursionError` from a value too deep for this thread's stack. Covers `get`, `cache[key]` and `pop`, which
            decodes before it deletes, so it keeps a row it can't read. Under `'raise'`, `pop` still
            deletes a value no build could read, then raises.
        durable: Keep the cache from taking a request down, for an app whose every caller can fall
            back to its source of truth (default False). An outage on a single-key call (a `Timeout`,
            a full disk, an I/O error, a damaged database) doesn't raise: `get`, `pop` and `in` give
            the default or False, `set`, `add`, `touch` and `delete` give False, and `incr` and `decr`
            give `default + delta`. It's reported on the `diskcache_oxide` logger, at most once a
            minute per kind of failure. Bugs still raise (`TypeError`, `ValueError`,
            `UnsafeValueError`), as do `MemoryError` and `KeyboardInterrupt`, a `RecursionError` from
            encoding a value too deep for this thread's stack, the `RuntimeError` of a child that a fork
            left unable to use the cache, the constructor, admin
            calls (`len`, `volume`, `clear`, `expire`, `cull`, `checkpoint`, iteration) and anything
            inside a transaction held on this cache. This isn't durability in the database sense:
            this option can drop writes, and a dropped `set`, `delete`, `pop` or `incr` means stale
            data until the entry expires, or forever if it has no expiry. See "A cache that can't
            take a request down" in the Getting Started guide before you use it.
        maintenance_interval: How often, in seconds, background maintenance looks after this cache
            in this process (default None: every 5 minutes; 0 turns it off; otherwise from 1 second to
            a day). A thread of the library's own, one per process, removes expired entries and their
            value files, trims a cache left over `size_limit` (`cull_limit` entries at a time; never
            under `eviction_policy='none'` or with `cull_limit` 0), checkpoints a write-ahead log grown
            past its trim size (except on a cache with `max_connections=1`), and hourly clears stray
            temporary files and empty value folders. It never waits for a lock itself and holds the
            write lock only for short chunks. The caches in a process take turns across the interval,
            and the processes sharing a cache take turns too, so eight workers don't all do the same
            work. The first turn comes one to two intervals after the cache is first opened in the
            process. The setting is per process and isn't stored in the cache (it's not a `reset()`
            key): the shortest nonzero interval any handle on the directory asked for applies, and it
            never lengthens until every handle has closed. A handle that passes 0 doesn't count, so
            maintenance is off only when every handle on the directory in this process passed 0.
            Even a cache with nothing to do is written once an hour, to claim the
            folder sweep, so a read-only replica or backup should pass 0. With `clock`, there's no
            background maintenance for the directory in this process while that handle is open, and
            an interval other than 0 raises `ValueError`. The thread stops for every `os.fork()` and
            starts again after it; a process that forks without Python's at-fork hooks should pass
            0. See `maintenance_stats()`.

    Raises:
        ValueError: A setting is out of range, such as a `size_limit` under 1 MiB.
        TypeError: An argument has the wrong type, including a `bool` for `timeout`.
        FormatMismatchError: The versioned subdirectory holds a database in a format this version
            can't read (another format in the directory itself opens the subdirectory instead).
        LayoutMismatchError: The directory is a `FanoutCache` root or one of its shards, in any
            format. Also a `ValueError`, and a `FormatMismatchError`.
        Timeout: Another process held the database locked, or a fork stayed pending, for longer
            than `timeout`.

    Examples:
        ```python
        from diskcache_oxide import Cache

        cache = Cache('/var/cache/my-app', timeout=1.0)  # every worker opens the same directory

        cache.set('user:42', {'name': 'Sam', 'roles': {'admin'}}, expire=300)
        cache.get('user:42')             # the dict, with roles still a set; None on a miss
        cache['greeting'] = 'hello'      # never expires
        if cache.add('job:nightly', 1, expire=3600):  # exactly one process wins
            run_nightly_job()
        cache.close()                    # or `with Cache(...) as cache:`
        ```
    """

    def __new__(
        cls,
        directory: str | os.PathLike[str],
        timeout: Optional[float] = None,
        *,
        size_limit: Optional[int] = None,
        cull_limit: Optional[int] = None,
        eviction_policy: Optional[Literal['least-recently-stored', 'none']] = None,
        compress: Optional[int | bool] = None,
        compress_all: Optional[bool] = None,
        serializer: str = 'msgpack',
        pickle: bool = False,
        types: Optional[TypeRegistry] = None,
        clock: Optional[Callable[[], float]] = None,
        max_connections: Optional[int] = None,
        sqlite_cache_size: Optional[int] = None,
        wal_size_limit: Optional[int] = None,
        wal_checkpoint: Literal['manual', 'auto'] = 'manual',
        on_decode_error: Optional[Literal['raise', 'miss'] | Callable[[str, Exception], object]] = None,
        durable: bool = False,
        maintenance_interval: Optional[float] = None,
    ) -> Cache: ...
    @property
    def directory(self) -> str:
        """The directory the cache is in: the one given to the constructor, or its
        `diskcache-oxide-format-N` subdirectory when the given one holds another format. To open the
        same cache again, pass the original directory, not this one: it picks the right subdirectory
        for whichever release opens it."""
    @property
    def timeout(self) -> float:
        """Seconds a call waits for a lock or a pending fork before raising `Timeout`."""
    @property
    def size_limit(self) -> int:
        """The disk budget in bytes. A `set()` that finds the cache over it evicts entries."""
    @property
    def cull_limit(self) -> int:
        """The most entries a single `set()` evicts when the cache is over `size_limit`."""
    @property
    def eviction_policy(self) -> Literal['least-recently-stored', 'none']:
        """`'least-recently-stored'` or `'none'`, as this handle last saw it stored (at open or its
        own `reset`). Writes read the stored policy afresh, so another process's change applies at once."""
    @property
    def compress(self) -> int:
        """The zstd level a value stored from a source is compressed at, 0 for none, as this handle
        last saw it stored (at open or its own `reset`). Writes choose by this copy, so another
        process's change applies here once this handle reads the setting with `reset('compress')`
        or the cache is opened again."""
    @property
    def compress_all(self) -> bool:
        """Whether every value that goes to a file is compressed, not only one stored from a source,
        as this handle last saw it stored."""
    @property
    def enabled(self) -> bool:
        """Always True for a real cache; False for a `NullCache`."""
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any:
        """Return the value stored for `key`, or `default` if it's missing or expired.

        Reads never write, so any number of threads and processes can read at once.

        Args:
            key: The key to look up.
            default: Returned when the key is missing or expired.
            read: Return a `ValueReader` over the value instead of the value: an open binary
                stream that reads it in pieces, so a large value is never in memory at once. Only a
                `bytes` value can be read this way. See `read()`, which is the same with a
                `KeyError` on a miss and a precise return type.
            expire_time: Also return the entry's expiry time.
            tag: Also return the entry's tag.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            The value, or `default`. With `read=True`, a `ValueReader` in the value's place (still
            `default` on a miss). With `expire_time=True`, a `(value, expire_time)` tuple, where
            `expire_time` is a Unix timestamp, or None for an entry that never expires (or a miss).
            With `tag=True`, `(value, tag)`, the tag None when untagged (or a miss); with both,
            `(value, expire_time, tag)`.

        Raises:
            UnsafeValueError: The value was stored with pickle and this cache has `pickle=False`.
            CorruptValueError: The stored bytes can't be decoded.
            TypeError: `read=True` and the value isn't `bytes`.
            Timeout: Reading a large value kept losing to concurrent overwrites until `timeout`, or
                a pending fork outlasted it. `durable=True` returns `default` instead.

        Examples:
            ```python
            user = cache.get('user:42')                     # None on a miss
            user = cache.get('user:42', default={})         # {} on a miss
            value, expires_at = cache.get('user:42', expire_time=True)
            value, tag = cache.get('user:42', tag=True)
            ```
        """
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[True],
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Optional[float], Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[True],
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Optional[float], Key]: ...
    def read(self, key: Key, *, retry: bool = False) -> ValueReader:
        """Open the `bytes` value stored for `key` as a binary stream.

        The same as `get(key, read=True)`, except that a missing or expired key raises `KeyError`.
        The reader takes the value in pieces, so a value of any size costs about a megabyte of
        memory to read. It works for every `bytes` value, however it was stored: with `set()`, with
        `set(read=True)`, large or small.

        The reader keeps reading the value that was stored when it was opened, even if the key is
        overwritten, deleted or evicted meanwhile. It holds one file descriptor until it is closed
        (none for a value small enough to live in the database), and stays usable after the cache
        itself is closed. Use it in a `with` block.

        Args:
            key: The key to open.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`. Only `Timeout` is retried.

        Returns:
            A `ValueReader`.

        Raises:
            KeyError: The key is missing or expired. With `durable=True`, also when the cache
                couldn't be read.
            TypeError: The value isn't `bytes` (a `str`, a number, a list and so on have no
                stream; read them with `get()`).
            Timeout: Opening the value kept losing to concurrent overwrites until `timeout`, or a
                pending fork outlasted it.

        Examples:
            ```python
            with cache.read('export:2026-12') as reader:
                for chunk in reader:                 # 1 MiB pieces
                    response.write(chunk)

            with cache.read('video:intro') as reader:
                reader.seek(1_000_000)
                part = reader.read(65536)
            ```
        """
    def set(
        self,
        key: Key,
        value: Any,
        expire: Optional[float] = None,
        *,
        read: bool = False,
        tag: Key = None,
        retry: bool = False,
        compress: Optional[int | bool] = None,
    ) -> bool:
        """Store `value` under `key`, replacing any existing value.

        Values of 64 KiB or more (after encoding) are stored in their own file. A value stored from
        a source (`read=True`) is compressed there with zstd if it shrinks (see `compress`).

        Args:
            key: The key.
            value: The value: `str`, `bytes`, numbers, `Decimal`, `bool`, `None`, and lists, tuples, dicts,
                sets, frozensets, datetimes and dates of those, or anything picklable with `pickle=True`.
            expire: Seconds until the entry expires, or None for never. With `read=True` it counts
                from when the source has been read to its end and the value is stored.
            read: Treat `value` as a source to read the value from: a binary file object (anything
                with `read()` or `readinto()`) or an iterable of `bytes` chunks. It is read once, to
                its end, in 1 MiB pieces, and stored as a `bytes` value without ever being whole in
                memory. `bytes` (or a `bytearray` or `memoryview`) is stored as itself. Nothing in
                the cache is locked while the source is read, however slow it is.
            tag: A label for the entry, which `evict(tag)` removes by: any value a key can be,
                compared by exact type, so `1`, `1.0` and `True` are three tags. None for none. An
                overwrite replaces the old tag, so an overwrite without one leaves the entry untagged.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.
            compress: The zstd level for this value's file, over the cache's settings: 1 to 9,
                `True` for the cache's `compress` level (3 if the cache's is 0), `False` or 0 for
                none. None (the default) follows the cache: a value from a source is compressed at
                the cache's `compress` level, and any other value only if the cache's `compress_all`
                is on. It applies to a value that goes to a file (64 KiB or more once encoded),
                whatever its type; a number or a smaller value is stored as it always is.

        Returns:
            True. With `durable=True`, False if the write failed and was dropped: whatever was
            stored under `key` stays, and can be served stale.

        Raises:
            TypeError: The value can't be stored exactly without pickle, `expire` is a `bool`, or
                `tag` isn't a valid key type. With `read=True`: the source is a `str`, a text-mode
                file, or yields something that isn't bytes; nothing is stored, and whatever was
                under `key` stays. Or `compress` isn't an `int`, a `bool` or None.
            ValueError: `compress` is outside 0 to 9.
            RuntimeError: `read=True` inside this thread's `transact()` block on this cache: a
                source is never read while the write lock is held.
            UnicodeEncodeError: The value is a `str` with a lone surrogate, or holds one and the
                cache has no pickle.
            Timeout: Another process held the write lock for longer than `timeout`. With
                `read=True` the source has already been read by then, so the call can't simply be
                made again with the same file object; pass `retry=True` to have the store retried.

        An exception the source itself raises passes through, with nothing stored.

        Examples:
            ```python
            cache.set('episodes:popular', episodes, expire=300)   # expires in 5 minutes
            with open('export.csv', 'rb') as f:
                cache.set('export:2026-12', f, read=True)         # streamed from the file
            cache.set('user:42:profile', profile, tag='user:42')  # evict('user:42') removes it
            cache.set('config', {'retries': 3})                   # never expires
            ```
        """
    def add(
        self,
        key: Key,
        value: Any,
        expire: Optional[float] = None,
        *,
        read: bool = False,
        tag: Key = None,
        retry: bool = False,
        compress: Optional[int | bool] = None,
    ) -> bool:
        """Store `value` only if `key` is missing or expired.

        Atomic across threads and processes: when several callers race to add one key, exactly one
        succeeds. That makes it a simple way to claim a job or take a lock.

        Args:
            key: The key.
            value: The value, as for `set()`.
            expire: Seconds until the entry expires, or None for never.
            read: Read the value from a source, as for `set()`. The source is read to its end
                before the key is checked, so a caller that loses the race has still consumed it.
            tag: The entry's tag, as for `set()`. A live entry keeps its own.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.
            compress: The zstd level for this value's file, as for `set()`.

        Returns:
            True if the value was stored, False if the key already held a live value. A value of
            64 KiB or more (not read from a source) is checked first without waiting, so on a live
            key that's False at once, with no file written, even while another thread or process
            holds the write lock (D-069). With `durable=True`, also False if the write failed, so a
            claim fails closed. A `NullCache` returns True, so use a non-durable handle for claims
            and locks.

        Raises:
            TypeError: The value can't be stored exactly without pickle, or `expire` is a `bool`.
            UnicodeEncodeError: The value is a `str` with a lone surrogate, or holds one and the
                cache has no pickle.
            Timeout: Another process held the write lock for longer than `timeout`.

        Examples:
            ```python
            if cache.add('job:hourly-cleanup', os.getpid(), expire=55 * 60):
                remove_stale_sessions()   # only the worker whose add() returned True gets here
            ```
        """
    def delete(self, key: Key, *, retry: bool = False) -> bool:
        """Remove `key`.

        Returns:
            True if a live entry was removed, False if the key was missing or expired. With
            `durable=True`, also False if the delete failed: that invalidation is lost, and the
            entry can be served stale until it expires, or forever if it has no expiry. The log
            line is the only signal.

        Raises:
            Timeout: Another process held the write lock for longer than `timeout`.

        Examples:
            ```python
            cache.delete('user:42')        # True if it was there
            for key in cache.iterkeys(prefix='user:42:'):
                cache.delete(key)          # safe while iterating
            ```
        """
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any:
        """Remove `key` and return its value, delivering it to exactly one caller.

        Reads and decodes the value first, as `get` does, then deletes exactly that stored version,
        so a value it can't read stays for whoever can. A `pop` that loses that delete to other
        writers 8 times falls back to removing the row first and decoding afterwards. Only then can
        a failed decode cost the value: one from a newer version, or any error from a pickle hook.
        `timeout` covers the whole call.

        Args:
            key: The key.
            default: Returned when the key is missing or expired, or its value file is missing.
            expire_time: Also return the entry's expiry time.
            tag: Also return the entry's tag.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            The removed value, or `default`; with `expire_time` or `tag`, a tuple as `get` returns.
            With `durable=True`, a `pop` whose delete fails returns
            `default`, never the value, which could otherwise be delivered twice. The row stays.

        Raises:
            UnsafeValueError: The value was stored with pickle and this cache has `pickle=False`.
                The row stays.
            ForeignValueError: `on_decode_error='raise'`, and another version or host might read
                the value. The row stays.
            CorruptValueError: `on_decode_error='raise'`, and no build could read the value. The row
                is deleted first.
            Timeout: Another process held the write lock for longer than `timeout`, or `timeout` ran
                out after losing a race to another writer. This `pop` deletes nothing, and whatever
                the other writer left stays.

        Examples:
            ```python
            token = cache.pop('reset-token:abc')   # None if it was missing or already used
            ```
        """
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def pop(
        self, key: Key, default: Any = None, *, expire_time: Literal[True], tag: Literal[True], retry: bool = False
    ) -> tuple[Any, Optional[float], Key]: ...
    def touch(self, key: Key, expire: Optional[float] = None, *, retry: bool = False) -> bool:
        """Change the expiry of an existing entry without rewriting its value.

        Args:
            key: The key.
            expire: Seconds from now until the entry expires, or None to make it never expire.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            True if the entry existed and was updated, False if it was missing or expired, or with
            `durable=True`, if the call failed.

        Raises:
            Timeout: Another process held the write lock for longer than `timeout`.

        Examples:
            ```python
            cache.touch('session:xyz', expire=1800)   # 30 more minutes, if it's still there
            ```
        """
    # Defaults are delta=1, default=0; PyO3 reports them as `...` at runtime.
    def incr(self, key: Key, delta: float = ..., default: Optional[float] = ..., *, retry: bool = False) -> int | float:
        """Add `delta` to the number stored under `key`, atomically, and return the result.

        Atomic across threads and processes, so concurrent increments are never lost. The entry
        keeps its existing expiry.

        Args:
            key: The key.
            delta: The amount to add (default 1). An int or a finite float.
            default: The starting value for a missing or expired key (default 0), an int or a
                finite float. Pass None to raise `KeyError` instead.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            The new value. With `durable=True`, `default + delta` if the call failed, whatever was
            stored, so a rate limiter fails open. Don't use that number as an id: two callers can
            get the same one.

        Raises:
            KeyError: The key is missing and `default` is None, or with `durable=True`, the call
                failed and `default` is None.
            TypeError: The stored value isn't a number.
            ValueError: `delta` or `default` is an infinity or a NaN. Nothing is read or written.
            Timeout: Another process held the write lock for longer than `timeout`.

        Examples:
            ```python
            cache.incr('page_views')                       # 1 on a missing key, then 2, 3, ...
            cache.add('rate:203.0.113.7:1731', 0, expire=120)   # a windowed counter: create it with an expiry,
            allowed = cache.incr('rate:203.0.113.7:1731') <= 100  # then count; incr keeps the expiry
            ```
        """
    def decr(self, key: Key, delta: float = ..., default: Optional[float] = ..., *, retry: bool = False) -> int | float:
        """Subtract `delta` from the number stored under `key`, atomically. See `incr()`.

        Returns:
            The new value.

        Raises:
            ValueError: `delta` or `default` is an infinity or a NaN, as for `incr()`.
        """
    def memoize(
        self,
        name: Optional[str] = None,
        typed: bool = False,
        expire: Optional[float] = None,
        tag: Key = None,
        ignore: Iterable[int | str] = (),
    ) -> Memoizer:
        """Return a decorator that caches the function's results in this cache, as diskcache's `memoize`.

        A call's key is `(name,) + args + (None,)` and then each keyword argument's name and value,
        sorted by name, where `name` defaults to the function's module and qualified name: the same
        tuple diskcache builds, which `wrapper.__cache_key__(*args, **kwargs)` returns. Arguments
        aren't bound to the signature, so `f(1, 2)` and `f(1, b=2)` are two entries. A miss runs the
        function and stores its result (`None` included; an exception stores nothing); reads and
        writes pass `retry=True`. Call it: `@cache.memoize()`, not `@cache.memoize`.

        Args:
            name: The key's first element, in place of the function's qualified name.
            typed: Also key on each argument's type, as `'module.qualname'` (D-045), so `f(1)` and
                `f(1.0)` are two entries.
            expire: Seconds until a stored result expires; `None` never. Zero or negative never
                stores, as in diskcache.
            tag: The tag every stored result gets, for `evict(tag)`: a key type, checked here.
            ignore: Positions and keyword names left out of the key.

        Raises:
            TypeError: `name` is callable (the decorator was used without parentheses), `tag` isn't
                a key type, the function is `async def`, or, at a call, an argument isn't a key type (D-048).
            ValueError: at a call, an argument is a NaN or a tuple nested too deep (D-048).

        Examples:
            ```python
            @cache.memoize(expire=300)
            def episode(number: int) -> dict:
                return load_episode(number)

            cache.delete(episode.__cache_key__(42))  # forget one call
            ```
        """
    def remove_old_formats(self) -> list[str]:
        """Remove the caches an older diskcache-oxide format left in this cache's directory: the
        directory's own cache, when it's in an older format than this release's, and any
        `diskcache-oxide-format-M` subdirectory holding one. Returns the database files, manifests
        and directories removed (value files inside a removed value folder aren't listed one by
        one); `[]` when there's nothing old.

        Warning: it doesn't check whether a process running an older diskcache-oxide still uses
        those files. Call it once every old worker has stopped, after draining any work queue they
        share. If an old worker is still running, on Linux and macOS its cache can be corrupted
        until it restarts (errors such as "database disk image is malformed", or wrong results,
        not just misses), as with `rm -rf` under it, and everything it kept there is lost. On
        Windows, files an old worker has open are left, with a warning, for a later call.

        Never removed: a cache in this release's format or a newer one, anything diskcache-oxide
        didn't write, anything behind a symbolic link, a database this process has open, a cache
        whose format can't be read, and an empty database that may still be being created (one in a
        subdirectory or a shard, or at the root under 10 minutes old). What was removed is logged at
        `INFO`, and what was left, with why, at `WARNING`, on the `diskcache_oxide` logger.

        Raises:
            OSError: The directory can't be listed.
        """
    def check(self, fix: bool = False, retry: bool = False) -> list[warnings.WarningMessage]:
        """Check the database and the value files against each other, as diskcache's `check()`.

        Reports, as a list of `warnings.WarningMessage` (nothing is issued through `warnings`): lines
        of SQLite's `integrity_check`; a spilled entry whose value file is missing or the wrong size
        (`file not found: ...`, `wrong file size: ...`); a file in a value folder, or the cache
        directory, that no entry names and that is over an hour old (`unknown file: ...`, an
        `UnknownFileWarning`; a younger one may be a writer's in flight); an entry with a column of
        the wrong SQLite type, as a damaged page leaves it (`damaged row N: its COLUMN is stored as
        TYPE`); an entry whose key or tag can't be read (`damaged row N: its key can't be read
        (WHY)`, or `its tag`), which for a key whose bytes don't parse makes iteration raise
        `CorruptKeyError` until it's removed; in a
        `FanoutCache`, an entry in a shard its key doesn't hash to, which no lookup finds
        (`misplaced row N: ...`); a stored total or next sequence number that is damaged the same
        way (`damaged cache state: its COLUMN is stored as TYPE`); and stored totals that don't
        match the rows. A damaged key that still reads as some other key can't be told from a
        real one. Empty
        value folders aren't reported: they're normal on an open cache. Runs in short steps, so
        writers and forks aren't held up, apart from `integrity_check`, `VACUUM` and the index
        rebuild.

        Args:
            fix: Also repair: if `integrity_check` found anything, rebuild the indexes from the
                table first (`REINDEX`, under the write lock; reported as `indexes rebuilt from the
                table`; when damage left two entries with one key it can't be done, which is reported
                as `the indexes couldn't be rebuilt, so nothing was repaired: WHY`, and the rest of
                the call then only reports); remove an entry whose file is missing or the wrong
                size, with a damaged column (it reads as a miss, or raises), with a key or tag that
                can't be read, or in the wrong shard; remove unknown files in value folders
                (never elsewhere; each under the write lock, so it waits for an open transaction, whose
                uncommitted entry may be the one naming the file), sweep empty value folders, correct
                the totals, then `VACUUM` and checkpoint. `VACUUM` writes the
                whole database through the write-ahead log and needs a temporary copy of it in
                `SQLITE_TMPDIR`, `TMPDIR` or `/tmp`; forks and writers wait for it.
            retry: On a `Timeout`, start again until it gets through.

        Raises:
            RuntimeError: Inside this thread's own `transact()` block.
            Timeout: A step waited longer than `timeout` (and `retry` is False): with `fix`, that
                includes a transaction held open elsewhere for the whole of it.
        """
    def maintenance_stats(self) -> MaintenanceStats:
        """How background maintenance has gone on this cache in this process (see
        `maintenance_interval`): its interval in seconds (0 when off here, or closed), the turns that
        ran, the entries they removed, failures, and the last failure's message. A failure is also
        logged once per streak, as a WARNING on the `diskcache_oxide` logger, by the next single-key
        call on the cache (`get`, `set`, `incr` and the like); a cache nobody calls shows it here
        only. A thread that couldn't be started counts as failures too. On a `FanoutCache`, every
        shard's counts summed, the largest interval, and the last error of the first shard, in shard
        order, that has one."""
    def stats(self, enable: bool = True, reset: bool = False) -> tuple[int, int]:
        """`(hits, misses)` of `get` and `cache[key]` in this process, as diskcache's `stats()`.

        Returns the counts as they were, then resets them if `reset`, then turns counting on or off
        with `enable` (off by default). Counted per process and in memory, never in the database, so
        a read never writes: other processes' lookups aren't included, the counts start from zero
        when the process (or a forked child) starts, and every handle on one directory in a process
        shares them. `in`, `pop` and iteration don't count; a durable outage answered as a miss
        counts as nothing. A `FanoutCache` sums its shards.

        Raises:
            ForkedInsideTransactionError: This process is a child that a fork left unable to use this
                cache (D-020).
        """
    @property
    def durable(self) -> bool:
        """True for a `durable=True` handle."""
    @overload
    def reset(self, key: Literal['size_limit', 'cull_limit', 'compress'], value: Any = ..., update: bool = True) -> int:
        """Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored
        now, or persist a new value and return it.

        Args:
            key: `'size_limit'`, `'cull_limit'`, `'eviction_policy'`, `'compress'` or `'compress_all'`.
            value: The new value, checked as the constructor checks it; leave it out (or pass
                `ENOVAL`) to read. On a `FanoutCache` a `size_limit` is a total, split across the shards.
            update: Must be True: there's no SQLite pragma to skip (diskcache's `update=False`).

        Returns:
            The setting: an `int` for a limit or for `compress` (the level, 0 for none), the
            policy's name for `eviction_policy`, a `bool` for `compress_all`.

        Raises:
            ValueError: Another key, `update=False`, or a value the constructor would refuse.
            TypeError: A limit that isn't an `int`, a policy that isn't a `str`, a `compress` that
                isn't an `int` or a `bool`, or a `compress_all` that isn't a `bool`.
        """
    @overload
    def reset(
        self,
        key: Literal['eviction_policy'],
        value: Any = ...,
        update: bool = True,
    ) -> Literal['least-recently-stored', 'none']: ...
    @overload
    def reset(self, key: Literal['compress_all'], value: Any = ..., update: bool = True) -> bool: ...
    @overload
    def reset(self, key: str, value: Any = ..., update: bool = True) -> int | str: ...
    def __reversed__(self) -> Iterator[Key]:
        """Keys in insertion order backwards, newest first (a `FanoutCache`: the last shard first)."""
    @overload
    def iterkeys(self, *, prefix: str, reverse: bool = False) -> Iterator[str]:
        """Iterate over keys in sorted order, optionally only those starting with `prefix`.

        A prefix is an indexed range scan, so it costs time in proportion to the matches, not the
        size of the cache. Keys are fetched a page at a time with no lock held in between, so
        deleting keys while iterating is safe. Expired entries are skipped, whether or not their rows
        have been removed yet (D-060). Like a generator, an iterator serves one thread at a time:
        `next()` raises `ValueError` while another thread is inside it.

        Args:
            prefix: Only yield keys that start with this string.
            reverse: Yield keys in descending order.

        Returns:
            An iterator of keys.

        Examples:
            ```python
            for key in cache.iterkeys(prefix='user:42:'):   # an indexed range scan, sorted
                cache.delete(key)
            newest_first = cache.iterkeys(reverse=True)
            ```
        """
    @overload
    def iterkeys(self, *, prefix: None = None, reverse: bool = False) -> Iterator[Key]: ...
    def expire(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every expired entry, and its value file.

        Works in chunks and lets other writers in between them. Background maintenance already
        does this every `maintenance_interval`, so call it only when you want it done now.

        Args:
            timeout: Seconds each chunk may wait for the write lock (another thread's or another
                process's), for this call only (default: the cache's `timeout`). It bounds each
                wait, not the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Examples:
            ```python
            removed = cache.expire(timeout=10.0)   # when it has to be done now, with its own timeout
            ```
        """
    def clear(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every entry that existed when the call started.

        Works in chunks and lets other writers in between them. Writes that land while it runs,
        including overwrites of existing keys, are kept. Afterwards it sweeps the large-value
        folders (D-042): a temp file no writer has touched for an hour (left by a process killed
        mid-write) is removed, and every empty folder goes, for at most 100 ms in all, unless this
        thread is inside a transaction (any cache's).

        Args:
            timeout: Seconds each chunk may wait for the write lock (another thread's or another
                process's), for this call only (default: the cache's `timeout`). It bounds each
                wait, not the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Examples:
            ```python
            cache.clear(timeout=10.0)   # safe while other processes keep writing
            ```
        """
    def evict(self, tag: Key, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every entry tagged `tag` that existed when the call started.

        Works in chunks as `clear` does, and keeps writes that land while it runs. Tags compare by
        exact type, as keys do: `evict(1)` leaves entries tagged `1.0` or `True` (D-052). `evict(None)`
        removes nothing: untagged entries have no tag to evict by.

        Args:
            tag: The tag.
            timeout: Seconds each chunk may wait for the write lock (another thread's or another
                process's), for this call only (default: the cache's `timeout`). It bounds each
                wait, not the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Raises:
            TypeError: `tag` isn't a key type.

        Examples:
            ```python
            cache.set('user:42:profile', profile, tag='user:42')
            cache.set('user:42:orders', orders, tag='user:42')
            cache.evict('user:42')   # 2
            ```
        """
    def cull(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove expired entries, then evict the least recently stored until under `size_limit`.

        Args:
            timeout: Seconds each chunk may wait for the write lock (another thread's or another
                process's), for this call only (default: the cache's `timeout`). It bounds each
                wait, not the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.
        """
    def volume(self) -> int:
        """The cache's size on disk in bytes: the database plus value files."""
    def checkpoint(self, *, timeout: Optional[float] = None) -> bool:
        """Copy the write-ahead log into the database and truncate it to zero.

        With readers in other processes, a burst of writes can leave the log much larger than the
        database. Call this when a short pause suits the app: at shutdown, in a maintenance job,
        or after a large `clear()`. `close()` also does it for a log left large.

        Args:
            timeout: Seconds to keep retrying while other processes or a pending fork are busy
                (default: the cache's `timeout`).

        Returns:
            True if the log was reset, False if readers or writers in other processes, or a
            pending fork, kept it busy. It never raises for a busy database.

        Examples:
            ```python
            cache.checkpoint()   # at shutdown, or after a big fill; False means "still busy, try later"
            ```
        """
    def close(self, *, checkpoint: bool = True) -> None:
        """Close this handle and return its connections.

        When the last handle on a directory in the process closes, every connection to it closes,
        whichever threads used them, and the folders that large values use are swept (D-042): a
        temp file no writer has touched for an hour, left by a process killed mid-write, is removed,
        and a folder left empty goes (those not touched in the last 30 seconds), for at most 100 ms
        in all, unless this thread is inside a transaction. A handle dropped without `close()` does
        the same. Using the cache again afterwards reopens it.

        It never raises. Behind a fork that stays stuck it returns after about 2 seconds at most,
        whatever `timeout` is, and those connections close when the fork ends.

        Args:
            checkpoint: If this is the process's last handle and the write-ahead log is over half
                of `wal_size_limit`, checkpoint it first, waiting at most 1 second. A small log
                costs nothing extra.

        Examples:
            ```python
            with Cache('/var/cache/my-app') as cache:   # closed at the end of the block
                cache.set('k', 'v')
            cache.close(checkpoint=False)                # skip the checkpoint, for a quick exit
            ```
        """
    def _wal_stats(self) -> dict[str, int]:
        """Test hook: forced WAL checkpoint counters (checks, attempts, successes, busy, errors, no_slot, fork_pending,
        max_pause_us, max_passive_us, max_truncate_us, slow, last_wal_bytes)."""
    def durable_stats(self) -> DurableStats:
        """Every failure `durable=True` has answered as a miss or False on this handle.

        `busy` counts by operation the calls a lock or a fork kept waiting past `timeout`; `broken`
        counts everything else the same way: a full disk, an I/O error, a damaged database.
        `lost_deletes` is how many `delete` calls failed in all, each counted under its cause too;
        the entry stays and can be served stale.

        Counted in memory for the life of this object: the counts only go up, are never reset, and
        are kept across `close()` and reuse, so subtract two readings for a rate. Other handles and
        other processes aren't included, except that a forked child starts with its parent's counts
        at the fork. An unpickled cache starts at zero. All zero on a handle without
        `durable=True`, which raises instead.

        Examples:
            ```python
            stats = cache.durable_stats()
            lost = stats['lost_deletes']                   # how many invalidations did we lose?
            damaged = sum(stats['broken'].values())        # anything but a busy lock
            ```
        """
    def _handle_count(self) -> int:
        """Test hook: how many open handles this cache's store counts, deferred releases included."""
    def _left_value_files(self) -> int:
        """Test hook: value files this cache's store's unlinks couldn't remove (a Windows program holding one past the
        retries). Each stays until `check(fix=True)`."""
    @overload
    def push(
        self,
        value: Any,
        prefix: None = None,
        side: Literal['front', 'back'] = 'back',
        expire: Optional[float] = None,
        *,
        tag: Key = None,
        retry: bool = False,
    ) -> Optional[int]:
        """Push `value` onto a queue and return its key, as diskcache's `push`.

        With `prefix=None` the queue's keys are ints, numbered from 500,000,000,000,000; with a prefix,
        `str` keys `'{prefix}-'` and 15 digits. `side='back'` takes the next number up, `'front'` the next
        down. Only keys of exactly that shape belong to the queue: a float, an ordinary key that shares
        the prefix, or a nested prefix's items are ignored (D-054), so use a prefix no other key starts
        with. The number is found and the item stored in one write transaction, so concurrent pushes in
        any process never collide, and a push never overwrites a key.

        Args:
            value: The value, as for `set()`. One of 64 KiB or more is compressed in its file if the
                cache's `compress_all` is on, as by a `set()` that names no `compress`.
            prefix: The queue's name, or None for the int queue.
            side: `'back'` (the default) or `'front'`.
            expire: Seconds until the item expires, or None for never.
            tag: The item's tag, as for `set()`.
            retry: As for `set()`.

        Returns:
            The item's key. With `durable=True`, None if the write failed (nothing was stored).

        Raises:
            OverflowError: The queue's numbers are used up on that side (D-057).
            ValueError: `side` isn't `'front'` or `'back'`.
            TypeError: `prefix` isn't a `str` or None, or as for `set()`.

        Examples:
            ```python
            jobs = Cache('/var/lib/my-app/state/jobs', timeout=3.0, eviction_policy='none')
            jobs.push({'episode': 512}, prefix='transcode')   # 'transcode-500000000000000'
            ```
        """
    @overload
    def push(
        self,
        value: Any,
        prefix: str,
        side: Literal['front', 'back'] = 'back',
        expire: Optional[float] = None,
        *,
        tag: Key = None,
        retry: bool = False,
    ) -> Optional[str]: ...
    @overload
    def push(
        self,
        value: Any,
        prefix: Optional[str] = None,
        side: Literal['front', 'back'] = 'back',
        expire: Optional[float] = None,
        *,
        tag: Key = None,
        retry: bool = False,
    ) -> Optional[int | str]: ...
    def pull(
        self,
        prefix: Optional[str] = None,
        default: Any = (None, None),
        side: Literal['front', 'back'] = 'front',
        *,
        expire_time: bool = False,
        tag: bool = False,
        retry: bool = False,
    ) -> Any:
        """Remove and return the item at `side` of a queue, as diskcache's `pull`.

        Reads and decodes the item first, then deletes exactly that stored version, as `pop` does, so an
        item this process can't read stays queued for one that can (D-056): a pickled item on a
        `pickle=False` handle raises `UnsafeValueError`, and a newer deploy's value raises, or with
        `on_decode_error='miss'` returns `default`. An item no build could read is removed, then raised
        as `CorruptValueError`, or under `'miss'` reported while the pull goes on to the next. A puller
        that loses the head to others reads the new one; one that keeps losing until `timeout` raises
        `Timeout`, having taken nothing. Expired items are passed over. Inside a
        `transact()` block it joins the transaction, and a rollback puts the item back.

        Args:
            prefix: The queue's name, or None for the int queue.
            default: Returned when the queue is empty (default `(None, None)`).
            side: `'front'` (the default) or `'back'`.
            expire_time: Also return the item's expiry time.
            tag: Also return the item's tag.
            retry: As for `get()`.

        Returns:
            `(key, value)`, or with `expire_time` and `tag` `((key, value), expire_time, tag)` and the
            pairs, as `get()`'s tuples; `default`, widened to match, when empty.

        Examples:
            ```python
            key, job = jobs.pull(prefix='transcode')
            if key is not None:
                transcode(job)
            ```
        """

    def peek(
        self,
        prefix: Optional[str] = None,
        default: Any = (None, None),
        side: Literal['front', 'back'] = 'front',
        *,
        expire_time: bool = False,
        tag: bool = False,
        retry: bool = False,
    ) -> Any:
        """The item at `side` of a queue, without removing it, as diskcache's `peek`.

        Writes only what `get` would (D-055): expired items are passed over and left for `expire()`. Arguments and
        return values as for `pull()`.
        """

    def peekitem(self, last: bool = True, *, expire_time: bool = False, tag: bool = False, retry: bool = False) -> Any:
        """The newest entry (or with `last=False`, the oldest) of any key, without removing it, as
        diskcache's `peekitem`. Writes only what `get` would; expired entries are passed over.

        Returns:
            `(key, value)`, widened with `expire_time` and `tag` as for `pull()`.

        Raises:
            KeyError: The cache has no live entry.
        """

    def transact(self, retry: bool = False) -> Transaction[Cache]:
        """A write transaction, for `with cache.transact() as tx:`.

        `tx` is the cache itself. On the thread that entered the block, every call on this cache
        directory inside it, through any handle, runs in the transaction: it commits when the block
        exits and rolls back if the block raises. Other threads' and processes' writes wait for it.
        Entered on a thread that already holds a transaction on this directory, it joins that one:
        the inner block's exit doesn't commit, and an exception the caller catches inside doesn't
        undo the inner block's writes.

        A transaction belongs to a thread, not an asyncio task: another coroutine's writes on the
        same thread during an `await` inside the block join it and roll back with it.

        A block that exits with no exception but didn't commit (another thread ended it, or it was
        rolled back after an error inside it) raises `TransactionAborted` at its exit, so it never
        exits cleanly when its writes are gone.

        Args:
            retry: Keep trying to begin while it times out, instead of raising `Timeout`, each
                attempt with the whole `timeout`, a `durable=True` handle included. Only `Timeout`
                is retried, never `TransactionBusy`.

        Raises:
            TypeError: `retry` isn't a `bool`.

        Examples:
            ```python
            with cache.transact() as tx:     # all three land together, or none do
                tx.incr('requests')
                tx.incr(f'requests:{path}')
                tx.set('last_request', now)
            ```
        """
    def __getitem__(self, key: Key, /) -> Any:
        """`cache[key]`: the value, or `KeyError` if it's missing or expired, or the read failed under
        `durable=True`."""
    def __setitem__(self, key: Key, value: Any, /) -> None:
        """`cache[key] = value`: store a value that never expires, like `set()`. Under `durable=True` a failed write is
        dropped."""
    def __delitem__(self, key: Key, /) -> None:
        """`del cache[key]`: remove the entry, or raise `KeyError` if it's missing or expired, or the delete failed
        under `durable=True`."""
    def __contains__(self, key: object, /) -> bool:
        """`key in cache`: True if the key holds a live (unexpired) value. False if the check failed under
        `durable=True`."""
    def __len__(self) -> int:
        """The number of live entries. An entry stops counting the moment it expires, whether or not
        its row has been removed yet (D-060)."""
    def __bool__(self) -> bool:
        """Always True, even when empty, so `if cache:` means "caching is on"."""
    def __iter__(self) -> Iterator[Key]:
        """Iterate over keys in insertion order. An overwrite keeps its key's place. The walk covers
        the entries there when it began: one stored meanwhile isn't yielded, and one deleted and
        stored again is yielded once, as in diskcache.

        As with `iterkeys()`, expired entries are skipped, and `next()` raises `ValueError` while
        another thread is inside it.
        """
    def __enter__(self) -> Self:
        """Return the cache, for `with Cache(...) as cache:`."""
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
        /,
    ) -> None:
        """Close the cache, as `close()` does."""

class FanoutCache:
    """A disk cache split over several SQLite databases (shards), so reads and writes on different keys
    don't queue on one file's locks.

    Each key lives in exactly one shard, chosen by a hash that is part of the on-disk format: every
    process, and every release, sends a key to the same shard. The root records its shard count, so
    every handle agrees on it. Single-key calls behave exactly as on `Cache`, on the key's shard.
    `len()` and `volume()` add up every shard under one `timeout`.

    `clear()`, `expire()`, `cull()` and `checkpoint()` run on every shard in turn, under one
    `timeout` for the whole call. If a shard fails, the others are still done, and then the first
    failure raises, as its own type (so `except Timeout` still works), with two extra attributes and
    a note naming them:

    - `failed_shards`: a tuple of the indexes of the shards that failed, in order.
    - `removed` (not on `checkpoint()`): how many entries the call removed in all, from every
      shard, including what a failed shard removed before it failed.

    Args:
        directory: The root directory. It holds the manifest (`diskcache-oxide-fanout`) and one
            directory per shard, `000` to `NNN`. It must not be a plain `Cache`'s directory. If its
            manifest or any shard is in another on-disk format, the whole cache opens in the root's
            `diskcache-oxide-format-N` subdirectory instead, as for `Cache`, never one shard alone.
        timeout: As for `Cache` (default 60), but keyword-only: diskcache's second positional argument
            is the shard count, so `FanoutCache(path, 4)` raises `TypeError`. Opening, `len()`,
            `volume()`, `clear()`, `expire()`, `cull()`, `checkpoint()` and `close()` share one
            `timeout` across every shard, not one each.
        shards: How many shards, 1 to 256. `None` (the default) uses the count the root records, or
            8 for a new root. A count that differs from the recorded one opens with the recorded
            count and logs a `WARNING` on the `diskcache_oxide` logger, once per process; changing the
            count needs a new directory. Each shard takes about 4 file descriptors to open,
            and 2 more per connection it opens in use, so 256 shards need over 1,024: more than
            Linux's default `ulimit -n`. Too few raises `OSError` (`EMFILE`) with the numbers.
        size_limit: The disk budget in bytes for the whole cache, split evenly (floored) across the
            shards, each of which culls on its own. Each shard needs at least 1 MiB, so the total must
            be at least `shards` MiB. With none given, a new root gets 1 GiB in all.
        cull_limit: As for `Cache`, per shard.
        eviction_policy: As for `Cache`, on every shard.
        compress: As for `Cache`, on every shard.
        compress_all: As for `Cache`, on every shard.
        serializer: As for `Cache`.
        pickle: As for `Cache`.
        types: As for `Cache`.
        clock: As for `Cache`.
        max_connections: The most SQLite connections this process opens for the whole cache, split
            across the shards (the first `max_connections % shards` get one more). At least `shards`.
            The default is two per shard, and never fewer than 8 in all.
        sqlite_cache_size: As for `Cache`, per connection.
        wal_size_limit: As for `Cache`, per shard (each shard has its own write-ahead log).
        wal_checkpoint: As for `Cache`.
        on_decode_error: As for `Cache`.
        durable: As for `Cache`: single-key calls on a shard that fails give their miss values. One
            report covers every shard, named by the root directory.
        raise_on_mismatch: Raise `LayoutMismatchError` (a `ValueError`) when `shards` differs from
            the root's recorded count, instead of using the recorded count with a warning (default
            False). It covers the count only: a root in another on-disk format still opens in its
            `diskcache-oxide-format-N` subdirectory.
        maintenance_interval: As for `Cache`; each shard takes its own turn across the interval.

    Raises:
        ValueError: A setting is out of range, or `max_connections` is below `shards`.
        LayoutMismatchError: `shards` differs from the root's and `raise_on_mismatch` is True; or it
            differs, and a `size_limit` or `max_connections` that fits `shards` doesn't split over the
            root's count; or the directory belongs to a plain
            `Cache` (or a shard of it does). Also a `ValueError`, and a `FormatMismatchError`.
        TypeError: An argument has the wrong type, including a `bool` for `timeout` or `shards`.
        FormatMismatchError: Inside the versioned subdirectory, the manifest or a shard's database
            is in a format this version can't read (another format at the root itself opens the
            subdirectory instead).
        OSError: The filesystem doesn't support hard links, which creating the manifest needs, or
            the process can't open enough files for every shard (`ulimit -n`).
        Timeout: A shard stayed locked, or a fork stayed pending, for longer than `timeout`.

    Examples:
        ```python
        from diskcache_oxide import FanoutCache

        cache = FanoutCache('/var/cache/my-app-counters', shards=8)   # only the directory is positional
        cache.incr('ip:203.0.113.7')          # as on Cache, on the key's shard
        cache.shard_of('ip:203.0.113.7')      # 0 to 7, the same in every process and release
        with cache.transact(key='totals') as tx:   # one shard's write lock, not all of them
            tx.set('totals', tx.get('totals', 0) + 1)
        ```
    """

    def __new__(
        cls,
        directory: str | os.PathLike[str],
        *,
        timeout: Optional[float] = None,
        shards: Optional[int] = None,
        size_limit: Optional[int] = None,
        cull_limit: Optional[int] = None,
        eviction_policy: Optional[Literal['least-recently-stored', 'none']] = None,
        compress: Optional[int | bool] = None,
        compress_all: Optional[bool] = None,
        serializer: str = 'msgpack',
        pickle: bool = False,
        types: Optional[TypeRegistry] = None,
        clock: Optional[Callable[[], float]] = None,
        max_connections: Optional[int] = None,
        sqlite_cache_size: Optional[int] = None,
        wal_size_limit: Optional[int] = None,
        wal_checkpoint: Literal['manual', 'auto'] = 'manual',
        on_decode_error: Optional[Literal['raise', 'miss'] | Callable[[str, Exception], object]] = None,
        durable: bool = False,
        raise_on_mismatch: bool = False,
        maintenance_interval: Optional[float] = None,
    ) -> FanoutCache: ...
    @property
    def directory(self) -> str:
        """The root directory: the one given to the constructor, or its
        `diskcache-oxide-format-N` subdirectory when the given one holds another format."""
    @property
    def timeout(self) -> float:
        """Seconds a call waits for a lock or a pending fork before raising `Timeout`."""
    @property
    def shards(self) -> int:
        """How many shards the root has."""
    @property
    def size_limit(self) -> int:
        """The disk budget in bytes: the sum of every shard's."""
    @property
    def cull_limit(self) -> int:
        """The most entries a single `set()` evicts from its shard when that shard is over its share.

        Shard 0's value: every shard's only while they were all created, and last set, under the same settings.
        """
    @property
    def eviction_policy(self) -> Literal['least-recently-stored', 'none']:
        """Shard 0's eviction policy, as for `cull_limit`."""
    @property
    def compress(self) -> int:
        """Shard 0's compression level, as for `cull_limit`."""
    @property
    def compress_all(self) -> bool:
        """Shard 0's `compress_all`, as for `cull_limit`."""
    @property
    def enabled(self) -> bool:
        """Always True for a real cache; False for a `NullCache`."""
    def shard_of(self, key: Key) -> int:
        """The shard `key` lives in, from 0 to `shards - 1`: the same in every process and release.

        Examples:
            ```python
            cache.shard_of('user:42') == cache.shard_of('user:42:profile')   # usually False: no grouping by prefix
            ```
        """
    def transact(self, *, key: Key, retry: bool = False) -> Transaction[FanoutCache]:
        """A write transaction on the shard `key` lives in, for `with cache.transact(key='total') as tx:`.

        It is `Cache.transact()` on that one shard: `tx` is this FanoutCache, calls on this thread
        inside the block for keys on that shard run in the transaction (through any handle on the
        root), it commits when the block exits and rolls back if the block raises, and a nested
        `transact` for a key on the same shard joins it. Other threads' and processes' writes to that
        shard wait for it; the other shards are not locked.

        Inside the block, a call on this thread for a key on any other shard raises `ValueError`,
        reads included, through any handle on the root, and so does a `transact` for a key on
        another shard (its writes could not be in the transaction). Use `shard_of` to check that keys
        share a shard. Calls over every shard raise `ValueError` on this thread inside the block
        too: `len()`, `volume()`, `iter()`, `iterkeys()` (and `next()` on an iterator made before
        the block), `clear()`, `expire()`, `cull()` and `checkpoint()`. They would run inside the
        transaction on its shard and outside it on the others.

        The check costs one atomic load while no transaction is open anywhere in the process; while
        one is (any thread's, any cache's), keyed calls, calls over every shard and iterator `next()`s also
        look at each shard that holds one.

        As on `Cache`, a transaction belongs to a thread, not an asyncio task, a block that didn't
        commit raises `TransactionAborted` at its exit, and under `durable=True` a failure to begin,
        or inside the block, raises.

        Args:
            key: Keyword-only. Any key on the shard to hold; it needn't exist.
            retry: As for `Cache.transact()`.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Raises:
            TypeError: `key` isn't a key type, or `retry` isn't a `bool`.

        Examples:
            ```python
            with cache.transact(key='totals:2026-11') as tx:
                n = tx.get('totals:2026-11', 0)
                tx.set('totals:2026-11', n + 1)
            ```
        """
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any:
        """As `Cache.get`, on the key's shard."""
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[False] = False,
        expire_time: Literal[True],
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Optional[float], Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def get(
        self,
        key: Key,
        default: Any = None,
        *,
        read: Literal[True],
        expire_time: Literal[True],
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Optional[float], Key]: ...
    def read(self, key: Key, *, retry: bool = False) -> ValueReader:
        """As `Cache.read`, on the key's shard."""
    def set(
        self,
        key: Key,
        value: Any,
        expire: Optional[float] = None,
        *,
        read: bool = False,
        tag: Key = None,
        retry: bool = False,
        compress: Optional[int | bool] = None,
    ) -> bool:
        """As `Cache.set`, on the key's shard."""
    def add(
        self,
        key: Key,
        value: Any,
        expire: Optional[float] = None,
        *,
        read: bool = False,
        tag: Key = None,
        retry: bool = False,
        compress: Optional[int | bool] = None,
    ) -> bool:
        """As `Cache.add`, on the key's shard: atomic across threads and processes."""
    def delete(self, key: Key, *, retry: bool = False) -> bool:
        """As `Cache.delete`, on the key's shard."""
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[False] = False,
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> Any:
        """As `Cache.pop`, on the key's shard."""
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[True],
        tag: Literal[False] = False,
        retry: bool = False,
    ) -> tuple[Any, Optional[float]]: ...
    @overload
    def pop(
        self,
        key: Key,
        default: Any = None,
        *,
        expire_time: Literal[False] = False,
        tag: Literal[True],
        retry: bool = False,
    ) -> tuple[Any, Key]: ...
    @overload
    def pop(
        self, key: Key, default: Any = None, *, expire_time: Literal[True], tag: Literal[True], retry: bool = False
    ) -> tuple[Any, Optional[float], Key]: ...
    def touch(self, key: Key, expire: Optional[float] = None, *, retry: bool = False) -> bool:
        """As `Cache.touch`, on the key's shard."""
    def incr(self, key: Key, delta: float = ..., default: Optional[float] = ..., *, retry: bool = False) -> int | float:
        """As `Cache.incr`, on the key's shard: atomic across threads and processes."""
    def decr(self, key: Key, delta: float = ..., default: Optional[float] = ..., *, retry: bool = False) -> int | float:
        """As `Cache.decr`, on the key's shard."""
    def volume(self) -> int:
        """The total disk use in bytes of every shard (databases plus value files).

        Raises on any shard's failure, under `durable=True` too.
        """
    def expire(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every expired entry from every shard, and its value file, as `Cache.expire` does.

        Args:
            timeout: Seconds the whole call may spend waiting for write locks (another thread's or
                another process's) or a pending fork, across every shard, for this call only (default:
                the cache's `timeout`). It bounds waiting, not work: a chunk already running finishes,
                and once it's spent, each remaining chunk still gets one try with no wait, so shards no
                one else is writing are all done even at a short timeout.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Raises:
            Timeout: Some shard stayed locked past `timeout`; the others were still done. It carries
                `removed` and `failed_shards` (see the class docs), as any failure here does, under
                `durable=True` too.

        Examples:
            ```python
            try:
                cache.expire(timeout=5.0)
            except Timeout as exc:
                exc.failed_shards, exc.removed   # which shards were skipped, and how many entries went anyway
            ```
        """
    def clear(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every entry that existed when the call started, from every shard.

        Every shard's starting point is taken before anything is removed, so writes that land while
        it runs, on any shard, are kept, as on `Cache.clear`.

        Args:
            timeout: As for `expire`: one budget for the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Raises:
            Timeout: As for `expire`, with `removed` and `failed_shards`.
        """
    def evict(self, tag: Key, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove every entry tagged `tag` that existed when the call started, from every shard, as
        `Cache.evict`.

        Args:
            tag: The tag.
            timeout: As for `expire`: one budget for the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Raises:
            TypeError: `tag` isn't a key type.
            Timeout: As for `expire`, with `removed` and `failed_shards`.
        """
    def cull(self, *, timeout: Optional[float] = None, retry: bool = False) -> int:
        """Remove expired entries, then evict the least recently stored from each shard until it's
        under its share of `size_limit`.

        Args:
            timeout: As for `expire`: one budget for the whole call.
            retry: On a `Timeout`, try again until the call gets through, each round with the
                whole `timeout`, a `durable=True` handle included. Only `Timeout` is retried.

        Returns:
            How many entries were removed.

        Raises:
            Timeout: As for `expire`, with `removed` and `failed_shards`.
        """
    def checkpoint(self, *, timeout: Optional[float] = None) -> bool:
        """Checkpoint every shard's write-ahead log and truncate it to zero, as `Cache.checkpoint` does.

        Args:
            timeout: Seconds to keep retrying busy shards, for the whole call (default: the cache's
                `timeout`). A shard reached after it's spent still gets one try.

        Returns:
            True if every shard's log was reset, False if readers or writers in other processes, or
            a pending fork, kept any of them busy.

        Raises:
            OSError: A real error, such as a full disk, on some shard, raised after every shard was
                tried. It carries `failed_shards` (see the class docs).
        """
    def memoize(
        self,
        name: Optional[str] = None,
        typed: bool = False,
        expire: Optional[float] = None,
        tag: Key = None,
        ignore: Iterable[int | str] = (),
    ) -> Memoizer:
        """Return a decorator that caches the function's results in this cache, as diskcache's `memoize`.

        A call's key is `(name,) + args + (None,)` and then each keyword argument's name and value,
        sorted by name, where `name` defaults to the function's module and qualified name: the same
        tuple diskcache builds, which `wrapper.__cache_key__(*args, **kwargs)` returns. Arguments
        aren't bound to the signature, so `f(1, 2)` and `f(1, b=2)` are two entries. A miss runs the
        function and stores its result (`None` included; an exception stores nothing); reads and
        writes pass `retry=True`. Call it: `@cache.memoize()`, not `@cache.memoize`.

        Args:
            name: The key's first element, in place of the function's qualified name.
            typed: Also key on each argument's type, as `'module.qualname'` (D-045), so `f(1)` and
                `f(1.0)` are two entries.
            expire: Seconds until a stored result expires; `None` never. Zero or negative never
                stores, as in diskcache.
            tag: The tag every stored result gets, for `evict(tag)`: a key type, checked here.
            ignore: Positions and keyword names left out of the key.

        Raises:
            TypeError: `name` is callable (the decorator was used without parentheses), `tag` isn't
                a key type, the function is `async def`, or, at a call, an argument isn't a key type (D-048).
            ValueError: at a call, an argument is a NaN or a tuple nested too deep (D-048).

        Examples:
            ```python
            @cache.memoize(expire=300)
            def episode(number: int) -> dict:
                return load_episode(number)

            cache.delete(episode.__cache_key__(42))  # forget one call
            ```
        """
    def remove_old_formats(self) -> list[str]:
        """As `Cache.remove_old_formats()`, for this cache's root directory: an older format's
        FanoutCache there goes as a whole, its shards highest first and the manifest last."""
    def check(self, fix: bool = False, retry: bool = False) -> list[warnings.WarningMessage]:
        """Check the database and the value files against each other, as diskcache's `check()`.

        Reports, as a list of `warnings.WarningMessage` (nothing is issued through `warnings`): lines
        of SQLite's `integrity_check`; a spilled entry whose value file is missing or the wrong size
        (`file not found: ...`, `wrong file size: ...`); a file in a value folder, or the cache
        directory, that no entry names and that is over an hour old (`unknown file: ...`, an
        `UnknownFileWarning`; a younger one may be a writer's in flight); an entry with a column of
        the wrong SQLite type, as a damaged page leaves it (`damaged row N: its COLUMN is stored as
        TYPE`); an entry whose key or tag can't be read (`damaged row N: its key can't be read
        (WHY)`, or `its tag`), which for a key whose bytes don't parse makes iteration raise
        `CorruptKeyError` until it's removed; in a
        `FanoutCache`, an entry in a shard its key doesn't hash to, which no lookup finds
        (`misplaced row N: ...`); a stored total or next sequence number that is damaged the same
        way (`damaged cache state: its COLUMN is stored as TYPE`); and stored totals that don't
        match the rows. A damaged key that still reads as some other key can't be told from a
        real one. Empty
        value folders aren't reported: they're normal on an open cache. Runs in short steps, so
        writers and forks aren't held up, apart from `integrity_check`, `VACUUM` and the index
        rebuild.

        Args:
            fix: Also repair: if `integrity_check` found anything, rebuild the indexes from the
                table first (`REINDEX`, under the write lock; reported as `indexes rebuilt from the
                table`; when damage left two entries with one key it can't be done, which is reported
                as `the indexes couldn't be rebuilt, so nothing was repaired: WHY`, and the rest of
                the call then only reports); remove an entry whose file is missing or the wrong
                size, with a damaged column (it reads as a miss, or raises), with a key or tag that
                can't be read, or in the wrong shard; remove unknown files in value folders
                (never elsewhere; each under the write lock, so it waits for an open transaction, whose
                uncommitted entry may be the one naming the file), sweep empty value folders, correct
                the totals, then `VACUUM` and checkpoint. `VACUUM` writes the
                whole database through the write-ahead log and needs a temporary copy of it in
                `SQLITE_TMPDIR`, `TMPDIR` or `/tmp`; forks and writers wait for it.
            retry: On a `Timeout`, start again until it gets through.

        Raises:
            RuntimeError: Inside this thread's own `transact()` block.
            Timeout: A step waited longer than `timeout` (and `retry` is False): with `fix`, that
                includes a transaction held open elsewhere for the whole of it.
        """
    def maintenance_stats(self) -> MaintenanceStats:
        """How background maintenance has gone on this cache in this process (see
        `maintenance_interval`): its interval in seconds (0 when off here, or closed), the turns that
        ran, the entries they removed, failures, and the last failure's message. A failure is also
        logged once per streak, as a WARNING on the `diskcache_oxide` logger, by the next single-key
        call on the cache (`get`, `set`, `incr` and the like); a cache nobody calls shows it here
        only. A thread that couldn't be started counts as failures too. On a `FanoutCache`, every
        shard's counts summed, the largest interval, and the last error of the first shard, in shard
        order, that has one."""
    def stats(self, enable: bool = True, reset: bool = False) -> tuple[int, int]:
        """`(hits, misses)` of `get` and `cache[key]` in this process, as diskcache's `stats()`.

        Returns the counts as they were, then resets them if `reset`, then turns counting on or off
        with `enable` (off by default). Counted per process and in memory, never in the database, so
        a read never writes: other processes' lookups aren't included, the counts start from zero
        when the process (or a forked child) starts, and every handle on one directory in a process
        shares them. `in`, `pop` and iteration don't count; a durable outage answered as a miss
        counts as nothing. A `FanoutCache` sums its shards.

        Raises:
            ForkedInsideTransactionError: This process is a child that a fork left unable to use this
                cache (D-020).
        """
    @property
    def durable(self) -> bool:
        """True for a `durable=True` handle."""
    @overload
    def reset(self, key: Literal['size_limit', 'cull_limit', 'compress'], value: Any = ..., update: bool = True) -> int:
        """Read `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored
        now, or persist a new value and return it.

        Args:
            key: `'size_limit'`, `'cull_limit'`, `'eviction_policy'`, `'compress'` or `'compress_all'`.
            value: The new value, checked as the constructor checks it; leave it out (or pass
                `ENOVAL`) to read. On a `FanoutCache` a `size_limit` is a total, split across the shards.
            update: Must be True: there's no SQLite pragma to skip (diskcache's `update=False`).

        Returns:
            The setting: an `int` for a limit or for `compress` (the level, 0 for none), the
            policy's name for `eviction_policy`, a `bool` for `compress_all`.

        Raises:
            ValueError: Another key, `update=False`, or a value the constructor would refuse.
            TypeError: A limit that isn't an `int`, a policy that isn't a `str`, a `compress` that
                isn't an `int` or a `bool`, or a `compress_all` that isn't a `bool`.
        """
    @overload
    def reset(
        self,
        key: Literal['eviction_policy'],
        value: Any = ...,
        update: bool = True,
    ) -> Literal['least-recently-stored', 'none']: ...
    @overload
    def reset(self, key: Literal['compress_all'], value: Any = ..., update: bool = True) -> bool: ...
    @overload
    def reset(self, key: str, value: Any = ..., update: bool = True) -> int | str: ...
    def __reversed__(self) -> Iterator[Key]:
        """Keys in insertion order backwards, newest first (a `FanoutCache`: the last shard first)."""
    @overload
    def iterkeys(self, *, prefix: str, reverse: bool = False) -> Iterator[str]:
        """Iterate over keys in sorted order, optionally only those starting with `prefix`.

        The same order `Cache.iterkeys` gives for the same keys (code-point order, like `sorted()`):
        a merge of every shard's sorted keys. Each shard keeps a small page of keys buffered, so the
        first `next()` reads every shard once, and later ones read a shard only when its page runs
        out. No connection or lock is held between `next()` calls. As on `Cache`, it isn't a
        snapshot: a key stored or deleted while it runs may or may not be yielded, but none is
        yielded twice and the order holds. Expired entries are skipped, as on `Cache`. `next()`
        raises `ValueError` while another thread is inside it.

        Args:
            prefix: Only yield keys that start with this string.
            reverse: Yield keys in descending order.

        Raises:
            Timeout: A shard stayed locked, or a fork stayed pending, for longer than `timeout`
                during one `next()` (which shares that one budget across the shards it reads).
        """
    @overload
    def iterkeys(self, *, prefix: None = None, reverse: bool = False) -> Iterator[Key]: ...
    def __iter__(self) -> Iterator[Key]:
        """Iterate over every key once: shard 0's in insertion order, then shard 1's, and so on.

        That isn't the order keys were stored in across the cache. Each shard's walk covers the entries
        there when the walk reached it, as `Cache.__iter__` does. Otherwise as `iterkeys()`.
        """
    def close(self, *, checkpoint: bool = True) -> None:
        """Close this handle on every shard, as `Cache.close()` does for one.

        The whole close shares one budget: the checkpoints share at most 1 second, and behind a fork
        that stays stuck every release together waits at most 1 second more. It never raises. Using
        the cache again reopens the shards it touches.

        Args:
            checkpoint: Checkpoint each shard's write-ahead log first, as `Cache.close` does.
        """
    def durable_stats(self) -> DurableStats:
        """Every failure `durable=True` has answered as a miss or False on this handle, all shards
        together.

        `busy` counts by operation the calls a lock or a fork kept waiting past `timeout`; `broken`
        counts everything else the same way: a full disk, an I/O error, a damaged database.
        `lost_deletes` is how many `delete` calls failed in all, each counted under its cause too;
        the entry stays and can be served stale.

        Counted in memory for the life of this object: the counts only go up, are never reset, and
        are kept across `close()` and reuse, so subtract two readings for a rate. Other handles and
        other processes aren't included, except that a forked child starts with its parent's counts
        at the fork. An unpickled cache starts at zero. All zero on a handle without
        `durable=True`, which raises instead.

        Examples:
            ```python
            stats = cache.durable_stats()
            lost = stats['lost_deletes']                   # how many invalidations did we lose?
            damaged = sum(stats['broken'].values())        # anything but a busy lock
            ```
        """
    def _handle_counts(self) -> list[int]:
        """Test hook: how many open handles each shard's store counts, in shard order."""
    def _left_value_files(self) -> list[int]:
        """Test hook: value files each shard's unlinks couldn't remove, in shard order."""
    def __getitem__(self, key: Key, /) -> Any:
        """`cache[key]`, as on `Cache`."""
    def __setitem__(self, key: Key, value: Any, /) -> None:
        """`cache[key] = value`, as on `Cache`."""
    def __delitem__(self, key: Key, /) -> None:
        """`del cache[key]`, as on `Cache`."""
    def __contains__(self, key: object, /) -> bool:
        """`key in cache`, as on `Cache`."""
    def __len__(self) -> int:
        """The number of live entries in every shard: expired ones don't count, as on `Cache`.

        Raises on any shard's failure, under `durable=True` too.
        """
    def __bool__(self) -> bool:
        """Always True, even when empty, so `if cache:` means "caching is on"."""
    def __enter__(self) -> Self:
        """Return the cache, for `with FanoutCache(...) as cache:`."""
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
        /,
    ) -> None:
        """Close the cache, as `close()` does."""

@final
class Transaction[C]:
    """The context manager `Cache.transact()` and `FanoutCache.transact(key=...)` return. It's entered
    once and exited once.

    It may be exited on another thread: that thread commits or rolls back the owner's transaction
    within its `timeout`, and a commit that can't run in time raises `Timeout` and rolls back.

    Examples:
        ```python
        with cache.transact() as tx:   # tx is the cache; the block commits on exit, rolls back on an exception
            tx.set('a', 1)
            tx.set('b', 2)
        ```
    """

    def __enter__(self) -> C:
        """Begin the transaction, or join the one this thread already holds on the directory (for a
        FanoutCache, the key's shard), and return the cache.

        Raises:
            Timeout: The write lock stayed taken, or a fork stayed pending, for longer than
                `timeout` (with `retry=False`).
            TransactionBusy: This thread holds another cache's transaction, and another thread holds
                this one's write lock.
            RuntimeError: It was already entered, or is being entered on another thread, or this
                process is a child that can't use this cache: it was forked inside a transaction on
                it, or from code running inside a call on it.
            ValueError: A FanoutCache's transaction, and this thread holds one on another of the
                root's shards.
        """
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc_value: Optional[BaseException],
        traceback: Optional[TracebackType],
        /,
    ) -> bool:
        """Commit (no exception) or roll back, and return False. A joined transaction's exit does neither.

        With no exception, while another thread is still ending the transaction, it waits up to
        the cache's `timeout` for that end and reports its outcome. With an exception passing it
        returns at once.

        Raises:
            TransactionAborted: With no exception, the transaction didn't commit: another thread
                or an earlier exit ended it, or it was rolled back after an error inside it.
            RuntimeError: It was never entered, or is still being entered on another thread.
            ForkedInsideTransactionError: This process is a child forked while the transaction was
                open: it was inherited across `fork()`, and nothing commits here.
            Timeout: The commit couldn't run within `timeout`; it rolled back. Or another thread's
                end was still running after `timeout`, and whether it committed is unknown.
        """

@final
class TypeRegistry:
    """Types the codecs can store without pickle: per-type `encode` and `decode` functions, or a dataclass's
    fields.

    A registered value is stored as a tagged map, `{"$t:<name>": body}`, in both serializers. Reads look the
    name up in the registry of the reading process: an unregistered name is a `ForeignValueError`, and the row
    is left in place. Nothing is ever imported by name, which is what keeps this safe where pickle isn't.

    `diskcache_oxide.registry` is the process-wide instance, used by every cache; `register_type()` and its
    siblings act on it. A `Cache(types=TypeRegistry())` consults its own registry first, then the global one.

    Examples:
        ```python
        from bson import ObjectId
        import diskcache_oxide

        diskcache_oxide.register_type(ObjectId, name='bson.ObjectId', encode=str, decode=ObjectId)
        diskcache_oxide.register_type(Episode, name='tp.Episode')   # a dataclass: no functions needed

        cache.set('session', {'id': ObjectId(), 'episode': Episode(491, 'Rust and Python')})
        cache.get('session')['id']   # an ObjectId again
        ```
    """

    def __new__(cls) -> TypeRegistry: ...
    def register[T](
        self,
        cls: type[T],
        *,
        name: str,
        encode: Optional[Callable[[T], object]] = None,
        decode: Optional[Callable[[Any], T]] = None,
    ) -> None:
        """Register `cls` under `name`.

        With `encode` and `decode`, `encode(instance)` must return a value the codec can already store
        (registered types included, nested) and `decode(value)` must give the instance back. With neither,
        `cls` must be a dataclass: its `init=True` fields are stored and read back with `getattr`, and it is
        rebuilt with `cls(**fields)`, so defaults and `__post_init__` run. A field removed or made required
        between the write and the read makes that row a `CorruptValueError`.

        Lookup is by exact type: a subclass of a registered class is not registered. Last registration wins,
        by class and by name, so a reloaded module can register its new class object again.

        Args:
            cls: The class. Not one of the codec's own exact types (`str`, `int`, `dict`, `datetime`, ...),
                whose wire form is fixed; their subclasses are fine.
            name: The tag written into every row. Yours, so a class rename never orphans stored rows.
            encode: Instance to a storable value.
            decode: That value back to an instance.

        Raises:
            ValueError: An empty name, or one of the codec's own types.
            TypeError: `cls` isn't a class; only one of `encode`/`decode` was given; neither was given and
                `cls` isn't a dataclass, or is one with an `InitVar` field (the constructor needs it but no
                instance holds it: pass explicit functions).
        """
    def unregister(self, cls: type) -> bool:
        """Remove `cls`'s registration. Returns whether there was one. Rows already written with it become
        `ForeignValueError` on read until it is registered again."""
    def registered(self) -> dict[str, type]:
        """The registrations, as `{name: cls}`."""
    def __len__(self) -> int: ...

registry: TypeRegistry
"""The process-wide `TypeRegistry`, consulted by every cache after the one passed as `types=`."""
