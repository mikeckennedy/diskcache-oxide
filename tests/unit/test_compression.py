"""Compressed value files (plan 36, step 4): what gets compressed and when, the two stored settings, the
forward-only reader over a compressed value, and what a damaged or lying row does.

A compressed value's mode is its own plus 8 (`bytes`, mode 2, is 10): one zstd frame in a value file, with
the value's own length in the row's `value` column and the file's length in `size`. Nothing about it shows
in the API but the reader's `seekable()`: every value comes back as what was stored.
"""

import dataclasses
import io
import json
import os
import resource
import subprocess
import sys
import threading
from compression import zstd
from pathlib import Path
from typing import Any, Optional

import pytest
from diskcache_oxide import Cache, CorruptValueError, FanoutCache, NullCache, _core

from .test_streaming import MEMORY_PROBE

KIB = 1024
MIB = 1024 * 1024
THRESHOLD = 64 * KIB
ZSTD_MAGIC = b'\x28\xb5\x2f\xfd'
MODE_BYTES = 2
MODE_PACKED = 8
MODE_ZSTD_BYTES = MODE_PACKED | MODE_BYTES


def lines(count: int, seed: int = 0) -> bytes:
    """Text that shrinks to about a third: JSON lines with a random id in each."""
    import random

    rng = random.Random(seed)
    return b''.join(
        b'{"episode": %d, "id": "%s", "tags": ["cache", "zstd"]}\n' % (n, rng.randbytes(12).hex().encode())
        for n in range(count)
    )


TEXT = lines(6_000)  # About 440 KiB.
assert len(TEXT) > 4 * THRESHOLD


def value_files(directory: Path) -> list[Path]:
    # Queued unlinks first: a replaced or deleted value's file is the deleter thread's (plan 37, D-070).
    _core._wait_for_deletes(5.0)
    return sorted(directory.rglob('*.val'))


def sql(directory: Path, statement: str) -> None:
    """Runs `statement` on the cache's database from another process (never a second SQLite in this one)."""
    script = (
        'import sqlite3, sys\ncon = sqlite3.connect(sys.argv[1])\ncon.execute(sys.argv[2])\ncon.commit()\ncon.close()'
    )
    subprocess.run(
        [sys.executable, '-c', script, str(directory / 'diskcache-oxide.sqlite'), statement], check=True, timeout=30
    )


def query(directory: Path, statement: str) -> list[list[Any]]:
    """The rows `statement` returns, read from another process."""
    script = (
        'import json, sqlite3, sys\ncon = sqlite3.connect(sys.argv[1])\n'
        'print(json.dumps(con.execute(sys.argv[2]).fetchall()))\ncon.close()'
    )
    done = subprocess.run(
        [sys.executable, '-c', script, str(directory / 'diskcache-oxide.sqlite'), statement],
        check=True,
        timeout=30,
        capture_output=True,
        text=True,
    )
    return json.loads(done.stdout)


def row(directory: Path, key: str = 'k') -> tuple[int, Any, Optional[str], int]:
    """`(mode, value, filename, size)` of `key`'s row, with a blob `value` as its length."""
    [found] = query(
        directory,
        "SELECT mode, CASE typeof(value) WHEN 'blob' THEN length(value) ELSE value END, filename, size "
        f"FROM cache WHERE key = '{key}'",
    )
    return (found[0], found[1], found[2], found[3])


def stored_file(directory: Path, key: str = 'k') -> Path:
    filename = row(directory, key)[2]
    assert filename
    return directory / filename


# -- what is compressed ---------------------------------------------------------------------------


@pytest.mark.parametrize('level', [None, True, 1, 2, 3, 4, 5, 6, 7, 8, 9])
def test_a_stream_is_stored_as_one_zstd_frame_at_any_level_and_reads_back_as_itself(
    tmp_path: Path, level: Optional[int | bool]
) -> None:
    with Cache(tmp_path) as cache:
        assert cache.set('k', io.BytesIO(TEXT), read=True, compress=level)
        assert cache.get('k') == TEXT
        assert cache['k'] == TEXT
        with cache.read('k') as reader:
            assert len(reader) == len(TEXT)
            assert reader.read() == TEXT
        mode, value, filename, size = row(tmp_path)
        assert (mode, value) == (MODE_ZSTD_BYTES, len(TEXT))
        [file] = value_files(tmp_path)
        assert file == tmp_path / (filename or '')
        frame = file.read_bytes()
        assert frame.startswith(ZSTD_MAGIC)
        assert len(frame) == size < len(TEXT) // 2
        # A plain zstd frame: any zstd reads it. This stream ended before its frame was started (inside
        # the first MiB), so the frame records its length, as the row does.
        assert zstd.decompress(frame) == TEXT
        assert zstd.get_frame_info(frame).decompressed_size == len(TEXT)
        assert cache.check() == []


def test_a_frame_records_the_length_when_it_is_known_before_the_frame_starts(tmp_path: Path) -> None:
    """zstd sizes its window to a length it is told, so a reader of a small value needs less memory."""
    long = lines(45_000)
    assert len(long) > 3 * MIB
    with Cache(tmp_path) as cache:
        cache.set('whole', long, compress=True)
        cache.set('stream', io.BytesIO(long), read=True)
        for key, recorded in (('whole', len(long)), ('stream', None)):
            frame = stored_file(tmp_path, key).read_bytes()
            assert zstd.get_frame_info(frame).decompressed_size == recorded, key
            assert zstd.decompress(frame) == long
            assert row(tmp_path, key)[:2] == (MODE_ZSTD_BYTES, len(long))
            assert cache.get(key) == long


@pytest.mark.parametrize('off', [False, 0])
def test_a_stream_with_compression_off_is_stored_as_it_is(tmp_path: Path, off: int | bool) -> None:
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(TEXT), read=True, compress=off)
        assert cache.get('k') == TEXT
        assert row(tmp_path)[:2] == (MODE_BYTES, None)
        assert stored_file(tmp_path).read_bytes() == TEXT
        with cache.read('k') as reader:
            assert reader.seekable()


def test_the_level_asked_for_is_the_level_used(tmp_path: Path) -> None:
    big = lines(40_000)
    with Cache(tmp_path) as cache:
        for level in (1, 3, 9):
            cache.set(level, io.BytesIO(big), read=True, compress=level)
            assert cache.get(level) == big
    stored = query(tmp_path, 'SELECT mode, size FROM cache ORDER BY id')
    assert [mode for mode, _ in stored] == [MODE_ZSTD_BYTES] * 3
    # Three levels, three sizes. Not in order: on these lines zstd's level 1 beats its level 3.
    assert len({size for _, size in stored}) == 3, stored


def test_data_that_does_not_shrink_is_stored_as_it_is(tmp_path: Path) -> None:
    noise = os.urandom(3 * MIB)
    # Judged on the first MiB: noise first keeps the whole value raw, whatever follows.
    mixed = os.urandom(MIB) + TEXT * 4
    with Cache(tmp_path) as cache:
        for key, value in (('noise', noise), ('mixed', mixed)):
            cache.set(key, io.BytesIO(value), read=True, compress=9)
            assert row(tmp_path, key)[:2] == (MODE_BYTES, None)
            assert stored_file(tmp_path, key).read_bytes() == value
            assert cache.get(key) == value
        # Text first and noise after is compressed, and still reads back.
        tail = TEXT * 3 + os.urandom(MIB)
        cache.set('tail', io.BytesIO(tail), read=True)
        assert row(tmp_path, 'tail')[0] == MODE_ZSTD_BYTES
        assert cache.get('tail') == tail
        assert cache.check() == []


@pytest.mark.parametrize('size', [0, 1, THRESHOLD - 1])
def test_a_small_stream_lives_in_the_database_uncompressed(tmp_path: Path, size: int) -> None:
    value = (b'a' * size)[:size]
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(value), read=True, compress=9)
        # In the row itself: `size` counts bytes in value files.
        assert row(tmp_path) == (MODE_BYTES, size, None, 0)
        assert value_files(tmp_path) == []
        assert cache.get('k') == value


@pytest.mark.parametrize('size', [THRESHOLD, THRESHOLD + 1, MIB - 1, MIB, MIB + 1, 2 * MIB + 7])
def test_streams_around_the_threshold_and_the_first_mib_round_trip(tmp_path: Path, size: int) -> None:
    value = (TEXT * (size // len(TEXT) + 1))[:size]
    with Cache(tmp_path) as cache:
        # In chunks that don't line up with anything.
        cache.set('k', (value[i : i + 70_001] for i in range(0, size, 70_001)), read=True)
        assert row(tmp_path)[:2] == (MODE_ZSTD_BYTES, size)
        assert cache.get('k') == value
        with cache.read('k') as reader:
            assert b''.join(reader) == value


def test_a_value_passed_whole_is_compressed_only_when_asked(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        cache.set('plain', TEXT)
        assert row(tmp_path, 'plain')[:2] == (MODE_BYTES, None)
        cache.set('asked', TEXT, compress=5)
        assert row(tmp_path, 'asked')[:2] == (MODE_ZSTD_BYTES, len(TEXT))
        cache.set('true', TEXT, compress=True)
        assert row(tmp_path, 'true')[0] == MODE_ZSTD_BYTES
        # `bytes` under `read=True` is a value passed whole (D-065).
        cache.set('read', TEXT, read=True)
        assert row(tmp_path, 'read')[0] == MODE_BYTES
        cache.set('read-asked', TEXT, read=True, compress=3)
        assert row(tmp_path, 'read-asked')[0] == MODE_ZSTD_BYTES
        assert cache.add('added', TEXT, compress=1)
        assert row(tmp_path, 'added')[0] == MODE_ZSTD_BYTES
        assert not cache.add('added', b'other', compress=1)
        for key in ('plain', 'asked', 'true', 'read', 'read-asked', 'added'):
            assert cache.get(key) == TEXT
        # Small, or noise: stored as ever.
        cache.set('small', b'a' * (THRESHOLD - 1), compress=9)
        assert row(tmp_path, 'small')[0] == MODE_BYTES and row(tmp_path, 'small')[2] is None
        noise = os.urandom(THRESHOLD * 2)
        cache.set('noise', noise, compress=9)
        assert row(tmp_path, 'noise')[:2] == (MODE_BYTES, None)
        assert cache.get('noise') == noise
        assert cache.check() == []


def test_true_on_a_call_means_the_level_of_the_cache(tmp_path: Path) -> None:
    """`compress=True` asks for compression, not for level 3: the cache's level, or 3 if the cache's is 0."""
    with Cache(tmp_path / 'nine', compress=9) as cache:
        cache.set('true', TEXT, compress=True)
        cache.set('nine', TEXT, compress=9)
        cache.set('one', TEXT, compress=1)
        sizes = {key: row(tmp_path / 'nine', key)[3] for key in ('true', 'nine', 'one')}
        assert sizes['true'] == sizes['nine'] != sizes['one']
    with Cache(tmp_path / 'off', compress=0) as cache:
        cache.set('true', TEXT, compress=True)
        cache.set('three', TEXT, compress=3)
        cache.set('stream', io.BytesIO(TEXT), read=True, compress=True)
        directory = tmp_path / 'off'
        assert row(directory, 'true')[0] == row(directory, 'stream')[0] == MODE_ZSTD_BYTES
        assert row(directory, 'true')[3] == row(directory, 'three')[3] == row(directory, 'stream')[3]


def test_incr_on_a_compressed_value_raises_and_leaves_it(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        cache.set('k', TEXT, compress=True)
        before = row(tmp_path)
        with pytest.raises(TypeError):
            cache.incr('k')
        with pytest.raises(TypeError):
            cache.decr('k')
        assert row(tmp_path) == before
        assert cache.get('k') == TEXT


KINDS: dict[str, tuple[str, int]] = {
    # The value's kind: the serializer that stores it, and its own mode.
    'str': ('msgpack', 1),
    'bytes': ('msgpack', 2),
    'list': ('msgpack', 3),
    'json': ('json', 4),
    'pickle': ('msgpack', 5),
}


@dataclasses.dataclass
class Page:
    """A value only pickle can store."""

    text: str


def value_of(kind: str) -> Any:
    text = TEXT.decode()
    return {'str': text, 'bytes': TEXT, 'list': [text[:1000]] * 400, 'json': {'lines': text}, 'pickle': Page(text)}[
        kind
    ]


@pytest.mark.parametrize('kind', sorted(KINDS))
def test_a_large_value_of_any_kind_is_compressed_when_asked_and_reads_back(tmp_path: Path, kind: str) -> None:
    """`compress_all` means all: a `str`, and a msgpack, JSON or pickled value, as well as `bytes`."""
    serializer, own = KINDS[kind]
    value = value_of(kind)
    with Cache(tmp_path, serializer=serializer, pickle=True) as cache:
        cache.set('plain', value)
        assert row(tmp_path, 'plain')[:2] == (own, None)
        plain_size = row(tmp_path, 'plain')[3]
        cache.set('k', value, compress=True)
        mode, length, filename, size = row(tmp_path)
        assert mode == MODE_PACKED | own
        assert length == plain_size, 'the row records the length of the encoded value'
        assert filename and size < plain_size // 2
        frame = (tmp_path / filename).read_bytes()
        assert zstd.decompress(frame) == stored_file(tmp_path, 'plain').read_bytes()
        assert cache.get('k') == value == cache['k']
        assert cache.get('k', tag=True, expire_time=True) == (value, None, None)
        assert cache.pop('k') == value
        assert value_files(tmp_path) == [stored_file(tmp_path, 'plain')]
        cache.reset('compress_all', True)
        cache.set('k', value)
        assert cache.add('added', value)
        key = cache.push(value)
        assert query(tmp_path, f'SELECT count(*) FROM cache WHERE mode = {MODE_PACKED | own}') == [[3]]
        assert cache.peek() == (key, value)
        assert cache.pull() == (key, value)
        assert cache.get('added') == value
        assert cache.check() == []
    # Small, it is stored as ever, and a number is never anything else.
    with Cache(tmp_path, serializer=serializer, pickle=True) as cache:
        assert cache.set('int', 5, compress=9) and cache.incr('int') == 6
        assert cache.set('real', 1.5, compress=9) and cache.get('real') == 1.5
        assert row(tmp_path, 'int')[0] == 6 and row(tmp_path, 'real')[0] == 7


def test_a_compressed_pickle_is_refused_unread_by_a_handle_without_pickle(tmp_path: Path) -> None:
    """Refusal is by what the value is, compressed or not, and comes before its file is opened."""
    from diskcache_oxide import UnsafeValueError

    with Cache(tmp_path, pickle=True) as cache:
        cache.set('k', Page(TEXT.decode()), compress=True)
        assert row(tmp_path)[0] == MODE_PACKED | 5
    with Cache(tmp_path) as cache:
        stored_file(tmp_path).write_bytes(b'not a frame')
        with pytest.raises(UnsafeValueError):
            cache.get('k')
        with pytest.raises(UnsafeValueError):
            cache.pop('k')
        assert 'k' in cache


@pytest.mark.parametrize('kind', ['str', 'list', 'json', 'pickle'])
def test_a_damaged_frame_of_any_kind_is_a_corrupt_value_and_a_reader_is_for_bytes(tmp_path: Path, kind: str) -> None:
    serializer, own = KINDS[kind]
    with Cache(tmp_path, serializer=serializer, pickle=True) as cache:
        cache.set('k', value_of(kind), compress=True)
        with pytest.raises(TypeError):
            cache.read('k')
        with pytest.raises(TypeError):
            cache.get('k', read=True)
        file = stored_file(tmp_path)
        flip(file, file.stat().st_size // 2)
        with pytest.raises(CorruptValueError, match='compressed value is damaged'):
            cache.get('k')
        assert row(tmp_path)[0] == MODE_PACKED | own
    with Cache(tmp_path, serializer=serializer, pickle=True, on_decode_error='miss') as cache:
        assert cache.get('k', 'miss') == 'miss'
        assert 'k' not in cache and value_files(tmp_path) == []


@pytest.mark.parametrize('mode', [8, 14, 15])
def test_the_marker_alone_or_on_a_number_is_no_mode(tmp_path: Path, mode: int) -> None:
    from diskcache_oxide import ForeignValueError

    with Cache(tmp_path) as cache:
        cache.set('k', TEXT, compress=True)
        cache.set('a', 'inline')
    sql(tmp_path, f"UPDATE cache SET mode = {mode} WHERE key = 'k'")
    with Cache(tmp_path) as cache:
        with pytest.raises(ForeignValueError):
            cache.get('k')
        # A reader finds what `get` finds: the mode may be a later release's `bytes`.
        with pytest.raises(ForeignValueError):
            cache.read('k')
        with pytest.raises(ForeignValueError):
            cache.get('k', read=True)
        assert 'k' in cache and cache.get('a') == 'inline'
        assert len(value_files(tmp_path)) == 1
    with Cache(tmp_path, on_decode_error='miss') as cache:
        assert cache.get('k', 'miss') == 'miss'
        assert cache.get('k', 'miss', read=True) == 'miss'
        with pytest.raises(KeyError):
            cache.read('k')
        assert 'k' in cache, 'a foreign row is kept: the build that wrote it can read it'
    with Cache(tmp_path, durable=True) as cache:
        assert cache.get('k', 'miss', read=True) == 'miss'
        assert 'k' in cache


def test_compress_all_compresses_a_plain_set_and_a_call_can_still_say_no(tmp_path: Path) -> None:
    with Cache(tmp_path, compress_all=True) as cache:
        cache.set('k', TEXT)
        cache['item'] = TEXT
        assert cache.add('added', TEXT)
        for key in ('k', 'item', 'added'):
            assert row(tmp_path, key)[:2] == (MODE_ZSTD_BYTES, len(TEXT))
            assert cache.get(key) == TEXT
        cache.set('no', TEXT, compress=False)
        assert row(tmp_path, 'no')[0] == MODE_BYTES

        @cache.memoize()
        def page() -> bytes:
            return TEXT

        assert page() == TEXT == page()
        assert query(tmp_path, 'SELECT mode FROM cache ORDER BY id DESC LIMIT 1') == [[MODE_ZSTD_BYTES]]
    # With the level off, nothing is compressed, whatever `compress_all` says.
    with Cache(tmp_path / 'off', compress=0, compress_all=True) as cache:
        cache.set('k', TEXT)
        cache.set('s', io.BytesIO(TEXT), read=True)
        assert row(tmp_path / 'off', 'k')[0] == row(tmp_path / 'off', 's')[0] == MODE_BYTES
        # Asked for by the call, it still is.
        cache.set('asked', io.BytesIO(TEXT), read=True, compress=2)
        assert row(tmp_path / 'off', 'asked')[0] == MODE_ZSTD_BYTES


def test_the_queue_calls_read_a_compressed_value_at_a_queue_key(tmp_path: Path) -> None:
    """`peek`, `pull` and `peekitem` read a compressed value, and `push` stores by the cache's settings."""
    with Cache(tmp_path) as cache:
        key = cache.push(b'first')
        cache.set(key, TEXT, compress=True)
        assert query(tmp_path, 'SELECT mode FROM cache WHERE filename IS NOT NULL') == [[MODE_ZSTD_BYTES]]
        assert cache.peek() == (key, TEXT)
        assert cache.peekitem() == (key, TEXT)
        assert cache.pull() == (key, TEXT)
        assert value_files(tmp_path) == []
        # `push` has no `compress=`: it goes by the settings, as a `set` that names none does.
        pushed = cache.push(TEXT)
        assert query(tmp_path, 'SELECT mode FROM cache WHERE filename IS NOT NULL') == [[MODE_BYTES]]
        assert cache.pull() == (pushed, TEXT)
        cache.reset('compress_all', True)
        pushed = cache.push(TEXT, side='front')
        assert query(tmp_path, 'SELECT mode FROM cache WHERE filename IS NOT NULL') == [[MODE_ZSTD_BYTES]]
        assert cache.peek() == (pushed, TEXT)
        assert cache.pull() == (pushed, TEXT)
        assert value_files(tmp_path) == []


def test_expire_tag_and_overwrite_work_as_for_any_value(tmp_path: Path) -> None:
    now = [1000.0]
    with Cache(tmp_path, clock=lambda: now[0]) as cache:
        cache.set('k', io.BytesIO(TEXT), 60, read=True, tag='group')
        assert cache.get('k', expire_time=True, tag=True) == (TEXT, 1060.0, 'group')
        [first] = value_files(tmp_path)
        cache.set('k', io.BytesIO(TEXT[::-1]), read=True)
        _core._wait_for_deletes(5)  # the replaced file is the deleter's (plan 37)
        assert not first.exists()
        assert cache.get('k') == TEXT[::-1]
        cache.set('tagged', TEXT, tag='group', compress=3)
        assert cache.evict('group') == 1
        assert cache.pop('k') == TEXT[::-1]
        assert value_files(tmp_path) == []
        cache.set('gone', io.BytesIO(TEXT), 10, read=True)
        now[0] += 11
        assert cache.get('gone') is None
        assert cache.expire() == 1
        assert value_files(tmp_path) == []
        assert cache.volume() < THRESHOLD
        assert cache.check() == []


def test_volume_charges_the_bytes_on_disk(tmp_path: Path) -> None:
    with Cache(tmp_path / 'raw', compress=0) as raw, Cache(tmp_path / 'packed') as packed:
        empty = packed.volume()
        for cache in (raw, packed):
            cache.set('k', io.BytesIO(TEXT), read=True)
        size = row(tmp_path / 'packed')[3]
        assert size == stored_file(tmp_path / 'packed').stat().st_size
        assert raw.volume() - empty >= len(TEXT)
        assert size <= packed.volume() - empty < size + 16 * KIB
        packed.delete('k')
        assert packed.volume() == empty


def test_a_compressed_set_inside_a_transaction_commits_and_rolls_back(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        with cache.transact():
            cache.set('kept', TEXT, compress=3)
            assert cache.get('kept') == TEXT
        assert row(tmp_path, 'kept')[0] == MODE_ZSTD_BYTES
        with pytest.raises(RuntimeError, match='undo'), cache.transact():
            cache.set('lost', TEXT, compress=3)
            raise RuntimeError('undo')
        assert cache.get('lost') is None
        assert len(value_files(tmp_path)) == 1
        assert cache.check() == []


def test_a_fanout_cache_compresses_on_every_shard(tmp_path: Path) -> None:
    with FanoutCache(tmp_path, shards=4) as cache:
        for n in range(12):
            cache.set(f'k{n}', io.BytesIO(TEXT), read=True)
            cache.set(f'w{n}', TEXT, compress=4)
        for n in range(12):
            assert cache.get(f'k{n}') == TEXT == cache.get(f'w{n}')
            with cache.read(f'k{n}') as reader:
                assert not reader.seekable()
                assert reader.read() == TEXT
        for file in value_files(tmp_path):
            assert zstd.decompress(file.read_bytes()) == TEXT
        assert len(value_files(tmp_path)) == 24
        assert cache.check() == []


# -- the settings ---------------------------------------------------------------------------------


def test_a_new_cache_compresses_streams_at_level_3_and_nothing_else(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        assert (cache.compress, cache.compress_all) == (3, False)
        assert (cache.reset('compress'), cache.reset('compress_all')) == (3, False)
        assert type(cache.reset('compress_all')) is bool
        # No row until a setting is asked for: the database is as 0.5 made it.
        assert query(tmp_path, "SELECT name FROM settings WHERE name LIKE 'compress%'") == []


@pytest.mark.parametrize(
    ('given', 'stored'), [(True, 3), (False, 0), (0, 0), (1, 1), (9, 9)], ids=['True', 'False', '0', '1', '9']
)
def test_the_level_is_stored_and_kept_by_a_reopen_that_names_none(tmp_path: Path, given: Any, stored: int) -> None:
    with Cache(tmp_path, compress=given, compress_all=True) as cache:
        assert (cache.compress, cache.compress_all) == (stored, True)
    with Cache(tmp_path) as cache:
        assert (cache.compress, cache.compress_all) == (stored, True)
    with Cache(tmp_path, compress=None, compress_all=None) as cache:
        assert (cache.compress, cache.compress_all) == (stored, True)
    with Cache(tmp_path, compress_all=False) as cache:
        assert (cache.compress, cache.compress_all) == (stored, False)


def test_a_reopen_that_names_no_setting_writes_nothing(tmp_path: Path) -> None:
    """D-019. Seen from a second process: `PRAGMA data_version` moves when anyone else commits."""
    with Cache(tmp_path, compress=7, compress_all=True):
        pass
    watcher = (
        'import sqlite3, sys\n'
        'con = sqlite3.connect(sys.argv[1])\n'
        'before = con.execute("PRAGMA data_version").fetchone()[0]\n'
        'print("ready", flush=True)\n'
        'sys.stdin.readline()\n'
        'print(con.execute("PRAGMA data_version").fetchone()[0] - before)\n'
    )
    database = str(tmp_path / 'diskcache-oxide.sqlite')

    def commits(reopen: Any) -> int:
        with subprocess.Popen(
            [sys.executable, '-c', watcher, database], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        ) as child:
            assert child.stdout is not None and child.stdin is not None
            assert child.stdout.readline().strip() == 'ready'
            reopen()
            child.stdin.write('\n')
            child.stdin.flush()
            return int(child.stdout.readline())

    def unnamed() -> None:
        with Cache(tmp_path) as cache:
            assert (cache.compress, cache.compress_all) == (7, True)
        with Cache(tmp_path, compress=None, compress_all=None):
            pass
        with Cache(tmp_path, compress=7, compress_all=True):
            pass

    def changed() -> None:
        with Cache(tmp_path, compress=8):
            pass

    assert commits(unnamed) == 0
    assert commits(changed) > 0


def test_a_bad_setting_is_refused_before_the_cache_exists(tmp_path: Path) -> None:
    for bad in (-1, 10, 22, 2**40):
        with pytest.raises(ValueError, match='compress must be a level from 1 to 9'):
            Cache(tmp_path / 'c', compress=bad)
    for bad in ('3', 3.0, b'3', [3]):
        with pytest.raises(TypeError, match='compress must be'):
            Cache(tmp_path / 'c', compress=bad)  # ty: ignore[invalid-argument-type]
    for bad in (1, 'yes', 0):
        with pytest.raises(TypeError):
            Cache(tmp_path / 'c', compress_all=bad)  # ty: ignore[invalid-argument-type]
    assert not (tmp_path / 'c').exists()
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', b'kept')
        for call in (cache.set, cache.add):
            with pytest.raises(ValueError, match='compress must be'):
                call('k', TEXT, compress=10)
            with pytest.raises(TypeError, match='compress must be'):
                call('k', io.BytesIO(TEXT), read=True, compress='fast')  # ty: ignore[invalid-argument-type]
        assert cache.get('k') == b'kept'
        assert value_files(tmp_path / 'c') == []


def test_reset_reads_and_changes_the_settings_for_every_handle_in_the_process(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache, Cache(tmp_path) as other:
        assert cache.reset('compress', 6) == 6
        assert cache.reset('compress_all', True) is True
        assert (other.compress, other.compress_all) == (6, True)
        assert cache.reset('compress', False) == 0
        assert cache.reset('compress', True) == 3
        # `None` reads, as it does for a limit.
        assert cache.reset('compress', None) == 3
        assert cache.reset('compress_all', None) is True
        with pytest.raises(ValueError, match='compress must be'):
            cache.reset('compress', 10)
        with pytest.raises(TypeError, match='compress must be'):
            cache.reset('compress', 'high')
        with pytest.raises(TypeError, match='compress_all must be'):
            cache.reset('compress_all', 1)
        with pytest.raises(ValueError, match="'compress' or 'compress_all'"):
            cache.reset('compression')
        assert (cache.compress, cache.compress_all) == (3, True)
        other.set('k', TEXT)
        assert row(tmp_path)[0] == MODE_ZSTD_BYTES
    assert query(tmp_path, "SELECT name, value FROM settings WHERE name LIKE 'compress%' ORDER BY name") == [
        ['compress', 3],
        ['compress_all', 1],
    ]


def test_another_process_sees_a_reset_when_it_reads_the_setting(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        script = (
            'import sys\nfrom diskcache_oxide import Cache\n'
            'with Cache(sys.argv[1]) as cache:\n'
            "    cache.reset('compress', 0)\n"
            "    cache.reset('compress_all', True)\n"
        )
        subprocess.run([sys.executable, '-c', script, str(tmp_path)], check=True, timeout=60)
        # This handle writes by the copy it read at open, until it reads the settings again.
        assert (cache.compress, cache.compress_all) == (3, False)
        cache.set('before', io.BytesIO(TEXT), read=True)
        assert row(tmp_path, 'before')[0] == MODE_ZSTD_BYTES
        assert cache.reset('compress') == 0
        assert cache.compress == 0
        assert cache.reset('compress_all') is True
        cache.set('after', io.BytesIO(TEXT), read=True)
        assert row(tmp_path, 'after')[0] == MODE_BYTES
        assert cache.get('before') == TEXT == cache.get('after')


def test_a_setting_row_no_build_writes_reads_as_the_default(tmp_path: Path) -> None:
    with Cache(tmp_path, compress=5, compress_all=True):
        pass
    sql(tmp_path, "UPDATE settings SET value = 'fast' WHERE name = 'compress'")
    sql(tmp_path, "UPDATE settings SET value = 7 WHERE name = 'compress_all'")
    with Cache(tmp_path) as cache:
        assert (cache.compress, cache.compress_all) == (3, False)
        cache.set('k', io.BytesIO(TEXT), read=True)
        assert cache.get('k') == TEXT


def test_a_fanout_cache_gives_every_shard_the_settings(tmp_path: Path) -> None:
    with FanoutCache(tmp_path, shards=4, compress=0, compress_all=True) as cache:
        assert (cache.compress, cache.compress_all) == (0, True)
        assert cache.reset('compress', 4) == 4
        assert cache.reset('compress_all') is True
    for shard in sorted(p for p in tmp_path.iterdir() if p.is_dir()):
        assert query(shard, "SELECT name, value FROM settings WHERE name LIKE 'compress%' ORDER BY name") == [
            ['compress', 4],
            ['compress_all', 1],
        ]
    with FanoutCache(tmp_path) as cache:
        assert (cache.compress, cache.compress_all) == (4, True)


def test_a_null_cache_takes_and_checks_the_same_arguments() -> None:
    cache = NullCache(compress=True, compress_all=True)
    assert (cache.compress, cache.compress_all) == (3, True)
    assert NullCache().compress == 3 and NullCache().compress_all is False
    assert NullCache(compress=False).compress == 0
    assert cache.reset('compress', 9) == 9 == cache.compress
    assert cache.reset('compress_all', False) is False
    assert cache.reset('compress_all') is False
    assert cache.set('k', TEXT, compress=5) and cache.add('k', io.BytesIO(TEXT), read=True, compress=False)
    with pytest.raises(ValueError, match='compress must be a level from 1 to 9'):
        NullCache(compress=10)
    with pytest.raises(TypeError, match='compress must be'):
        NullCache(compress='3')  # ty: ignore[invalid-argument-type]
    with pytest.raises(TypeError):
        NullCache(compress_all=1)  # ty: ignore[invalid-argument-type]
    with pytest.raises(ValueError, match='compress must be'):
        cache.set('k', TEXT, compress=-1)
    with pytest.raises(TypeError, match='compress must be'):
        cache.reset('compress', 1.5)
    with pytest.raises(TypeError, match='compress_all must be'):
        cache.reset('compress_all', 'on')


# -- the reader over a compressed value -----------------------------------------------------------


def test_a_reader_over_a_compressed_value_reads_forwards_only(tmp_path: Path) -> None:
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(TEXT), read=True)
        with cache.get('k', read=True) as reader:
            assert reader.readable() and not reader.writable() and not reader.seekable()
            assert len(reader) == len(TEXT)
            assert reader.tell() == 0
            assert reader.read(0) == b''
            assert reader.read(10) == TEXT[:10]
            assert reader.read1(1000) == TEXT[10:1010]
            assert reader.tell() == 1010
            buffer = bytearray(5000)
            assert reader.readinto(buffer) == 5000
            assert bytes(buffer) == TEXT[1010:6010]
            for call in (lambda: reader.seek(0), lambda: reader.seek(0, 1), lambda: reader.seek(-1, 2)):
                with pytest.raises(io.UnsupportedOperation, match='forwards only'):
                    call()
            assert reader.tell() == 6010
            assert next(reader) == TEXT[6010:]
            assert reader.tell() == len(TEXT)
            assert reader.read() == b'' == reader.read(10) == reader.readall()
            with pytest.raises(StopIteration):
                next(reader)
            end = bytearray(10)
            assert reader.readinto(end) == 0
        assert reader.closed
        with pytest.raises(ValueError, match='closed'):
            reader.read()
        with pytest.raises(ValueError, match='closed'):
            reader.seekable()


def test_a_reader_ends_inside_a_buffer_and_iterates_in_chunks(tmp_path: Path) -> None:
    big = lines(30_000)
    assert len(big) > 2 * MIB
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(big), read=True)
        with cache.read('k') as reader:
            chunks = list(reader)
        assert [len(chunk) for chunk in chunks[:-1]] == [MIB] * (len(chunks) - 1)
        assert b''.join(chunks) == big
        with cache.read('k') as reader:
            buffer = bytearray(len(big) + 100)
            assert reader.readinto(buffer) == len(big)
            assert bytes(buffer[: len(big)]) == big
            assert bytes(buffer[len(big) :]) == bytes(100)


@pytest.mark.parametrize('size', [128 * KIB, 4 * 128 * KIB, MIB, 2 * MIB])
def test_a_value_that_ends_on_a_block_boundary_reads_in_odd_pieces(tmp_path: Path, size: int) -> None:
    """zstd's blocks are 128 KiB: a value that ends on one has no partial block to mark its end."""
    value = lines(30_000)[:size]
    with Cache(tmp_path) as cache:
        for key, stored in (('stream', io.BytesIO(value)), ('whole', value)):
            cache.set(key, stored, read=True, compress=3)
            assert row(tmp_path, key)[:2] == (MODE_ZSTD_BYTES, size)
            for step in (1000, 128 * KIB, 128 * KIB - 1, 128 * KIB + 1):
                with cache.read(key) as reader:
                    pieces = []
                    while piece := reader.read(step):
                        pieces.append(piece)
                    assert b''.join(pieces) == value, (key, step)
                    assert reader.read() == b''
            buffer = bytearray(size)
            with cache.read(key) as reader:
                assert reader.readinto(buffer) == size
                assert reader.readinto(bytearray(10)) == 0
            assert bytes(buffer) == value


def test_threads_sharing_a_compressed_reader_each_get_their_own_consecutive_piece(tmp_path: Path) -> None:
    big = lines(30_000, seed=3)
    piece = 32 * KIB
    expected = {big[i : i + piece] for i in range(0, len(big), piece)}
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(big), read=True)
        got: list[bytes] = []
        with cache.read('k') as reader:

            def take() -> None:
                while chunk := reader.read(piece):
                    got.append(chunk)

            threads = [threading.Thread(target=take) for _ in range(8)]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(60)
            assert reader.tell() == len(big)
    assert len(got) == len(expected)
    assert set(got) == expected


def test_a_compressed_reader_keeps_its_version_and_outlives_the_cache(tmp_path: Path) -> None:
    cache = Cache(tmp_path)
    cache.set('k', io.BytesIO(TEXT), read=True)
    reader = cache.read('k')
    assert reader.read(100) == TEXT[:100]
    cache.set('k', b'replaced')
    assert value_files(tmp_path) == []
    cache.close()
    assert reader.read() == TEXT[100:]
    reader.close()


def test_a_value_that_shrinks_a_thousandfold_reads_back_in_any_way(tmp_path: Path) -> None:
    """Past the ratio a row's length is believed at: read through a buffer that grows with the data."""
    zeros = bytes(8 * MIB)
    with Cache(tmp_path) as cache:
        cache.set('k', io.BytesIO(zeros), read=True)
        assert row(tmp_path)[3] < 8 * KIB
        assert cache.get('k') == zeros
        assert cache.pop('k', default=None) == zeros
        cache.set('k', zeros, compress=1)
        with cache.read('k') as reader:
            assert reader.read(3 * MIB) == zeros[: 3 * MIB]
            assert reader.read() == zeros[3 * MIB :]
        with cache.read('k') as reader:
            assert sum(len(chunk) for chunk in reader) == len(zeros)
        # A reader asked for all of it checks the frame first, then holds the value once.
        with cache.read('k') as reader:
            assert reader.read() == zeros
            assert reader.read() == b''


def test_a_reader_whose_read_failed_refuses_every_read_after_it(tmp_path: Path) -> None:
    """A frame can't be picked up part way: a reader that lost its place says so, and never guesses."""
    value = lines(60_000)
    with planted(tmp_path, value) as cache:
        file = stored_file(tmp_path)
        with cache.read('k') as reader:
            assert reader.read(MIB) == value[:MIB]
            size = file.stat().st_size
            os.truncate(file, size // 2)
            with pytest.raises(OSError, match='ended early'):
                reader.read()
            assert reader.tell() == MIB
            for _ in range(2):
                with pytest.raises(OSError, match='an earlier read of this value failed'):
                    reader.read(10)
                with pytest.raises(OSError, match='an earlier read of this value failed'):
                    reader.readinto(bytearray(10))
            # The disk's fault, not the value's: nothing was deleted on this reader's word.
            assert row(tmp_path)[0] == MODE_ZSTD_BYTES


@pytest.mark.skipif(sys.platform == 'win32', reason='ru_maxrss is POSIX')
def test_a_compressed_stream_needs_memory_that_doesnt_grow_with_the_value(tmp_path: Path) -> None:
    size = 96 * MIB
    source = tmp_path / 'source.bin'
    block = lines(14_000)[:MIB]
    with open(source, 'wb') as out:
        for _ in range(size // MIB):
            out.write(block)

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
    assert row(tmp_path / 'c')[:2] == (MODE_ZSTD_BYTES, size)
    # The window is 2 MiB a side and the pieces 1 MiB; the value is 96 MiB.
    assert wrote < size // 6, f'a compressed streamed write grew the process by {wrote / MIB:.1f} MiB'
    assert read < size // 6, f'a compressed streamed read grew the process by {read / MIB:.1f} MiB'
    # A `get` inflates straight into the `bytes` it returns: the value once, not twice.
    # The floor allows for the probe's 8 MiB of warm-up: Linux gives it back, so the value's first 8 MiB
    # don't raise the peak (88 MiB and 90 MiB measured there).
    assert size - 16 * MIB <= got < size + size // 4, (
        f'a get of a {size // MIB} MiB value grew the process by {got / MIB:.1f} MiB'
    )


# -- damage ---------------------------------------------------------------------------------------


def planted(directory: Path, value: bytes = TEXT, **settings: Any) -> Cache:
    """A cache with a compressed value under 'k' and an inline one under 'a'."""
    cache = Cache(directory, **settings)
    cache.set('k', io.BytesIO(value), read=True)
    cache.set('a', 'inline')
    assert row(directory)[0] == MODE_ZSTD_BYTES
    return cache


def flip(file: Path, at: int) -> None:
    data = bytearray(file.read_bytes())
    data[at] ^= 0xFF
    file.write_bytes(data)


def test_a_file_cut_short_is_a_miss_and_the_row_goes(tmp_path: Path) -> None:
    """D-013: a file whose length isn't the row's was never completed, compressed or not."""
    with planted(tmp_path) as cache:
        file = stored_file(tmp_path)
        file.write_bytes(file.read_bytes()[:-10])
        assert cache.get('k', 'miss') == 'miss'
        assert cache.get('k', 'miss', read=True) == 'miss'
        with pytest.raises(KeyError):
            cache.read('k')
        assert 'k' not in cache
        assert cache.get('a') == 'inline'


DAMAGE = {
    'first byte': lambda frame: 0,
    'header': lambda frame: 5,
    'middle': lambda frame: len(frame) // 2,
    'checksum': lambda frame: len(frame) - 1,
}


@pytest.mark.parametrize('where', sorted(DAMAGE))
def test_a_damaged_frame_raises_and_stays_under_the_default_policy(tmp_path: Path, where: str) -> None:
    with planted(tmp_path) as cache:
        file = stored_file(tmp_path)
        flip(file, DAMAGE[where](file.read_bytes()))
        for _ in range(2):
            with pytest.raises(CorruptValueError, match='compressed value is damaged'):
                cache.get('k')
            with pytest.raises(CorruptValueError, match='compressed value is damaged'):
                cache['k']
        with cache.read('k') as reader, pytest.raises(CorruptValueError, match='compressed value is damaged'):
            reader.read()
        assert 'k' in cache
        assert file.exists()
        assert cache.get('a') == 'inline'
        # `pop` removes what it can't read, as it does for any unreadable value.
        with pytest.raises(CorruptValueError):
            cache.pop('k')
        assert 'k' not in cache
        _core._wait_for_deletes(5)  # its file is the deleter's (plan 37)
        assert not file.exists()


@pytest.mark.parametrize('where', sorted(DAMAGE))
def test_a_damaged_frame_is_a_miss_and_deleted_under_the_miss_policy(
    tmp_path: Path, where: str, caplog: pytest.LogCaptureFixture
) -> None:
    with planted(tmp_path, on_decode_error='miss') as cache:
        file = stored_file(tmp_path)
        flip(file, DAMAGE[where](file.read_bytes()))
        with caplog.at_level('WARNING', logger='diskcache_oxide'):
            assert cache.get('k', 'miss') == 'miss'
        assert any('could not decode' in record.getMessage() for record in caplog.records)
        assert 'k' not in cache
        _core._wait_for_deletes(5)  # its file is the deleter's (plan 37)
        assert not file.exists()
        assert cache.get('a') == 'inline'
        assert cache.check() == []


def test_a_reporting_callable_gets_the_damaged_key(tmp_path: Path) -> None:
    seen: list[tuple[Any, BaseException]] = []
    with planted(tmp_path, on_decode_error=lambda key, exc: seen.append((key, exc))) as cache:
        file = stored_file(tmp_path)
        flip(file, len(file.read_bytes()) // 2)
        assert cache.get('k') is None
        [(key, error)] = seen
        assert key == 'k' and isinstance(error, CorruptValueError)
        assert 'k' not in cache


def test_a_durable_handle_answers_a_damaged_frame_as_a_miss(tmp_path: Path) -> None:
    with planted(tmp_path):
        pass
    file = stored_file(tmp_path)
    flip(file, len(file.read_bytes()) // 2)
    with Cache(tmp_path, durable=True) as cache:
        assert cache.get('k', 'miss') == 'miss'
        assert cache.get('a') == 'inline'


def test_a_reader_that_finds_damage_part_way_raises_then_and_ever_after(tmp_path: Path) -> None:
    big = lines(40_000, seed=5)
    for policy, kept in (('raise', True), ('miss', False)):
        directory = tmp_path / policy
        with planted(directory, big, on_decode_error=policy) as cache:
            file = stored_file(directory)
            assert file.stat().st_size > 600 * KIB
            flip(file, file.stat().st_size - 100 * KIB)
            reader = cache.read('k')
            # The start of the frame is sound, and nothing has checked the rest yet.
            assert reader.read(1000) == big[:1000]
            with pytest.raises(CorruptValueError, match='compressed value is damaged'):
                while reader.read(64 * KIB):
                    pass
            for call in (reader.read, lambda: reader.read(10), lambda: reader.readinto(bytearray(10))):
                with pytest.raises(CorruptValueError):
                    call()
            assert not reader.closed
            reader.close()
            assert ('k' in cache) is kept
            _core._wait_for_deletes(5)  # removed files are the deleter thread's (plan 37)
            assert file.exists() is kept
            assert cache.get('a') == 'inline'


def test_a_reader_left_open_past_its_cache_deletes_nothing(tmp_path: Path) -> None:
    big = lines(40_000, seed=6)
    cache = planted(tmp_path, big, on_decode_error='miss')
    file = stored_file(tmp_path)
    flip(file, file.stat().st_size - 100 * KIB)
    reader = cache.read('k')
    assert reader.read(1000) == big[:1000]
    cache.close()
    with pytest.raises(CorruptValueError):
        reader.read()
    reader.close()
    assert file.exists()
    assert row(tmp_path)[0] == MODE_ZSTD_BYTES


LYING_LENGTHS = [
    ('one more', lambda n: n + 1),
    ('one less', lambda n: n - 1),
    ('half', lambda n: n // 2),
    ('zero', lambda n: 0),
    ('double', lambda n: 2 * n),
    ('a terabyte', lambda n: 2**40),
    ('the largest', lambda n: 2**63 - 1),
]


@pytest.mark.parametrize(('name', 'lie'), LYING_LENGTHS, ids=[name for name, _ in LYING_LENGTHS])
def test_a_row_that_lies_about_the_length_is_damaged_and_allocates_nothing_on_its_word(
    tmp_path: Path, name: str, lie: Any
) -> None:
    with planted(tmp_path):
        pass
    sql(tmp_path, f'UPDATE cache SET value = {lie(len(TEXT))} WHERE mode = 10')
    before = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    with Cache(tmp_path) as cache:
        with pytest.raises(CorruptValueError, match='compressed value is damaged'):
            cache.get('k')
        with cache.read('k') as reader:
            assert len(reader) == lie(len(TEXT)) or lie(len(TEXT)) > sys.maxsize
            with pytest.raises(CorruptValueError, match='compressed value is damaged'):
                reader.read()
        with cache.read('k') as reader, pytest.raises(CorruptValueError, match='compressed value is damaged'):
            for _ in reader:
                pass
        assert cache.get('a') == 'inline'
    grown = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss - before
    if sys.platform != 'darwin':
        grown *= 1024
    assert grown < 256 * MIB, f'{name}: grew by {grown / MIB:.0f} MiB'
    with Cache(tmp_path, on_decode_error='miss') as cache:
        assert cache.get('k', 'miss') == 'miss'
        assert 'k' not in cache
        assert value_files(tmp_path) == []


ROWS_THAT_CANNOT_BE = [
    ('a negative length', 'value = -1'),
    ('a null length', 'value = NULL'),
    ('a text length', "value = '5'"),
    ('a real length', 'value = 5.5'),
    ('a blob for a length', "value = x'00'"),
    ('no file', 'filename = NULL'),
]


@pytest.mark.parametrize(('name', 'change'), ROWS_THAT_CANNOT_BE, ids=[name for name, _ in ROWS_THAT_CANNOT_BE])
def test_a_compressed_row_that_cannot_be_one_is_damaged_and_check_finds_it(
    tmp_path: Path, name: str, change: str
) -> None:
    with planted(tmp_path):
        pass
    sql(tmp_path, f'UPDATE cache SET {change} WHERE mode = 10')
    with Cache(tmp_path) as cache:
        with pytest.raises(CorruptValueError):
            cache.get('k')
        with pytest.raises(CorruptValueError):
            cache.read('k')
        with pytest.raises(CorruptValueError):
            cache.get('k', read=True)
        assert cache.get('a') == 'inline'
        found = cache.check()
        assert found, name
    with Cache(tmp_path, on_decode_error='miss') as cache:
        assert cache.get('k', 'miss', read=True) == 'miss'
        assert 'k' not in cache
        assert cache.get('a') == 'inline'


def test_a_frame_that_holds_more_or_another_value_is_damaged(tmp_path: Path) -> None:
    other = lines(6_000, seed=9)
    assert len(other) == len(TEXT) and other != TEXT
    cases = {
        'two frames': zstd.compress(TEXT[: len(TEXT) // 2]) + zstd.compress(TEXT[len(TEXT) // 2 :]),
        'trailing bytes': zstd.compress(TEXT) + b'extra',
        'a longer value': zstd.compress(TEXT + b'more'),
        'a shorter value': zstd.compress(TEXT[:-1]),
        'not zstd at all': TEXT[: 100 * KIB],
        'empty': b'',
    }
    for name, frame in cases.items():
        directory = tmp_path / name.replace(' ', '-')
        with planted(directory):
            pass
        file = stored_file(directory)
        file.write_bytes(frame)
        sql(directory, f'UPDATE cache SET size = {len(frame)} WHERE mode = 10')
        with Cache(directory) as cache:
            with pytest.raises(CorruptValueError):
                cache.get('k')
            with cache.read('k') as reader, pytest.raises(CorruptValueError):
                reader.read()
            assert cache.get('a') == 'inline', name
    # A sound frame of another value of the same length is that value: the cache can't know otherwise.
    directory = tmp_path / 'swapped'
    with planted(directory):
        pass
    frame = zstd.compress(other)
    stored_file(directory).write_bytes(frame)
    sql(directory, f'UPDATE cache SET size = {len(frame)} WHERE mode = 10')
    with Cache(directory) as cache:
        assert cache.get('k') == other
