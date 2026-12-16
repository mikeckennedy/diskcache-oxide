"""Values stored from a source and read back as a stream: oxide's side of D-065, D-066 and D-067 (plan 36, step 2).

`tests/conformance/test_read.py` holds what oxide shares with diskcache; this holds what it does differently, and
what diskcache has no word on: threads sharing a reader, a fork, a retry, and the memory a stream needs.
"""

import io
import os
import resource
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from diskcache_oxide import Cache, FanoutCache, NullCache, Timeout, ValueReader, _core

KIB = 1024
MIB = 1024 * 1024
THRESHOLD = 64 * KIB


def value_files(directory: Path) -> list[Path]:
    # Queued unlinks first: a replaced or deleted value's file is the deleter thread's (plan 37, D-070).
    _core._wait_for_deletes(5.0)
    return sorted(directory.rglob('*.val')) + sorted(directory.rglob('*.tmp'))


class Counting(io.RawIOBase):
    """A source that counts how often it is read and can run a hook between chunks."""

    def __init__(self, data: bytes, between: Any = None) -> None:
        self.source = io.BytesIO(data)
        self.reads = 0
        self.between = between

    def readable(self) -> bool:
        return True

    def read(self, size: int = -1) -> bytes:
        self.reads += 1
        if self.between is not None and self.reads > 1:
            self.between()
        return self.source.read(size)


# -- D-065: what a source is ---------------------------------------------------------------------


def test_a_str_or_a_text_file_is_refused_and_nothing_is_stored(tmp_path: Path) -> None:
    text_file = tmp_path / 'notes.txt'
    text_file.write_text('x' * (2 * THRESHOLD))
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', b'before')
        with pytest.raises(TypeError, match='got a str'):
            cache.set('k', 'text', read=True)
        with open(text_file) as source, pytest.raises(TypeError, match='text mode'):
            cache.set('k', source, read=True)
        with pytest.raises(TypeError, match='text mode'):
            cache.set('k', io.StringIO('text'), read=True)
        # A wrong chunk after good ones: the bytes already written go with it.
        with pytest.raises(TypeError, match='got a str'):
            cache.set('k', iter([b'x' * THRESHOLD, b'y' * THRESHOLD, 'oops']), read=True)
        with pytest.raises(TypeError, match='got int'):
            cache.set('k', 5, read=True)
        with pytest.raises(TypeError, match='got int'):
            cache.set('k', iter([1, 2]), read=True)
        with pytest.raises(TypeError):
            cache.add('other', 'text', read=True)
        assert cache.get('k') == b'before'
        assert 'other' not in cache
        assert value_files(tmp_path / 'c') == []
        assert cache.check() == []


@pytest.mark.parametrize('size', [0, 1, THRESHOLD - 1, THRESHOLD, 3 * MIB + 7])
def test_an_iterable_of_chunks_is_a_source(tmp_path: Path, size: int) -> None:
    data = os.urandom(size)
    pieces = [data[i : i + 100_000] for i in range(0, size, 100_000)]

    def generate() -> Any:
        yield from pieces

    with Cache(tmp_path / 'c') as cache:
        for n, source in enumerate((pieces, iter(pieces), generate(), tuple(pieces))):
            assert cache.set(f'k{n}', source, read=True) is True
            assert cache.get(f'k{n}') == data
        # Chunks of every bytes-like kind, and empty ones among them.
        mixed = [b'ab', bytearray(b'cd'), memoryview(b'ef'), b'', bytearray()]
        assert cache.set('mixed', mixed, read=True) is True
        assert cache.get('mixed') == b'abcdef'


def test_a_source_with_only_readinto_is_read(tmp_path: Path) -> None:
    class OnlyReadinto:
        def __init__(self, data: bytes) -> None:
            self.source = io.BytesIO(data)

        def readinto(self, buffer: bytearray) -> int:
            return self.source.readinto(buffer)

    data = os.urandom(2 * MIB + 5)
    with Cache(tmp_path / 'c') as cache:
        assert cache.set('k', OnlyReadinto(data), read=True) is True
        assert cache.get('k') == data


def test_bytes_like_values_are_stored_as_bytes(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        for n, value in enumerate((b'raw', bytearray(b'raw'), memoryview(b'raw'))):
            assert cache.set(f'k{n}', value, read=True) is True
            assert cache.get(f'k{n}') == b'raw'
            assert type(cache.get(f'k{n}')) is bytes


def test_read_is_keyword_only(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache, FanoutCache(tmp_path / 'f', shards=2) as fanout:
        for candidate in (cache, fanout, NullCache()):
            with pytest.raises(TypeError):
                candidate.set('k', io.BytesIO(b'v'), None, True)  # ty: ignore[too-many-positional-arguments]
            with pytest.raises(TypeError):
                candidate.add('k', io.BytesIO(b'v'), None, True)  # ty: ignore[too-many-positional-arguments]
            with pytest.raises(TypeError):
                candidate.get('k', None, True)  # ty: ignore[no-matching-overload]


def test_a_null_cache_checks_its_source_without_reading_it(tmp_path: Path) -> None:
    null = NullCache()
    source = io.BytesIO(b'payload')
    assert null.set('k', source, read=True) is True
    assert null.add('k', source, read=True) is True
    assert source.tell() == 0, 'a NullCache read its source'
    assert null.set('k', iter([b'a']), read=True) is True
    assert null.set('k', b'raw', read=True) is True
    for bad in ('text', io.StringIO('text'), 5):
        with pytest.raises(TypeError):
            null.set('k', bad, read=True)
        with pytest.raises(TypeError):
            null.add('k', bad, read=True)
    assert null.get('k', 'default', read=True) == 'default'
    assert null.get('k', read=True, expire_time=True, tag=True) == (None, None, None)
    with pytest.raises(KeyError):
        null.read('k')


# -- D-066: what read() returns -------------------------------------------------------------------


def test_read_returns_a_reader_for_a_small_bytes_value(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('small', b'short bytes')
        cache.set('empty', b'')
        for key, expected in (('small', b'short bytes'), ('empty', b'')):
            with cache.read(key) as reader:
                assert isinstance(reader, ValueReader)
                assert len(reader) == len(expected)
                assert reader.read() == expected
            with cache.get(key, read=True) as reader:
                assert reader.read() == expected
        assert value_files(tmp_path / 'c') == [], 'a small value needs no file, and its reader no descriptor'


@pytest.mark.parametrize('value', ['text', 5, 2.5, None, [1, 2], {'a': 1}, True])
def test_read_of_a_value_that_isnt_bytes_raises_type_error(tmp_path: Path, value: Any) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', value)
        with pytest.raises(TypeError, match='bytes value'):
            cache.read('k')
        with pytest.raises(TypeError, match='bytes value'):
            cache.get('k', read=True)
        assert cache.get('k') == value, 'the refusal harmed the value'
        # A large value of another type lives in a file too, and is refused the same way.
        cache.set('big', 'x' * (2 * THRESHOLD))
        with pytest.raises(TypeError, match='a str'):
            cache.read('big')


@pytest.mark.parametrize('size', [100, THRESHOLD + 1000])
def test_a_reader_reads_seeks_and_iterates_like_a_binary_file(tmp_path: Path, size: int) -> None:
    data = os.urandom(size)
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', data)
        with cache.read('k') as reader:
            assert (reader.readable(), reader.seekable(), reader.writable(), reader.closed) == (
                True,
                True,
                False,
                False,
            )
            assert reader.tell() == 0
            assert reader.read(10) == data[:10]
            assert reader.read1(5) == data[10:15]
            assert reader.tell() == 15
            assert reader.read(0) == b''
            assert reader.seek(40) == 40
            assert reader.read(7) == data[40:47]
            assert reader.seek(-3, 1) == 44
            assert reader.seek(-20, 2) == size - 20
            assert reader.read(1000) == data[-20:], 'fewer bytes than asked only at the end'
            assert reader.read() == b'' and reader.read(5) == b''
            assert reader.seek(size + 50) == size + 50, 'a seek past the end is allowed, as on a file'
            assert reader.read() == b''
            with pytest.raises(ValueError, match='negative'):
                reader.seek(-1)
            with pytest.raises(ValueError, match='whence'):
                reader.seek(0, 3)

            reader.seek(0)
            target = bytearray(30)
            assert reader.readinto(target) == 30
            assert bytes(target) == data[:30]
            reader.seek(-10, 2)
            target = bytearray(b'.' * 30)
            assert reader.readinto(target) == 10
            assert bytes(target) == data[-10:] + b'.' * 20, 'the rest of the buffer is left alone'
            with pytest.raises(TypeError):
                reader.readinto(b'read-only')

            reader.seek(0)
            assert reader.readall() == data
            reader.seek(0)
            assert reader.read(-1) == data
            reader.seek(0)
            assert reader.read(None) == data
            assert not hasattr(reader, 'name') and not hasattr(reader, 'fileno')
        assert reader.closed


def test_iterating_a_reader_yields_chunks_of_a_mebibyte(tmp_path: Path) -> None:
    data = os.urandom(2 * MIB + 123)
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', data)
        with cache.read('k') as reader:
            chunks = list(reader)
        assert [len(chunk) for chunk in chunks] == [MIB, MIB, 123]
        assert b''.join(chunks) == data
        cache.set('empty', b'')
        assert list(cache.read('empty')) == []


def test_a_closed_reader_raises_value_error(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', os.urandom(THRESHOLD))
        reader = cache.read('k')
        reader.close()
        reader.close()
        assert reader.closed
        calls = (
            lambda: reader.read(),
            lambda: reader.read1(),
            lambda: reader.readall(),
            lambda: reader.readinto(bytearray(4)),
            lambda: reader.seek(0),
            lambda: reader.tell(),
            lambda: reader.seekable(),
            lambda: next(reader),
            lambda: iter(reader),
            lambda: reader.__enter__(),
        )
        for call in calls:
            with pytest.raises(ValueError, match='closed'):
                call()
        assert 'closed' in repr(reader)


@pytest.mark.parametrize('change', ['overwrite', 'delete', 'clear', 'evict', 'pop'])
def test_a_reader_keeps_the_version_it_opened(tmp_path: Path, change: str) -> None:
    if sys.platform == 'win32' and change != 'overwrite':
        pytest.skip('covered by the Windows run: a held reader leaves a delete-pending name')
    old = os.urandom(300_000)
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', io.BytesIO(old), read=True, tag='t')
        reader = cache.read('k')
        assert reader.read(1000) == old[:1000]
        if change == 'overwrite':
            cache.set('k', io.BytesIO(os.urandom(300_000)), read=True)
        elif change == 'delete':
            cache.delete('k')
        elif change == 'clear':
            cache.clear()
        elif change == 'evict':
            cache.evict('t')
        else:
            assert cache.pop('k') == old
        assert reader.read() == old[1000:]
        reader.close()
        assert cache.check() == []
        assert len(value_files(tmp_path / 'c')) == (1 if change == 'overwrite' else 0)


def test_threads_sharing_a_reader_each_get_their_own_pieces(tmp_path: Path) -> None:
    data = os.urandom(4 * MIB)
    piece = 4096
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', data)
        reader = cache.read('k')
        got: list[list[bytes]] = [[] for _ in range(8)]
        start = threading.Barrier(8)

        def take(n: int) -> None:
            start.wait()
            while chunk := reader.read(piece):
                got[n].append(chunk)

        threads = [threading.Thread(target=take, args=(n,)) for n in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(60)
            assert not thread.is_alive(), 'a thread sharing a reader hung'
        reader.close()
    pieces = [chunk for mine in got for chunk in mine]
    assert all(len(chunk) == piece for chunk in pieces)
    assert len(pieces) == len(data) // piece
    # Each piece is a distinct aligned block of the value: none twice, none missing.
    expected = {data[i : i + piece] for i in range(0, len(data), piece)}
    assert set(pieces) == expected


# The harness's setproctitle runs a thread on macOS; the library's own threads stop for a fork (test_maintenance.py).
@pytest.mark.filterwarnings(r'ignore:This process .* is multi-threaded:DeprecationWarning')
@pytest.mark.skipif(not hasattr(os, 'fork'), reason='needs fork()')
def test_a_reader_opened_before_a_fork_is_refused_in_the_child(tmp_path: Path) -> None:
    data = os.urandom(2 * THRESHOLD)
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', data)
        reader = cache.read('k')
        assert reader.read(100) == data[:100]
        pid = os.fork()
        if pid == 0:
            code = 1
            try:
                try:
                    reader.read(10)
                except RuntimeError:
                    reader.close()  # Does nothing, and must not raise.
                    # The child opens its own, from the start.
                    with cache.read('k') as mine:
                        code = 0 if mine.read() == data else 3
                else:
                    code = 2
            finally:
                os._exit(code)
        _, status = os.waitpid(pid, 0)
        assert os.waitstatus_to_exitcode(status) == 0, '1: crashed, 2: the read worked, 3: wrong bytes from its own'
        # The parent's position is its own.
        assert reader.read() == data[100:]
        reader.close()


def test_a_reader_outlives_its_cache(tmp_path: Path) -> None:
    data = os.urandom(3 * THRESHOLD)
    cache = Cache(tmp_path / 'c')
    cache.set('big', data)
    cache.set('small', b'tiny')
    big, small = cache.read('big'), cache.read('small')
    cache.close()
    assert big.read() == data
    assert small.read() == b'tiny'
    big.close()
    small.close()
    # And a closed handle used again reopens, for streams as for anything else.
    assert cache.set('again', io.BytesIO(data), read=True) is True
    assert cache.read('again').read() == data
    cache.close()


def test_a_fanout_cache_streams_on_the_keys_shard(tmp_path: Path) -> None:
    with FanoutCache(tmp_path / 'f', shards=4) as fanout:
        values = {f'k{n}': os.urandom(THRESHOLD + n) for n in range(16)}
        for key, data in values.items():
            assert fanout.set(key, io.BytesIO(data), read=True, expire=100, tag='t') is True
        for key, data in values.items():
            assert fanout.get(key) == data
            with fanout.read(key, retry=True) as reader:
                assert reader.read() == data
            reader, expire_time, tag = fanout.get(key, read=True, expire_time=True, tag=True)
            assert (reader.read(), tag) == (data, 't') and expire_time is not None
            reader.close()
        assert fanout.add('k0', io.BytesIO(b'no'), read=True) is False
        assert fanout.add('new', iter([b'yes']), read=True) is True
        assert fanout.get('missing', 'default', read=True) == 'default'
        with pytest.raises(KeyError):
            fanout.read('missing')
        assert fanout.check() == []


def test_get_read_answers_a_miss_with_the_default_in_every_shape(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        assert cache.get('missing', read=True) is None
        assert cache.get('missing', 'd', read=True) == 'd'
        assert cache.get('missing', 'd', read=True, expire_time=True) == ('d', None)
        assert cache.get('missing', 'd', read=True, tag=True) == ('d', None)
        assert cache.get('missing', 'd', read=True, expire_time=True, tag=True) == ('d', None, None)
        with pytest.raises(KeyError) as missing:
            cache.read('missing')
        assert missing.value.args == ('missing',)
        cache.set('gone', b'v', expire=-1)
        with pytest.raises(KeyError):
            cache.read('gone')


def test_a_streamed_read_counts_in_the_statistics(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.stats(enable=True)
        cache.set('k', b'v')
        cache.read('k').close()
        cache.get('k', read=True).close()
        assert cache.get('missing', read=True) is None
        with pytest.raises(KeyError):
            cache.read('missing')
        assert cache.stats() == (2, 2)


# -- D-067: the source is read outside every lock -------------------------------------------------


def test_expire_counts_from_the_commit(tmp_path: Path) -> None:
    now = [1000.0]
    with Cache(tmp_path / 'c', clock=lambda: now[0]) as cache:
        # The source takes 500 seconds to deliver.
        source = Counting(os.urandom(2 * MIB), between=lambda: now.__setitem__(0, 1500.0))
        assert cache.set('k', source, read=True, expire=600) is True
        _, expire_time = cache.get('k', expire_time=True)
        assert expire_time == 2100.0, 'the expiry counted from the call, not from the commit'
        now[0] = 2099.0
        assert 'k' in cache
        now[0] = 2100.0
        assert 'k' not in cache


def test_read_true_inside_a_transaction_is_refused_with_the_source_unread(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache, Cache(tmp_path / 'other') as other:
        source = Counting(b'x' * (2 * THRESHOLD))
        with cache.transact():
            with pytest.raises(RuntimeError, match='transaction'):
                cache.set('k', source, read=True)
            with pytest.raises(RuntimeError, match='transaction'):
                cache.add('k', source, read=True)
            assert source.reads == 0, 'the source was read before the refusal'
            # `bytes` is no source: it is an ordinary write, inside the transaction.
            assert cache.set('plain', b'ok', read=True) is True
            # Another cache isn't this transaction's.
            assert other.set('k', io.BytesIO(b'elsewhere'), read=True) is True
        assert 'k' not in cache
        assert cache.get('plain') == b'ok'
        assert other.get('k') == b'elsewhere'
        assert value_files(tmp_path / 'c') == []

    with FanoutCache(tmp_path / 'f', shards=4) as fanout:
        source = Counting(b'x' * (2 * THRESHOLD))
        with fanout.transact(key='k'), pytest.raises(RuntimeError, match='transaction'):
            fanout.set('k', source, read=True)
        assert source.reads == 0


@pytest.mark.parametrize('size', [100, 3 * THRESHOLD])
def test_a_retried_streamed_write_reads_its_source_once(tmp_path: Path, size: int) -> None:
    data = os.urandom(size)
    holding, release = threading.Event(), threading.Event()

    def hold() -> None:
        with Cache(tmp_path / 'c') as holder, holder.transact():
            holding.set()
            release.wait(30)

    holder = threading.Thread(target=hold)
    holder.start()
    try:
        assert holding.wait(30)
        with Cache(tmp_path / 'c', timeout=0.05) as cache:
            # Without retry: the lock outlasts the timeout, the source is spent, and nothing is left behind.
            spent = Counting(data)
            with pytest.raises(Timeout):
                cache.set('k', spent, read=True)
            assert spent.source.read() == b'', 'the source should have been read to its end before the commit'
            assert value_files(tmp_path / 'c') == [], 'a streamed write that timed out left its file'

            source = Counting(data)
            threading.Timer(0.4, release.set).start()
            started = time.monotonic()
            assert cache.set('k', source, read=True, retry=True) is True
            assert time.monotonic() - started > 0.2, 'the write never had to retry'
            # One pass over the source: its chunks, then the empty read that ends it.
            assert source.reads == -(-size // MIB) + 1
            assert cache.get('k') == data
            assert len(value_files(tmp_path / 'c')) == (1 if size >= THRESHOLD else 0)
            assert cache.check() == []
    finally:
        release.set()
        holder.join(30)


def test_a_durable_cache_answers_a_streamed_write_that_cant_commit(tmp_path: Path) -> None:
    """`durable=True` turns the commit's timeout into `False`, as for any write; a wrong source still raises."""
    data = os.urandom(3 * THRESHOLD)
    holding, release = threading.Event(), threading.Event()

    def hold() -> None:
        with Cache(tmp_path / 'c') as holder, holder.transact():
            holding.set()
            release.wait(30)

    holder = threading.Thread(target=hold)
    holder.start()
    try:
        assert holding.wait(30)
        with Cache(tmp_path / 'c', timeout=0.05, durable=True) as cache:
            assert cache.set('k', io.BytesIO(data), read=True) is False
            assert cache.add('k', iter([data]), read=True) is False
            assert value_files(tmp_path / 'c') == [], 'a streamed write that was answered left its file'
            with pytest.raises(TypeError):
                cache.set('k', 'text', read=True)
            with pytest.raises(TypeError):
                cache.set('k', iter([data, 'oops']), read=True)
            assert value_files(tmp_path / 'c') == []
            release.set()
            holder.join(30)
            assert cache.set('k', io.BytesIO(data), read=True) is True
            with cache.read('k') as reader:
                assert reader.read() == data
            with pytest.raises(KeyError):
                cache.read('missing')
    finally:
        release.set()
        holder.join(30)


def test_a_small_stream_is_stored_inline_and_a_large_one_in_a_file(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('small', io.BytesIO(os.urandom(THRESHOLD - 1)), read=True)
        assert value_files(tmp_path / 'c') == []
        cache.set('large', io.BytesIO(os.urandom(THRESHOLD)), read=True)
        assert len(value_files(tmp_path / 'c')) == 1
        assert cache.volume() > THRESHOLD
        assert cache.check() == []


def test_a_source_that_fails_part_way_leaves_nothing(tmp_path: Path) -> None:
    def failing() -> Any:
        yield b'x' * THRESHOLD
        yield b'y' * THRESHOLD
        raise OSError('the download dropped')

    with Cache(tmp_path / 'c') as cache:
        cache.set('k', b'before')
        with pytest.raises(OSError, match='the download dropped'):
            cache.set('k', failing(), read=True)
        with pytest.raises(KeyboardInterrupt):
            cache.set(
                'k', Counting(b'z' * (3 * MIB), between=lambda: (_ for _ in ()).throw(KeyboardInterrupt)), read=True
            )
        assert cache.get('k') == b'before'
        assert value_files(tmp_path / 'c') == []
        assert cache.check() == []


def test_a_streamed_add_only_stores_a_missing_key(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        first, second = os.urandom(2 * THRESHOLD), os.urandom(2 * THRESHOLD)
        assert cache.add('k', io.BytesIO(first), read=True, tag='one') is True
        loser = io.BytesIO(second)
        assert cache.add('k', loser, read=True, tag='two') is False
        assert loser.read() == b'', 'the source is read to its end before the key is checked'
        assert cache.get('k', tag=True) == (first, 'one')
        assert len(value_files(tmp_path / 'c')) == 1, "the loser's file was left"
        assert cache.check() == []


# -- the point of it: memory ----------------------------------------------------------------------

MEMORY_PROBE = """
import os, resource, sys
from diskcache_oxide import Cache

def peak() -> int:
    if sys.platform == 'darwin':
        return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # On Linux ru_maxrss carries the parent's peak across fork and exec (a child of a 400 MiB pytest
    # starts at 400 MiB), so read this process's own high-water mark.
    with open('/proc/self/status') as status:
        return next(int(line.split()[1]) for line in status if line.startswith('VmHWM:')) * 1024

directory, source, op, size = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
cache = Cache(directory, size_limit=4 * size)
warm = bytearray(8 * 1024 * 1024)  # Touch some memory first, so the allocator's own growth is behind us.
del warm
before = peak()
if op == 'set':
    with open(source, 'rb') as file:
        cache.set('k', file, read=True)
elif op == 'read':
    with cache.read('k') as reader:
        total = sum(len(chunk) for chunk in reader)
    assert total == size, total
elif op == 'get':
    value = cache.get('k')
    assert len(value) == size
print(peak() - before)
"""


@pytest.mark.skipif(sys.platform == 'win32', reason='ru_maxrss is POSIX')
def test_a_stream_needs_memory_that_doesnt_grow_with_the_value_and_a_get_holds_it_once(tmp_path: Path) -> None:
    """The peak RSS of a fresh process, as `bench/large_values.py` measures it: a Rust buffer is invisible to
    `tracemalloc`, and SQLite's counters (`test_memory.py`) see neither it nor a `bytes`."""
    size = 96 * MIB
    source = tmp_path / 'source.bin'
    with open(source, 'wb') as out:
        for _ in range(size // MIB):
            out.write(os.urandom(MIB))

    def growth(op: str) -> int:
        result = subprocess.run(
            [sys.executable, '-c', MEMORY_PROBE, str(tmp_path / 'c'), str(source), op, str(size)],
            capture_output=True,
            text=True,
            check=True,
            timeout=300,
        )
        return int(result.stdout.strip())

    assert resource.getrusage(resource.RUSAGE_SELF).ru_maxrss > 0
    wrote, read, got = growth('set'), growth('read'), growth('get')
    # Measured 1.2 MiB and 2.1 MiB (plan 35); the value is 96 MiB. A bound of a sixth of it leaves room for
    # allocator noise and still fails at once if either side ever holds the whole value.
    assert wrote < size // 6, f'a streamed write grew the process by {wrote / MIB:.1f} MiB'
    assert read < size // 6, f'a streamed read grew the process by {read / MIB:.1f} MiB'
    # An ordinary `get` holds the value once: it is read straight into the `bytes` it returns (it was twice,
    # a buffer and then the copy, before 0.6.10).
    # The floor allows for the probe's 8 MiB of warm-up: Linux gives it back, so the value's first 8 MiB
    # don't raise the peak (88 MiB and 90 MiB measured there).
    assert size - 16 * MIB <= got < size + size // 4, (
        f'a get of a {size // MIB} MiB value grew the process by {got / MIB:.1f} MiB'
    )
