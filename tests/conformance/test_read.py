"""Values stored from a file and read back as one: `set(..., read=True)`, `get(..., read=True)` and `read()`.

The oracle for plan 35's streamed values. Every test needs the `read` feature, so it runs against diskcache and the
community fork and is skipped on oxide until the feature is built; the design then marks each deliberate
difference with its `D-NNN`.
"""

import io
import os
import sys
from pathlib import Path
from typing import Any

import pytest

from tests.conformance.backends import Backend
from tests.conformance.conftest import FakeClock

pytestmark = pytest.mark.requires('read')

MIB = 1024 * 1024


def drain(file: Any) -> bytes:
    """Reads a returned file to the end in 1 MiB chunks, then closes it."""
    try:
        parts = []
        while chunk := file.read(MIB):
            parts.append(chunk)
        return b''.join(parts)
    finally:
        file.close()


@pytest.mark.parametrize('size', [0, 1, 1_000, 3 * MIB + 7])
def test_a_value_set_from_a_file_reads_back_three_ways(cache: Any, size: int) -> None:
    payload = os.urandom(size)
    assert cache.set('k', io.BytesIO(payload), read=True) is True
    assert cache.get('k') == payload
    assert cache['k'] == payload
    assert drain(cache.get('k', read=True)) == payload
    assert drain(cache.read('k')) == payload


def test_the_returned_file_is_binary_and_seekable(cache: Any) -> None:
    cache.set('k', io.BytesIO(b'0123456789'), read=True)
    file = cache.read('k')
    try:
        assert file.read(4) == b'0123'
        assert file.seekable()
        file.seek(6)
        assert file.read() == b'6789'
    finally:
        file.close()


def test_a_value_set_from_a_real_file_on_disk(cache: Any, tmp_path: Path) -> None:
    source = tmp_path / 'source.bin'
    payload = os.urandom(2 * MIB)
    source.write_bytes(payload)
    with source.open('rb') as file:
        assert cache.set('k', file, read=True) is True
    assert drain(cache.read('k')) == payload


def test_read_of_a_missing_key_raises_key_error(cache: Any) -> None:
    with pytest.raises(KeyError):
        cache.read('missing')


def test_get_read_of_a_missing_key_returns_the_default(cache: Any) -> None:
    assert cache.get('missing', read=True) is None
    assert cache.get('missing', 'fallback', read=True) == 'fallback'


def test_read_true_with_a_bytes_or_str_value_stores_the_value_itself(cache: Any) -> None:
    """With `read=True`, a `bytes` or `str` value is stored as that value, not read as a file."""
    assert cache.set('b', b'raw', read=True) is True
    assert cache.set('s', 'text', read=True) is True
    assert cache.get('b') == b'raw'
    assert cache.get('s') == 'text'


def test_read_true_with_an_iterator_of_chunks_raises_attribute_error(cache: Any) -> None:
    """diskcache reads the source with `.read()` only; an iterator of chunks has none."""
    with pytest.raises(AttributeError):
        cache.set('k', iter([b'a', b'b']), read=True)
    assert 'k' not in cache


@pytest.mark.parametrize(
    ('value', 'expected'),
    [
        pytest.param(b'short bytes', b'short bytes', id='short-bytes'),
        pytest.param('text', 'text', id='str'),
        pytest.param(5, 5, id='int'),
    ],
)
def test_read_of_a_value_not_in_a_file_returns_the_value_itself(cache: Any, value: Any, expected: Any) -> None:
    """Upstream bug 20: `read()` is documented to return a binary file, but returns the stored value."""
    cache.set('k', value)
    assert cache.read('k') == expected
    assert cache.get('k', read=True) == expected


def test_read_of_a_large_bytes_value_returns_a_file(cache: Any) -> None:
    payload = os.urandom(256 * 1024)
    cache.set('k', payload)
    assert drain(cache.read('k')) == payload


def test_get_read_with_expire_time_and_tag_returns_the_file_first(cache: Any, fake_clock: FakeClock) -> None:
    cache.set('k', io.BytesIO(b'tagged'), read=True, expire=100, tag='T')
    file, expire_time, tag = cache.get('k', read=True, expire_time=True, tag=True)
    assert drain(file) == b'tagged'
    assert expire_time == pytest.approx(fake_clock.now + 100)
    assert tag == 'T'


def test_an_expired_file_value_is_a_miss_for_every_read(cache: Any, fake_clock: FakeClock) -> None:
    cache.set('k', io.BytesIO(b'soon gone'), read=True, expire=10)
    fake_clock.advance(10)
    assert cache.get('k') is None
    assert cache.get('k', read=True) is None
    with pytest.raises(KeyError):
        cache.read('k')


def test_add_with_read_true_adds_only_a_missing_key(cache: Any) -> None:
    assert cache.add('k', io.BytesIO(b'first'), read=True) is True
    assert cache.add('k', io.BytesIO(b'second'), read=True) is False
    assert drain(cache.read('k')) == b'first'


def test_pop_of_a_file_value_returns_its_bytes(cache: Any) -> None:
    cache.set('k', io.BytesIO(b'popped'), read=True)
    assert cache.pop('k') == b'popped'
    assert 'k' not in cache


def test_incr_on_a_file_value_raises_type_error(cache: Any) -> None:
    cache.set('k', io.BytesIO(b'1'), read=True)
    with pytest.raises(TypeError):
        cache.incr('k')


@pytest.mark.skipif(sys.platform == 'win32', reason='an open file survives its unlink on POSIX only')
@pytest.mark.parametrize('change', ['overwrite', 'delete'])
def test_an_open_file_keeps_reading_the_version_it_opened(cache: Any, change: str) -> None:
    old = os.urandom(300_000)
    cache.set('k', io.BytesIO(old), read=True)
    file = cache.read('k')
    if change == 'overwrite':
        cache.set('k', b'new')
    else:
        cache.delete('k')
    assert drain(file) == old
    assert cache.get('k') == (b'new' if change == 'overwrite' else None)


def test_a_fanout_cache_stores_and_reads_files(backend: Backend, cache_dir: Path) -> None:
    fanout = backend.make_fanout_cache(cache_dir, shards=4)
    try:
        payload = os.urandom(MIB)
        assert fanout.set('k', io.BytesIO(payload), read=True) is True
        assert fanout.get('k') == payload
        assert drain(fanout.get('k', read=True)) == payload
        assert drain(fanout.read('k')) == payload
        with pytest.raises(KeyError):
            fanout.read('missing')
    finally:
        fanout.close()


def test_a_failing_source_stores_nothing(cache: Any) -> None:
    class Failing(io.RawIOBase):
        def __init__(self) -> None:
            self.calls = 0

        def readable(self) -> bool:
            return True

        def read(self, size: int = -1) -> bytes:
            self.calls += 1
            if self.calls > 2:
                raise OSError('source failed')
            return b'x' * 1024

    cache.set('k', b'before')
    with pytest.raises(OSError, match='source failed'):
        cache.set('k', Failing(), read=True)
    assert cache.get('k') == b'before'
