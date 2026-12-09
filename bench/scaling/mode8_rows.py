"""What does a released build do with a real compressed row? (plan 35, step 4, redoing step 2 with real rows)

Usage, with the wheel under test installed (0.5.8 and 0.5.9 for the spike):
    python bench/scaling/mode8_rows.py

Plan 35 stores a compressed value as a zstd frame in a value file under a new mode, 8, with the uncompressed length
as an INTEGER in the row's `value` column and the file's length in `size`. A build from before that mode will meet
such rows during a rolling deploy. This stores an ordinary spilled `bytes` value, then turns it into exactly that
row with `sqlite3` and the standard library's zstd, and records what every operation an old worker might run does
with it. Reads must refuse it with `ForeignValueError` and delete nothing; `check` must find nothing wrong and fix
nothing; the operations that remove a row (delete, overwrite, pop is a read so it refuses, clear, expire, eviction)
must take the file with it and leave the totals right. Prints one line per case; every line must say `ok`.
"""

import os
import sqlite3
import tempfile
import time
from collections.abc import Callable
from compression import zstd
from typing import Optional

import diskcache_oxide

# Compressed `bytes` as 0.6.10 writes it: 8 (the compressed marker) plus `bytes`' own mode, 2. The
# spike ran this with a bare 8; an old build treats every mode it doesn't know the same way.
MODE_ZSTD_BYTES = 10
RAW = b''.join(
    b'{"episode": %d, "id": "%s", "tags": ["cache", "zstd"]}\n' % (n, os.urandom(12).hex().encode())
    for n in range(40_000)
)
MIB = 1024 * 1024


class Planted:
    """A cache directory holding one compressed row, `big`, and one ordinary key, `other`."""

    def __init__(self, directory: str, expire: Optional[float] = None) -> None:
        self.directory = directory
        with diskcache_oxide.Cache(directory) as cache:
            cache.set('big', b'x' * (100 * 1024), expire=expire)
            cache.set('other', 'plain')
        self.frame = zstd.compress(RAW, 3)
        db = sqlite3.connect(os.path.join(directory, 'diskcache-oxide.sqlite'))
        (filename, old_size, mode) = db.execute(
            "SELECT filename, size, mode FROM cache WHERE filename != ''"
        ).fetchone()
        assert filename and mode == 2, (filename, mode)
        self.path = os.path.join(directory, filename)
        with open(self.path, 'wb') as out:
            out.write(self.frame)
        with db:
            db.execute(
                'UPDATE cache SET mode = ?, value = ?, size = ? WHERE filename = ?',
                (MODE_ZSTD_BYTES, len(RAW), len(self.frame), filename),
            )
            db.execute('UPDATE state SET size = size - ? + ?', (old_size, len(self.frame)))
        db.close()

    def file_intact(self) -> bool:
        if not os.path.exists(self.path):
            return False
        with open(self.path, 'rb') as source:
            return zstd.decompress(source.read()) == RAW

    def row(self) -> Optional[tuple]:
        db = sqlite3.connect(os.path.join(self.directory, 'diskcache-oxide.sqlite'))
        try:
            return db.execute('SELECT mode, value, size FROM cache WHERE filename != ?', ('',)).fetchone()
        finally:
            db.close()

    def untouched(self) -> bool:
        return self.row() == (MODE_ZSTD_BYTES, len(RAW), len(self.frame)) and self.file_intact()


def outcome(call: Callable[[], object]) -> str:
    try:
        result = call()
    except Exception as error:  # noqa: BLE001 - the point is to record what each call raises
        return f'raises {type(error).__name__}'
    return f'-> {result!r:.40}'


def kept(name: str, call: Callable[[diskcache_oxide.Cache], object], expect: str) -> str:
    """An operation that must leave the row and its file exactly as they were."""
    with tempfile.TemporaryDirectory(prefix='dco-mode8-') as directory:
        planted = Planted(directory)
        with diskcache_oxide.Cache(directory) as cache:
            seen = outcome(lambda: call(cache))
            present = 'big' in cache and len(cache) == 2
            other = cache.get('other')
            warnings = cache.check()
        ok = seen == expect and present and other == 'plain' and planted.untouched() and not warnings
        return f'{name}: {seen}; row and file untouched {planted.untouched()}, check {len(warnings)} warning(s): ' + (
            'ok' if ok else f'CHECK (expected {expect})'
        )


def removed(name: str, call: Callable[[diskcache_oxide.Cache], object], expire: Optional[float] = None) -> str:
    """An operation that removes or replaces the row: the frame's file must go, and the totals must still add up."""
    with tempfile.TemporaryDirectory(prefix='dco-mode8-') as directory:
        planted = Planted(directory, expire=expire)
        with diskcache_oxide.Cache(directory, size_limit=MIB) as cache:
            seen = outcome(lambda: call(cache))
            cache.cull()
            gone = planted.row() in (None, (2, None, 100 * 1024)) and not os.path.exists(planted.path)
            warnings = cache.check()
            volume = cache.volume()
        ok = gone and not warnings and 'raises' not in seen
        return (
            f'{name}: {seen}; frame file removed {gone}, check {len(warnings)} warning(s), '
            f'volume {volume:,}: {"ok" if ok else "CHECK"}'
        )


def fill(cache: diskcache_oxide.Cache) -> int:
    """Push the cache well past its 1 MiB limit so eviction has to take `big` (the oldest entry by store time)."""
    for n in range(40):
        cache.set(f'fill{n}', os.urandom(100 * 1024))
    return len(cache)


def wait_then_expire(cache: diskcache_oxide.Cache) -> int:
    time.sleep(1.1)
    return cache.expire()


if __name__ == '__main__':
    print(f'diskcache_oxide {diskcache_oxide.__version__}, frame {len(zstd.compress(RAW, 3)):,} of {len(RAW):,} bytes')
    refused = 'raises ForeignValueError'
    for line in (
        kept('get', lambda c: c.get('big'), refused),
        kept('getitem', lambda c: c['big'], refused),
        kept('get(expire_time, tag)', lambda c: c.get('big', expire_time=True, tag=True), refused),
        kept('pop', lambda c: c.pop('big'), refused),
        kept('incr', lambda c: c.incr('big'), 'raises TypeError'),
        kept('decr', lambda c: c.decr('big'), 'raises TypeError'),
        kept('add', lambda c: c.add('big', b'new'), '-> False'),
        kept('touch', lambda c: c.touch('big'), '-> True'),
        kept('contains', lambda c: 'big' in c, '-> True'),
        kept('iterkeys', lambda c: sorted(c.iterkeys(), key=str), "-> ['big', 'other']"),
        kept('check', lambda c: c.check(), '-> []'),
        kept('check(fix=True)', lambda c: c.check(fix=True), '-> []'),
        kept('cull (under the limit)', lambda c: c.cull(), '-> 0'),
        kept('expire (nothing due)', lambda c: c.expire(), '-> 0'),
        removed('delete', lambda c: c.delete('big')),
        removed('del', lambda c: c.__delitem__('big')),
        removed('set over it', lambda c: c.set('big', b'y' * (100 * 1024))),
        removed('clear', lambda c: c.clear()),
        removed('expire (due)', wait_then_expire, expire=1),
        removed('eviction', fill),
    ):
        print(line)
