"""The hard cases for streamed and compressed values (plan 36, step 5): a writer killed at each point of a
stream, forks inside a source and under a reader, sources that stall or go wrong part way, every way a value
can go while a reader is open on it, the descriptor limit, a file-size limit standing in for a full disk, and
a value bigger than the cache.

Each case runs for a value stored as it is (random bytes, which never shrink) and for one stored compressed
(text). The rule they all check: a key holds its old value or its new one, a row never names a file that
isn't there, and what a dead or failed writer leaves is a `.tmp` that the sweep takes.
"""

import io
import os
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from diskcache_oxide import Cache, FanoutCache

from .test_compression import MODE_BYTES, MODE_ZSTD_BYTES, lines, query, row
from .test_streaming import KIB, MIB, THRESHOLD, Counting, value_files

posix = pytest.mark.skipif(sys.platform == 'win32', reason='POSIX: fork, signals and resource limits')

KINDS = ['raw', 'compressed']


def value_of(kind: str, size: int = 3 * MIB) -> bytes:
    """`size` bytes that are stored as they are ('raw') or as a zstd frame ('compressed')."""
    return os.urandom(size) if kind == 'raw' else lines(size // 50)[:size]


def mode_of(kind: str) -> int:
    return MODE_BYTES if kind == 'raw' else MODE_ZSTD_BYTES


def aged(directory: Path) -> None:
    """Makes every value file two hours old, as a dead writer's is by the time a sweep may take it."""
    old = time.time() - 7200
    for file in value_files(directory):
        os.utime(file, (old, old))


# -- a writer killed at each point ----------------------------------------------------------------

KILLED = """
import io, os, signal, sys
from diskcache_oxide import Cache

directory, source, at = sys.argv[1], sys.argv[2], sys.argv[3]
data = open(source, 'rb').read()
MIB = 1024 * 1024

def die() -> None:
    os.kill(os.getpid(), signal.SIGKILL)

class Source(io.RawIOBase):
    def __init__(self) -> None:
        self.inner = io.BytesIO(data)
        self.given = 0

    def readable(self) -> bool:
        return True

    def read(self, size: int = -1) -> bytes:
        if at == 'first chunk' and self.given > 0:
            die()
        if at == 'middle' and self.given >= len(data) // 2:
            die()
        piece = self.inner.read(min(size, 64 * 1024) if size > 0 else 64 * 1024)
        if at == 'source end' and not piece:
            die()
        self.given += len(piece)
        return piece

cache = Cache(directory)
if at == 'in the commit':
    # The row is written and the file renamed inside the write transaction: die before it commits.
    with cache.transact():
        cache.set('other', data, compress=True)
        die()
if at == 'after':
    cache.set('k', Source(), read=True)
    die()
cache.set('k', Source(), read=True)
"""


@posix
@pytest.mark.parametrize('kind', KINDS)
@pytest.mark.parametrize('at', ['first chunk', 'middle', 'source end', 'in the commit', 'after'])
def test_a_writer_killed_at_any_point_leaves_the_old_value_or_the_new(tmp_path: Path, kind: str, at: str) -> None:
    directory = tmp_path / 'c'
    data = value_of(kind)
    source = tmp_path / 'source.bin'
    source.write_bytes(data)
    with Cache(directory) as cache:
        cache.set('k', b'before')
    done = subprocess.run([sys.executable, '-c', KILLED, str(directory), str(source), at], timeout=120)
    assert done.returncode == -signal.SIGKILL
    with Cache(directory) as cache:
        assert cache.get('k') == (data if at == 'after' else b'before')
        assert cache.get('other') is None, 'a transaction that never committed left its row'
        # Every row's file is there. What the dead writer left is a file no row names: a `.tmp`, or a
        # `.val` renamed inside the transaction that never committed. Young, it may be a live writer's,
        # so nothing reports it; old, `check()` reports it and `fix` removes it.
        assert cache.check() == []
        kept = [str(directory / name) for [name] in query(directory, 'SELECT filename FROM cache') if name]
        left = [file for file in value_files(directory) if str(file) not in kept]
        assert len(kept) == (1 if at == 'after' else 0)
        assert [file.suffix for file in left] == {
            'first chunk': [],  # Killed before a file was made: the first bytes are held in memory.
            'middle': ['.tmp'],
            'source end': ['.tmp'],
            'in the commit': ['.val'],
            'after': [],
        }[at]
        aged(directory)
        found = cache.check()
        assert len(found) == len(left) and all('unknown file' in str(warning.message) for warning in found)
        cache.check(fix=True)
        assert [str(file) for file in value_files(directory)] == kept
        assert cache.check() == []
        assert cache.get('k') == (data if at == 'after' else b'before')
        # The cache is as usable as ever.
        assert cache.set('k', io.BytesIO(data), read=True)
        assert cache.get('k') == data


# -- forks ----------------------------------------------------------------------------------------


# The harness's setproctitle runs a thread on macOS; the library's own threads stop for a fork (test_maintenance.py).
@pytest.mark.filterwarnings(r'ignore:This process .* is multi-threaded:DeprecationWarning')
@posix
@pytest.mark.parametrize('kind', KINDS)
def test_a_fork_inside_a_source_leaves_the_parent_its_stream_and_the_child_a_working_cache(
    tmp_path: Path, kind: str
) -> None:
    directory = tmp_path / 'c'
    data = value_of(kind)
    codes: list[int] = []

    with Cache(directory) as cache:
        cache.set('other', b'o' * (2 * THRESHOLD))

        def fork_once() -> None:
            if codes:
                return
            codes.append(-1)
            pid = os.fork()
            if pid == 0:
                code = 1
                try:
                    # The child has the cache, and nothing of the stream its parent is part way through.
                    assert cache.get('other') == b'o' * (2 * THRESHOLD)
                    assert cache.get('k') is None
                    assert cache.set('child', io.BytesIO(data[:MIB]), read=True)
                    assert cache.get('child') == data[:MIB]
                    code = 0
                finally:
                    os._exit(code)
            _, status = os.waitpid(pid, 0)
            codes[0] = os.waitstatus_to_exitcode(status)

        # The hook runs from the second read on: by then, with 1 MiB reads, the file exists.
        assert cache.set('k', Counting(data, between=fork_once), read=True)
        assert codes == [0]
        assert cache.get('k') == data
        assert cache.get('child') == data[:MIB]
        assert row(directory)[0] == mode_of(kind)
        assert len(value_files(directory)) == 3
        assert cache.check() == []


# The harness's setproctitle runs a thread on macOS; the library's own threads stop for a fork (test_maintenance.py).
@pytest.mark.filterwarnings(r'ignore:This process .* is multi-threaded:DeprecationWarning')
@posix
def test_forked_children_never_repeat_a_value_file_name(tmp_path: Path) -> None:
    # macOS's random source is a generator inside the process (getrandom 0.4.4), whose state a fork
    # copies: without a reseed every child would name its files as its parent and siblings do. Each
    # process writes to a directory of its own, since in a shared one the create would skip a taken name.
    def write_files(role: str) -> None:
        with Cache(tmp_path / role) as cache:
            for i in range(5):
                cache.set(i, b'x' * (2 * THRESHOLD))

    write_files('before')  # The generator has run before the fork.
    for child in range(20):
        pid = os.fork()
        if pid == 0:
            code = 1
            try:
                write_files(f'child{child}')
                code = 0
            finally:
                os._exit(code)
        _, status = os.waitpid(pid, 0)
        assert os.waitstatus_to_exitcode(status) == 0
    write_files('after')
    names = [file.name for file in value_files(tmp_path)]
    assert len(names) == 22 * 5
    assert len(set(names)) == len(names)


# The harness's setproctitle runs a thread on macOS; the library's own threads stop for a fork (test_maintenance.py).
@pytest.mark.filterwarnings(r'ignore:This process .* is multi-threaded:DeprecationWarning')
@posix
def test_a_compressed_reader_opened_before_a_fork_is_refused_in_the_child(tmp_path: Path) -> None:
    data = value_of('compressed')
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', io.BytesIO(data), read=True)
        reader = cache.read('k')
        assert reader.read(MIB) == data[:MIB]
        pid = os.fork()
        if pid == 0:
            code = 1
            try:
                try:
                    reader.read(10)
                except RuntimeError:
                    reader.close()  # Does nothing, and must not raise.
                    with cache.read('k') as mine:
                        code = 0 if mine.read() == data else 3
                else:
                    code = 2
            finally:
                os._exit(code)
        _, status = os.waitpid(pid, 0)
        assert os.waitstatus_to_exitcode(status) == 0, '1: crashed, 2: the read worked, 3: wrong bytes from its own'
        # The parent's frame is where it was: the child never moved it.
        assert reader.read() == data[MIB:]
        reader.close()


# -- sources that go wrong ------------------------------------------------------------------------


@pytest.mark.parametrize('kind', KINDS)
@pytest.mark.parametrize('wrong', ['a str', 'None', 'an int', 'raises', 'BaseException'])
def test_a_source_that_goes_wrong_part_way_leaves_nothing(tmp_path: Path, kind: str, wrong: str) -> None:
    data = value_of(kind)

    def source() -> Any:
        # Past the first MiB, so the file exists (and is a frame, for text) when the source goes wrong.
        yield data[: 2 * MIB]
        if wrong == 'raises':
            raise ConnectionResetError('the upstream went away')
        if wrong == 'BaseException':
            raise KeyboardInterrupt
        yield {'a str': 'text', 'None': None, 'an int': 5}[wrong]
        yield data[2 * MIB :]

    expected: Any = {'raises': ConnectionResetError, 'BaseException': KeyboardInterrupt}.get(wrong, TypeError)
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', b'before')
        for store in (cache.set, cache.add):
            with pytest.raises(expected):
                store('new' if store == cache.add else 'k', source(), read=True)
        assert cache.get('k') == b'before'
        assert 'new' not in cache
        assert value_files(tmp_path / 'c') == []
        assert cache.check() == []


@pytest.mark.parametrize('kind', KINDS)
def test_a_stalled_source_holds_up_nobody_and_the_last_commit_wins(tmp_path: Path, kind: str) -> None:
    """A source is read with no lock held: other writers, of the same key too, go ahead while it stalls."""
    directory = tmp_path / 'c'
    data = value_of(kind)
    stalled, release = threading.Event(), threading.Event()

    def stall() -> None:
        stalled.set()
        assert release.wait(60)

    with Cache(directory, timeout=5) as cache, Cache(directory, timeout=5) as other:
        results: list[Any] = []
        writer = threading.Thread(
            target=lambda: results.append(cache.set('k', Counting(data, between=stall), read=True))
        )
        writer.start()
        assert stalled.wait(60)
        # The stream's file is on disk and no row names it; nothing waits for it.
        assert [file.suffix for file in value_files(directory)] == ['.tmp']
        started = time.monotonic()
        assert other.set('k', b'meanwhile')
        assert other.set('big', io.BytesIO(data), read=True)
        with other.transact():
            other.set('in a transaction', 1)
        assert other.get('k') == b'meanwhile'
        assert other.check() == []
        assert time.monotonic() - started < 5, 'a writer waited for a stalled source'
        release.set()
        writer.join(60)
        assert results == [True]
        assert other.get('k') == data
        assert row(directory)[0] == mode_of(kind)
        assert len(value_files(directory)) == 2
        assert other.check() == []


# -- a value that goes while a reader is open on it ------------------------------------------------


def overwrite(cache: Cache) -> None:
    cache.set('k', io.BytesIO(os.urandom(2 * THRESHOLD)), read=True)


def rolled_back(cache: Cache) -> None:
    with pytest.raises(ZeroDivisionError), cache.transact():
        cache.delete('k')
        cache.set('other', b'x' * (2 * THRESHOLD))
        1 / 0  # noqa: B018


def culled(cache: Cache) -> None:
    for n in range(8):
        cache.set(f'fill{n}', os.urandom(MIB))
    assert 'k' not in cache


CHANGES: dict[str, Any] = {
    'overwrite': overwrite,
    'delete': lambda cache: cache.delete('k'),
    'pop': lambda cache: cache.pop('k'),
    'clear': lambda cache: cache.clear(),
    'evict': lambda cache: cache.evict('tagged'),
    'cull': culled,
    'rollback': rolled_back,
}


@posix
@pytest.mark.parametrize('kind', KINDS)
@pytest.mark.parametrize('change', sorted(CHANGES))
def test_a_reader_reads_the_value_it_opened_to_the_end_whatever_happens_to_the_key(
    tmp_path: Path, kind: str, change: str
) -> None:
    directory = tmp_path / 'c'
    data = value_of(kind, 2 * MIB)
    with Cache(directory, size_limit=4 * MIB if change == 'cull' else None) as cache:
        cache.set('k', io.BytesIO(data), read=True, tag='tagged')
        with cache.read('k') as reader, cache.read('k') as untouched:
            assert reader.read(100 * KIB) == data[: 100 * KIB]
            CHANGES[change](cache)
            # Its own version, to the end, from wherever it was; and from the start for one not yet read.
            assert reader.read(MIB) == data[100 * KIB : 100 * KIB + MIB]
            assert reader.read() == data[100 * KIB + MIB :]
            assert untouched.read() == data
            if change == 'rollback':
                assert cache.get('k') == data and 'other' not in cache
            elif change == 'overwrite':
                assert cache.get('k') != data
            else:
                assert 'k' not in cache
        assert cache.check() == []
        expected = {'rollback': 1, 'overwrite': 1, 'cull': None}.get(change, 0)
        if expected is not None:
            assert len(value_files(directory)) == expected, 'the old version went when its row did'


# -- limits ---------------------------------------------------------------------------------------

DESCRIPTORS = """
import io, resource, sys
from diskcache_oxide import Cache

directory, source = sys.argv[1], sys.argv[2]
data = open(source, 'rb').read()
cache = Cache(directory)
cache.set('k', io.BytesIO(data), read=True)
resource.setrlimit(resource.RLIMIT_NOFILE, (64, resource.getrlimit(resource.RLIMIT_NOFILE)[1]))
readers = []
try:
    for _ in range(200):
        readers.append(cache.read('k'))
except OSError as error:
    assert error.errno == 24, error
else:
    raise SystemExit('200 readers opened under a limit of 64 descriptors')
assert 20 < len(readers) < 64, len(readers)
# Out of descriptors, every call that needs one says so, and none of them damages anything.
for call in (lambda: cache.get('k'), lambda: cache.set('s', io.BytesIO(data), read=True), lambda: cache.read('k')):
    try:
        call()
    except OSError as error:
        assert error.errno == 24, error
    else:
        raise SystemExit('a call found a descriptor that was not there')
assert readers[0].read() == data
for reader in readers:
    reader.close()
assert cache.get('k') == data
assert cache.set('s', io.BytesIO(data), read=True)
assert cache.get('s') == data
assert cache.check() == []
print(len(readers))
"""


@posix
@pytest.mark.parametrize('kind', KINDS)
def test_readers_past_the_descriptor_limit_raise_and_the_cache_carries_on(tmp_path: Path, kind: str) -> None:
    source = tmp_path / 'source.bin'
    source.write_bytes(value_of(kind, 2 * MIB))
    done = subprocess.run(
        [sys.executable, '-c', DESCRIPTORS, str(tmp_path / 'c'), str(source)],
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert done.returncode == 0, done.stderr[-2000:]
    assert sorted((tmp_path / 'c').rglob('*.tmp')) == []


MANY_READERS = """
import io, resource, sys
from diskcache_oxide import Cache

directory, source, count = sys.argv[1], sys.argv[2], int(sys.argv[3])
data = open(source, 'rb').read()

def peak() -> int:
    if sys.platform == 'darwin':
        return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # On Linux ru_maxrss carries the parent's peak across fork and exec (a child of a 400 MiB pytest
    # starts at 400 MiB), so read this process's own high-water mark.
    with open('/proc/self/status') as status:
        return next(int(line.split()[1]) for line in status if line.startswith('VmHWM:')) * 1024

cache = Cache(directory)
cache.set('k', io.BytesIO(data), read=True)
warm = bytearray(8 * 1024 * 1024)
del warm
before = peak()
readers = [cache.read('k') for _ in range(count)]
for reader in readers:
    assert reader.read(1000) == data[:1000]
# All part way through at once, then each to its end.
grown = peak() - before
for reader in readers[:3]:
    assert reader.read() == data[1000:]
print(grown)
"""


@posix
@pytest.mark.parametrize('kind', KINDS)
def test_many_open_readers_cost_a_bounded_amount_of_memory_each(tmp_path: Path, kind: str) -> None:
    """A reader over a compressed value keeps zstd's state (a window of at most 2 MiB and a block of input)
    for as long as it is open; one over a raw value keeps a descriptor and nothing else."""
    count = 200
    source = tmp_path / 'source.bin'
    source.write_bytes(value_of(kind, 4 * MIB))
    done = subprocess.run(
        [sys.executable, '-c', MANY_READERS, str(tmp_path / 'c'), str(source), str(count)],
        capture_output=True,
        text=True,
        check=True,
        timeout=120,
    )
    each = int(done.stdout.strip()) / count
    limit = 64 * KIB if kind == 'raw' else 3 * MIB
    assert each < limit, f'{count} open readers cost {each / KIB:.0f} KiB each'


FILE_LIMIT = """
import io, os, resource, signal, sys
from diskcache_oxide import Cache

directory, source = sys.argv[1], sys.argv[2]
data = open(source, 'rb').read()
MIB = 1024 * 1024
signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
cache = Cache(directory)
cache.set('k', b'before')
# No file may grow past 1 MiB: the write fails part way, as it does when the disk fills.
resource.setrlimit(resource.RLIMIT_FSIZE, (MIB, resource.getrlimit(resource.RLIMIT_FSIZE)[1]))
calls = {
    'a stream': lambda: cache.set('k', io.BytesIO(data), read=True),
    'a streamed add': lambda: cache.add('new', io.BytesIO(data), read=True),
    'chunks': lambda: cache.set('k', iter([data[:MIB], data[MIB:]]), read=True),
    'a value passed whole': lambda: cache.set('k', data),
    'a value passed whole, compressed': lambda: cache.set('k', data, compress=1),
}
for name, call in calls.items():
    try:
        call()
    except OSError as error:
        assert error.errno == 27, (name, error)
    else:
        raise SystemExit(f'{name} was stored past the limit')
    assert cache.get('k') == b'before', name
    assert 'new' not in cache, name
    left = [name for _, _, names in os.walk(directory) for name in names if name.endswith(('.tmp', '.val'))]
    assert left == [], (name, left)
assert cache.check() == []
# A value that fits is stored as ever.
assert cache.set('k', io.BytesIO(data[: MIB // 2]), read=True)
assert cache.get('k') == data[: MIB // 2]
"""


@posix
@pytest.mark.parametrize('kind', KINDS)
def test_a_write_that_cant_finish_its_file_raises_and_leaves_nothing(tmp_path: Path, kind: str) -> None:
    """The disk filling up, as far as it can be staged: `RLIMIT_FSIZE` fails the write part way with `EFBIG`."""
    source = tmp_path / 'source.bin'
    # Text has to stay past the limit after compression: 40 MiB of it is about 9 MiB on disk.
    source.write_bytes(value_of(kind, 6 * MIB if kind == 'raw' else 40 * MIB))
    done = subprocess.run(
        [sys.executable, '-c', FILE_LIMIT, str(tmp_path / 'c'), str(source)],
        capture_output=True,
        text=True,
        timeout=300,
    )
    assert done.returncode == 0, done.stderr[-2000:]


@pytest.mark.parametrize('kind', KINDS)
def test_a_value_bigger_than_the_cache_is_stored_and_culled_like_one_passed_whole(tmp_path: Path, kind: str) -> None:
    """`size_limit` is a target the cull works toward, not a bar to a write: streamed or not, a value over it is
    stored, and the cull that follows takes it with everything older."""
    data = value_of(kind, 3 * MIB)
    volumes = []
    for name, value in (('whole', data), ('stream', io.BytesIO(data))):
        directory = tmp_path / name
        with Cache(directory, size_limit=MIB, compress=0) as cache:
            cache.set('a', 'small')
            assert cache.set('k', value, read=True)
            assert 'k' not in cache
            assert value_files(directory) == []
            assert cache.check() == []
            volumes.append(cache.volume())
    assert volumes[0] == volumes[1]
    # One that fits once compressed stays.
    if kind == 'compressed':
        with Cache(tmp_path / 'fits', size_limit=2 * MIB) as cache:
            assert cache.set('k', io.BytesIO(data), read=True)
            assert cache.get('k') == data
            assert cache.volume() < 2 * MIB


@pytest.mark.parametrize('kind', KINDS)
def test_a_fanout_cache_streams_the_hard_way_too(tmp_path: Path, kind: str) -> None:
    """The shard is the key's, for the stream, its reader and a failed source alike."""
    data = value_of(kind, 2 * MIB)

    def failing() -> Any:
        yield data[:MIB]
        yield data[MIB : MIB + 10]
        raise OSError('gone')

    with FanoutCache(tmp_path / 'c', shards=4) as cache:
        for n in range(8):
            assert cache.set(f'k{n}', io.BytesIO(data), read=True)
            with pytest.raises(OSError, match='gone'):
                cache.set(f'k{n}', failing(), read=True)
        readers = [cache.read(f'k{n}') for n in range(8)]
        cache.clear()
        assert all(reader.read() == data for reader in readers)
        for reader in readers:
            reader.close()
        assert value_files(tmp_path / 'c') == []
        assert cache.check() == []
