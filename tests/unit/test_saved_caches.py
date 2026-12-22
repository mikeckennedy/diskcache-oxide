"""Caches written by earlier releases, saved in the repository, open and read back on every run (plan 40, step 4).

1.x promises that a cache made by 1.0 or any later 1.x opens as it is. The key bytes, the shard hash and the
codecs' bytes are pinned by golden values elsewhere; this is the whole thing at once: real directories, written by
a released wheel with `tests/fixtures/format-3/write_fixture.py`, copied, opened by this build, compared entry by
entry, written to and checked. 0.6.11's is here because it is what production upgrades from, promised or not.

A release's directory is written once and never regenerated: a change that makes this test fail has broken the
format, and the fix is in the code, not in the saved files. Each directory's manifest has a hash of every file
and of the data the script stored, so an edit to either says what it is before any entry is compared.
"""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import sys
import time
from pathlib import Path
from types import ModuleType

import diskcache_oxide
import pytest
from diskcache_oxide import Cache, FanoutCache, ForeignValueError, UnsafeValueError, _core

SAVED = Path(__file__).resolve().parents[1] / 'fixtures' / 'format-3'
RELEASES = sorted(path.parent.name for path in SAVED.glob('*/manifest.json'))


def writer() -> ModuleType:
    """The script that wrote them, for what it stored: imported by path, since its folder isn't a package."""
    spec = importlib.util.spec_from_file_location('write_fixture', SAVED / 'write_fixture.py')
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module  # A dataclass looks its own module up there.
    spec.loader.exec_module(module)
    return module


WROTE = writer()


JUNK = ('.DS_Store', '._*', 'Thumbs.db', 'desktop.ini')
"""What a file manager leaves behind. Never copied: `check()` would call one an unknown file."""


def test_the_saved_caches_are_in_the_checkout() -> None:
    # `.gitignore` has `*.sqlite`, with an exception for these. Without it a clone has the value files and no
    # databases, and opening would quietly make empty ones.
    assert '0.6.11' in RELEASES, RELEASES
    assert '1.0.12' in RELEASES, '1.x promises to open the caches 1.0 made: this one must stay'
    for release in RELEASES:
        for database in WROTE.databases(SAVED / release):
            assert database.is_file() and database.stat().st_size > 0, database
        manifest = json.loads((SAVED / release / 'manifest.json').read_text())
        assert manifest['written_by'] == release, manifest['written_by']
        assert all(way in manifest['stored'] for way in WROTE.STORED), manifest['stored']
        assert manifest['data'] == WROTE.data_hash(), (
            f"write_fixture.py's data has changed since {release} was written. It is frozen: undo the change, and "
            'cover anything new with a second script and directories of its own.'
        )
        found = {name: digest for name, digest in WROTE.files(SAVED / release).items() if not junk(name)}
        changed = sorted(
            name for name in found.keys() | manifest['files'] if found.get(name) != manifest['files'].get(name)
        )
        assert not changed, (
            f'{release}: these saved files are not the ones the release wrote (opened in place, regenerated, or '
            f'changed by line-ending conversion or the checkout): {changed}'
        )


def junk(name: str) -> bool:
    return any(Path(name).match(pattern) for pattern in JUNK)


def test_this_build_writes_the_same_caches(tmp_path: Path) -> None:
    # The script meets every build here, and not for the first time on the day a release's caches are saved.
    out = tmp_path / diskcache_oxide.__version__
    manifest = WROTE.write(out)
    assert manifest['data'] == WROTE.data_hash() and manifest['written_by'] == diskcache_oxide.__version__
    assert all(way in manifest['stored'] for way in WROTE.STORED), manifest['stored']
    with pytest.raises(SystemExit, match='written once'):
        WROTE.main(out)
    with pytest.raises(SystemExit, match='not the release that is installed'):
        WROTE.main(tmp_path / 'some-other-release')


def copy(source: Path, to: Path) -> Path:
    """A copy to write to, with every file two hours old: `check()` leaves a file it can't account for alone
    for its first hour, and a fresh clone would otherwise skip what an old checkout checks."""
    shutil.copytree(source, to, ignore=shutil.ignore_patterns(*JUNK))
    then = time.time() - 7200
    for path in to.rglob('*'):
        os.utime(path, (then, then))
    return to


@pytest.fixture(params=RELEASES)
def saved(request: pytest.FixtureRequest, tmp_path: Path) -> Path:
    """A copy of one release's saved caches: the test writes to it, and the saved ones never change."""
    to = copy(SAVED / request.param, tmp_path / request.param)
    for database in WROTE.databases(to):
        assert database.stat().st_size > 0, f'{database} is missing or empty before anything opened it'
    return to


def value_files(directory: Path) -> int:
    return len(list(directory.rglob('*.val')))


def use(
    cache: Cache | FanoutCache,
    pickling: Cache | FanoutCache,
    unregistered: Cache | FanoutCache,
    settings: dict[str, object],
    directory: Path,
) -> None:
    """Everything reads back, the refusals still refuse, and the cache takes writes and passes its check."""
    WROTE.verify(cache, pickling, settings)
    count = len(cache)
    with pytest.raises(UnsafeValueError):
        cache.get('pickle: complex')
    with pytest.raises(ForeignValueError):
        unregistered.get(('msgpack', 'point'))
    with pytest.raises(ForeignValueError):
        unregistered.get(('json', 'version'))
    assert len(cache) == count, 'a refused read keeps its entry'
    assert cache.check() == []

    files = value_files(directory)
    assert cache.set('written by this build', [1, 2]) is True
    assert cache.set('s', 'overwritten') is True
    assert cache.incr('counter', 5) == 5
    assert cache.incr(('msgpack', 'int'), 5) == 12, 'a number an earlier release stored'
    assert cache.delete(('t', 1)) is True
    assert cache.get(('t', True)) == 'a tuple holding True', 'its twin stays'
    assert cache.get(('t', 1.0)) == 'a tuple holding 1.0'
    assert cache.delete('file: bytes') is True
    assert _core._wait_for_deletes(10), "the removed file is the deleter thread's (plan 37)"
    assert value_files(directory) == files - 1, 'the saved value file went with its entry'
    assert cache.evict('group') == 1
    assert cache.evict(('group', 2)) == 1
    assert cache.get('written by this build') == [1, 2] and cache.get('s') == 'overwritten'
    assert cache.get('tagged: str') is None and cache.get('tagged: typed') is None
    assert len(cache) == count + 2 - 4
    assert cache.check(fix=True) == [], 'nothing to repair, before the VACUUM or after'
    assert cache.check() == []
    assert cache.get('packed: msgpack') == WROTE.ROWS
    assert cache.get('file: str') == WROTE.entries()['file: str']


def test_a_saved_cache_opens_reads_back_and_takes_writes(saved: Path) -> None:
    directory = saved / 'plain'
    with (
        Cache(directory, types=WROTE.types()) as cache,
        Cache(directory, pickle=True) as pickling,
        Cache(directory) as unregistered,
    ):
        assert Path(cache.directory) == directory, 'opened where it was saved, not in a subdirectory of its own'
        use(cache, pickling, unregistered, WROTE.DEFAULTS, directory)
        cache.push('pushed by this build', prefix='jobs')
        queue = [*WROTE.QUEUE, 'pushed by this build']
        assert [cache.pull(prefix='jobs')[1] for _ in queue] == queue, 'the queue in order, the new item last'
        assert cache.pull(prefix='jobs') == (None, None)


def test_a_saved_fanout_cache_opens_reads_back_and_takes_writes(saved: Path) -> None:
    directory = saved / 'fanout'
    with (
        FanoutCache(directory, types=WROTE.types()) as cache,
        FanoutCache(directory, pickle=True) as pickling,
        FanoutCache(directory) as unregistered,
    ):
        assert cache.shards == WROTE.SHARDS, 'the count it was made with, not the default'
        use(cache, pickling, unregistered, WROTE.SETTINGS, directory)


def test_a_saved_cache_evicts_what_was_saved_before_what_is_written_now(saved: Path) -> None:
    # Eviction goes by the order entries were stored in, and that numbering has to carry on past the saved rows.
    # Each write over the limit removes the `cull_limit` oldest, so these take the saved entries in the order
    # the script stored them: the JSON ones first, and the twins, stored last, not yet.
    block, blocks = WROTE.noise(100_000), 16
    with Cache(saved / 'plain', size_limit=2**20) as cache:
        assert cache.eviction_policy == 'least-recently-stored' and cache.cull_limit == 10
        count = len(cache)
        for n in range(blocks):
            cache.set(('new', n), block)
        keys = list(cache)
        assert 0 < count + blocks - len(keys) < count, 'some of the saved entries went, and not all of them'
        assert (count + blocks - len(keys)) % 10 == 0
        assert {('new', n) for n in range(blocks)} <= set(keys), 'everything written now is still here'
        assert not [key for key in keys if WROTE.is_json(key)], 'the first ones stored went first'
        for key, value in WROTE.TWINS:
            assert cache.get(key) == value, 'the last ones stored are still here'
        assert cache.check() == []


def test_a_saved_cache_opens_from_the_subdirectory_an_upgrade_leaves_it_in(saved: Path, tmp_path: Path) -> None:
    # A root that once held an older format keeps this one in a subdirectory, and still does after
    # `remove_old_formats()`. The bytes are the saved ones; only where they sit differs.
    root = tmp_path / 'root'
    inner = copy(saved / 'plain', root / 'diskcache-oxide-format-3')
    with Cache(root, types=WROTE.types()) as cache, Cache(root, pickle=True) as pickling:
        assert Path(cache.directory) == inner
        WROTE.verify(cache, pickling, WROTE.DEFAULTS)
        assert cache.check() == []
    assert sorted(path.name for path in root.iterdir()) == ['diskcache-oxide-format-3']
