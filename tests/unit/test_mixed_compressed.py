"""The last release before compression (0.5.8) and this build on one cache directory, as during a rolling
deploy (plan 35, step 4; plan 36, step 4).

A compressed value has a new mode (10 for `bytes`) in the same format 3, so an old worker opens the cache and
meets rows it has never heard of. It must refuse to read them (`ForeignValueError`) and leave them exactly as
they are, find nothing wrong in `check()`, and still remove them correctly, file and totals included, when it
deletes, overwrites, clears, expires or evicts. It must also ignore the two new `settings` rows. The rows here
are written by this build, not planted (`bench/scaling/mode8_rows.py` was the planted version, run before the
feature existed).

The old side runs the released wheel in a Python of its own named by `DCO_PREVIOUS_PYTHON`
(`scripts/mixed-version.sh` builds it); without it the tests are skipped. Each side runs in its own process.
"""

import io
import json
import os
import subprocess
from pathlib import Path
from typing import Any, Optional

import pytest
from diskcache_oxide import Cache

from .test_compression import MODE_ZSTD_BYTES, lines, row, value_files

PREVIOUS_PYTHON = os.environ.get('DCO_PREVIOUS_PYTHON')
pytestmark = pytest.mark.skipif(
    not PREVIOUS_PYTHON, reason='set DCO_PREVIOUS_PYTHON to a Python with diskcache-oxide 0.5.8'
)

MIB = 1024 * 1024
TEXT = lines(6_000, seed=58)

OLD_SIDE = """
import json, os, sys, time
import diskcache_oxide
from diskcache_oxide import Cache
assert diskcache_oxide.__version__ == '0.5.8', diskcache_oxide.__version__
directory, op = sys.argv[1], sys.argv[2]

def fill(c):
    for n in range(40):
        c.set(f'fill{n}', os.urandom(100 * 1024))
    return len(c) < 42

def expire_due(c):
    time.sleep(1.2)
    return c.expire()

OPS = {
    'get': lambda c: c.get('big'),
    'getitem': lambda c: c['big'],
    'get with expire_time and tag': lambda c: c.get('big', expire_time=True, tag=True),
    'pop': lambda c: c.pop('big'),
    'incr': lambda c: c.incr('big'),
    'add': lambda c: c.add('big', b'new'),
    'touch': lambda c: c.touch('big'),
    'contains': lambda c: 'big' in c,
    'iterkeys': lambda c: sorted(c.iterkeys()),
    'check': lambda c: len(c.check()),
    'check and fix': lambda c: len(c.check(fix=True)),
    'cull': lambda c: c.cull(),
    'expire': lambda c: c.expire(),
    'other': lambda c: (c.get('other'), c.set('new', 'from 0.5.8'), c.size_limit),
    'delete': lambda c: c.delete('big'),
    'set over it': lambda c: c.set('big', b'y' * (100 * 1024)),
    'clear': lambda c: c.clear() >= 2,
    'expire when due': expire_due,
    'evict by size': fill,
}
with Cache(directory) as cache:
    try:
        seen = repr(OPS[op](cache))
    except Exception as error:
        seen = 'raises ' + type(error).__name__
    cache.cull()
    print(json.dumps({'seen': seen, 'check': len(cache.check())}))
"""


def old(directory: Path, op: str) -> dict[str, Any]:
    assert PREVIOUS_PYTHON
    done = subprocess.run(
        [PREVIOUS_PYTHON, '-c', OLD_SIDE, str(directory), op], capture_output=True, text=True, timeout=120, cwd='/'
    )
    assert done.returncode == 0, done.stderr
    return json.loads(done.stdout)


def planted(directory: Path, expire: Optional[float] = None, **settings: Any) -> Path:
    """A cache this build wrote: a compressed value under 'big' and a plain one under 'other'."""
    with Cache(directory, **settings) as cache:
        cache.set('big', io.BytesIO(TEXT), expire, read=True)
        cache.set('other', 'plain')
    assert row(directory, 'big')[:2] == (MODE_ZSTD_BYTES, len(TEXT))
    [file] = value_files(directory)
    return file


KEPT = [
    ('get', 'raises ForeignValueError'),
    ('getitem', 'raises ForeignValueError'),
    ('get with expire_time and tag', 'raises ForeignValueError'),
    ('pop', 'raises ForeignValueError'),
    ('incr', 'raises TypeError'),
    ('add', 'False'),
    ('touch', 'True'),
    ('contains', 'True'),
    ('iterkeys', "['big', 'other']"),
    ('check', '0'),
    ('check and fix', '0'),
    ('cull', '0'),
    ('expire', '0'),
    ('other', "('plain', True, 1073741824)"),
]


@pytest.mark.parametrize(('op', 'expected'), KEPT, ids=[op for op, _ in KEPT])
def test_the_previous_release_refuses_to_read_a_compressed_value_and_leaves_it_alone(
    tmp_path: Path, op: str, expected: str
) -> None:
    file = planted(tmp_path, compress=5, compress_all=True)
    frame, before = file.read_bytes(), row(tmp_path, 'big')
    assert old(tmp_path, op) == {'seen': expected, 'check': 0}
    assert file.read_bytes() == frame
    assert row(tmp_path, 'big') == before
    with Cache(tmp_path) as cache:
        # The settings rows it never heard of are still there too.
        assert (cache.compress, cache.compress_all) == (5, True)
        assert cache.get('big') == TEXT
        assert cache.get('other') == 'plain'
        assert cache.check() == []


REMOVED = ['delete', 'set over it', 'clear', 'expire when due', 'evict by size']


@pytest.mark.parametrize('op', REMOVED)
def test_the_previous_release_removes_a_compressed_value_file_and_all(tmp_path: Path, op: str) -> None:
    file = planted(tmp_path, expire=1 if op == 'expire when due' else None, size_limit=MIB)
    seen = old(tmp_path, op)
    assert seen['check'] == 0 and 'raises' not in seen['seen'], seen
    assert not file.exists()
    with Cache(tmp_path) as cache:
        assert cache.get('big') in (None, b'y' * (100 * 1024))
        assert cache.check() == []
        assert cache.volume() < 6 * MIB
