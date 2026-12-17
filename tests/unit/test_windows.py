"""What deleting a cache directory does on Windows, and paths past MAX_PATH (plan 25, step 4).

On Windows a file can't be deleted while SQLite has it open (SQLite doesn't share delete), so a cache's
directory can't be removed while any handle on it is open, and `close()` must release every handle for
it to be (D-018). The checks after `close()` run everywhere.
"""

from __future__ import annotations

import shutil
import sys
from pathlib import Path

import pytest
from diskcache_oxide import Cache, FanoutCache, _core

BIG = 100_000  # spilled to a value file

windows_only = pytest.mark.skipif(sys.platform != 'win32', reason='Windows only: deleting an open file')


@pytest.mark.parametrize('fanout', [False, True])
def test_a_closed_cache_directory_can_be_removed_and_made_again(tmp_path: Path, fanout: bool) -> None:
    directory = tmp_path / 'c'
    cache = FanoutCache(directory, shards=4) if fanout else Cache(directory)
    for i in range(20):
        cache.set(f'k{i}', b'x' * BIG if i % 2 else i)
    assert cache.get('k1') == b'x' * BIG
    cache.close()
    shutil.rmtree(directory)  # nothing left open, so this works on Windows too
    again = FanoutCache(directory, shards=4) if fanout else Cache(directory)
    assert again.get('k1') is None
    again.set('k1', 1)
    assert again.get('k1') == 1
    again.close()
    shutil.rmtree(directory)


@windows_only
def test_an_open_cache_directory_cant_be_removed_and_the_cache_keeps_working(tmp_path: Path) -> None:
    directory = tmp_path / 'c'
    cache = Cache(directory)
    cache.set('small', 1)
    cache.set('big', b'x' * BIG)
    with pytest.raises(PermissionError):
        shutil.rmtree(directory)
    # rmtree removed what nothing held open (the value file) and stopped at the database.
    assert cache.get('small') == 1
    assert cache.get('big') is None, 'its value file was removed: a miss, and the row goes (D-013)'
    assert 'big' not in cache
    cache.set('big', b'y' * BIG)
    assert cache.get('big') == b'y' * BIG
    cache.close()
    shutil.rmtree(directory)


# -- an open `ValueReader` (plan 36, step 5) --------------------------------------------------------
#
# A reader holds its value file open after the cache is closed (D-017's one exception). Its handle shares
# delete, so the key can be deleted, overwritten or evicted under it on Windows as anywhere. On a current
# Windows and a local NTFS disk the deleted file's name goes at once, as on Unix, and the directory can be
# removed under the reader. Where Windows lacks POSIX deletes (FAT, exFAT, SMB, older builds) the name stays,
# delete-pending, until the reader closes, and the directory with it.


def text(size: int) -> bytes:
    return (b'a line of text that zstd shrinks well\n' * (size // 38 + 1))[:size]


@pytest.mark.parametrize('compressed', [False, True])
def test_a_directory_can_be_removed_once_its_readers_and_the_cache_are_closed(tmp_path: Path, compressed: bool) -> None:
    import io
    import os

    directory = tmp_path / 'c'
    data = text(4 * BIG) if compressed else os.urandom(4 * BIG)
    cache = Cache(directory)
    cache.set('k', io.BytesIO(data), read=True)
    reader = cache.read('k')
    assert reader.seekable() is not compressed
    assert reader.read(1000) == data[:1000]
    # Deleted under the reader: it reads its version to the end, on every platform.
    assert cache.delete('k')
    assert reader.read() == data[1000:]
    reader.close()
    assert cache.check() == []
    _core._wait_for_deletes(5.0)  # The delete's file is the deleter thread's (D-070).
    assert not list(directory.rglob('*.val')) and not list(directory.rglob('*.tmp'))
    cache.close()
    shutil.rmtree(directory)


@pytest.mark.parametrize('compressed', [False, True])
def test_an_open_reader_outlives_its_value_and_the_directory(tmp_path: Path, compressed: bool) -> None:
    import io
    import os

    directory = tmp_path / 'c'
    data = text(4 * BIG) if compressed else os.urandom(4 * BIG)
    cache = Cache(directory)
    cache.set('k', io.BytesIO(data), read=True)
    reader = cache.read('k')
    assert cache.delete('k')
    # The name may be delete-pending while the reader holds the file (see above). Young, it is never
    # reported, and `fix` must leave the cache sound whether or not it can remove the name yet.
    assert cache.check() == []
    cache.check(fix=True)
    assert cache.set('k', io.BytesIO(data), read=True)
    assert cache.get('k') == data
    cache.close()
    try:
        shutil.rmtree(directory)
    except OSError:
        assert sys.platform == 'win32', 'only a Windows filesystem without POSIX deletes may refuse'
    assert reader.read() == data
    reader.close()
    if directory.exists():
        shutil.rmtree(directory)


# macOS caps a whole path at PATH_MAX, 1,024 bytes, so 2,000 can't even be created there.
# SQLite's unix VFS caps a database path at 512 bytes (MAX_PATHNAME, not configurable), and macOS caps a
# whole path at 1,024, so only Windows reaches 2,000.
windows_only_length = pytest.mark.skipif(sys.platform != 'win32', reason="past SQLite's 512-byte unix MAX_PATHNAME")


@pytest.mark.parametrize('length', [300, pytest.param(2_000, marks=windows_only_length)])
@pytest.mark.parametrize('fanout', [False, True])
def test_a_cache_past_max_path_works(tmp_path: Path, fanout: bool, length: int) -> None:
    # The core's own test covers a process that isn't long-path aware; python.exe is, so this one
    # checks the whole stack, value files and FanoutCache's shard paths included.
    directory = tmp_path
    while len(str(directory / '00' / 'diskcache-oxide.sqlite-journal')) < length:
        directory = directory / ('d' * 40)
    cache = FanoutCache(directory, shards=2) if fanout else Cache(directory)
    cache.set('small', 1)
    cache.set('big', b'x' * BIG)
    assert cache.get('small') == 1 and cache.get('big') == b'x' * BIG
    assert cache.check() == []
    cache.close()
