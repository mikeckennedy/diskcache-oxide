"""Does a released build read a raw value file the way a streamed write would leave it? (plan 35, step 2)

Usage, with the wheel under test installed (the released 0.5.8 from PyPI for the spike):
    python bench/scaling/raw_value_file.py

A streamed write would put the raw payload in a value file and commit an ordinary `bytes` row naming it, at any
length, including under the 64 KiB spill threshold (the length isn't known until the source ends) and 0 bytes.
This stores a real spilled `bytes` value, then rewrites its file and the row's `size` (and the cache's stored total)
with `sqlite3`, the way such a write would commit them, and records what `get`, `iterkeys`, `check()`,
`check(fix=True)` and `len` do with each. Then a row under an unknown mode, as a compressed value would look to an
older build. Prints one line per case; every line must say `ok`.
"""

import os
import sqlite3
import tempfile

import diskcache_oxide

SIZES = (0, 1, 1_000, 64 * 1024 - 1, 64 * 1024, 3 * 1024 * 1024 + 7)


def place(directory: str, payload: bytes) -> None:
    with diskcache_oxide.Cache(directory) as cache:
        cache.set('big', b'x' * (100 * 1024))
    db = sqlite3.connect(os.path.join(directory, 'diskcache-oxide.sqlite'))
    (filename, old_size, mode) = db.execute('SELECT filename, size, mode FROM cache').fetchone()
    assert filename and mode == 2, (filename, mode)
    with open(os.path.join(directory, filename), 'wb') as out:
        out.write(payload)
    with db:
        db.execute('UPDATE cache SET size = ?', (len(payload),))
        db.execute('UPDATE state SET size = size - ? + ?', (old_size, len(payload)))
    db.close()


def case(size: int) -> str:
    payload = os.urandom(size)
    with tempfile.TemporaryDirectory(prefix='dco-raw-') as directory:
        place(directory, payload)
        with diskcache_oxide.Cache(directory) as cache:
            got = cache.get('big')
            keys = list(cache.iterkeys())
            warnings = cache.check()
            fixed = cache.check(fix=True)
            again = cache.get('big')
            count = len(cache)
        ok = got == payload and again == payload and keys == ['big'] and not warnings and not fixed and count == 1
        return (
            f'{size:>9} bytes: get {"same" if got == payload else repr(got)[:40]}, iterkeys {keys}, '
            f'check {len(warnings)} warning(s), check(fix=True) {len(fixed)}, len {count}: {"ok" if ok else "FAIL"}'
        )


def unknown_mode(mode: int) -> str:
    """A row under a mode this build doesn't know, as a compressed value's would be to an older build: it must be
    refused, and nothing may delete the row or its file."""
    payload = os.urandom(100 * 1024)
    with tempfile.TemporaryDirectory(prefix='dco-mode-') as directory:
        place(directory, payload)
        db = sqlite3.connect(os.path.join(directory, 'diskcache-oxide.sqlite'))
        with db:
            db.execute('UPDATE cache SET mode = ?', (mode,))
        (filename,) = db.execute('SELECT filename FROM cache').fetchone()
        db.close()
        seen = []
        with diskcache_oxide.Cache(directory) as cache:
            for name, call in (
                ('get', lambda: cache.get('big')),
                ('getitem', lambda: cache['big']),
                ('pop', lambda: cache.pop('big')),
                ('check', lambda: cache.check()),
                ('check(fix=True)', lambda: cache.check(fix=True)),
            ):
                try:
                    result = call()
                    seen.append(f'{name} -> {type(result).__name__} {result!r:.30}')
                except Exception as error:  # noqa: BLE001 - the point is to record what each call raises
                    seen.append(f'{name} raises {type(error).__name__}')
            still_there = 'big' in cache and len(cache) == 1
        file_kept = os.path.exists(os.path.join(directory, filename))
        ok = still_there and file_kept and all('raises ForeignValueError' in s for s in seen[:3])
        return (
            f'mode {mode}: {"; ".join(seen)}; row kept {still_there}, file kept {file_kept}: {"ok" if ok else "CHECK"}'
        )


if __name__ == '__main__':
    print(f'diskcache_oxide {diskcache_oxide.__version__}')
    for size in SIZES:
        print(case(size))
    print(unknown_mode(9))
