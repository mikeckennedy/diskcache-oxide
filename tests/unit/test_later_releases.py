"""What this build does with what a later 1.x release may add to format 3 (plan 40).

1.x promises that old and new releases share a cache through a deploy, so a later release adds only what this
one leaves alone: a value mode, a `settings` row, a table, a nullable column. The rules are in the module docs
of `crates/diskcache-oxide-core/src/schema.rs`, and these tests are the older build's half of them. The later
release is played by SQL, run in another process: never a second SQLite in this one.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest
from diskcache_oxide import Cache, ForeignValueError, _core

LATER = [
    "UPDATE cache SET mode = 99 WHERE key IN ('inline', 'file')",
    "INSERT INTO settings VALUES ('a later setting', 1)",
    'CREATE TABLE later (a)',
    'ALTER TABLE cache ADD COLUMN later',
]


def later(directory: Path) -> Path:
    """A cache holding a value in the database and one in a file, both in a mode this build doesn't have,
    beside a setting, a table and a column it doesn't have either, and one entry it can read."""
    with Cache(directory) as cache:
        cache.set('inline', {'a': 1})
        cache.set('file', b'x' * 200_000)
        cache.set('known', 1)
    script = (
        'import sqlite3, sys\ncon = sqlite3.connect(sys.argv[1])\n'
        'for statement in sys.argv[2:]:\n    con.execute(statement)\ncon.commit()\ncon.close()'
    )
    subprocess.run([sys.executable, '-c', script, str(directory / 'diskcache-oxide.sqlite'), *LATER], check=True)
    return directory


def value_files(directory: Path) -> int:
    return len(list(directory.rglob('*.val')))


def test_a_later_releases_values_are_refused_and_kept(tmp_path: Path) -> None:
    directory = later(tmp_path / 'cache')
    with Cache(directory) as cache, Cache(directory, on_decode_error='miss') as missing:
        for key in ('inline', 'file'):
            with pytest.raises(ForeignValueError):
                cache.get(key)
            assert missing.get(key, 'a miss') == 'a miss'
            assert missing.pop(key, 'a miss') == 'a miss', 'a pop refuses the mode before it removes anything'
            assert key in cache, 'refused, as a miss or as an error, and still there'
        with pytest.raises(ForeignValueError), cache.read('file'):
            pass
        with pytest.raises(TypeError):
            cache.incr('inline')
        assert set(cache) == {'file', 'inline', 'known'} and len(cache) == 3
        assert value_files(directory) == 1


def test_check_leaves_a_later_releases_additions_alone(tmp_path: Path) -> None:
    directory = later(tmp_path / 'cache')
    with Cache(directory) as cache:
        assert cache.check() == []
        assert cache.check(fix=True) == [], 'nothing is damage here, so nothing is repaired'
        assert set(cache) == {'file', 'inline', 'known'}
        assert value_files(directory) == 1, "the later release's value file stays"


def test_this_build_still_writes_beside_them_and_can_replace_them(tmp_path: Path) -> None:
    directory = later(tmp_path / 'cache')
    with Cache(directory) as cache:
        assert cache.set('known', 2) is True and cache.get('known') == 2
        assert cache.set('new', [1]) is True, 'an insert works with a column this build never names'
        assert cache.set('file', 'replaced') is True and cache.get('file') == 'replaced'
        assert _core._wait_for_deletes(10), "the replaced file is the deleter thread's (plan 37)"
        assert value_files(directory) == 0, 'an overwrite takes the old value file, whatever its mode'
        assert cache.delete('inline') is True
        assert cache.expire() == 0 and cache.check() == []
        assert set(cache) == {'file', 'known', 'new'}
