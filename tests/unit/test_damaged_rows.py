"""A row with a column of the wrong SQLite type is a miss, never an error, and `check` finds it (plan 32, D1).

One such row (a damaged page, or a hand that edited the file) used to make every `get`, `delete`,
`clear()` and `check(fix=True)` that reached it raise `OSError: Invalid column type`, and the row
stayed, so once it was the oldest every `set` that had to evict raised too. D-013 promises a damaged
row reads as a miss.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest
from diskcache_oxide import Cache, CorruptKeyError, FanoutCache, _core

BIG = b'x' * 200_000  # Past the spill threshold: stored in a value file, so the row has a filename.


def sql(directory: Path, statement: str) -> None:
    """Runs `statement` on the cache's database from another process (never a second SQLite in this one)."""
    script = (
        'import sqlite3, sys\ncon = sqlite3.connect(sys.argv[1])\ncon.execute(sys.argv[2])\ncon.commit()\ncon.close()'
    )
    database = directory / 'diskcache-oxide.sqlite'
    subprocess.run([sys.executable, '-c', script, str(database), statement], check=True, timeout=30)


def damaged(directory: Path, column: str, value: str) -> Cache:
    """A cache with a spilled value under 'k' whose row has `column` set to `value`, and 'a' untouched."""
    with Cache(directory) as cache:
        cache.set('k', BIG)
        cache.set('a', 'inline')
    sql(directory, f'UPDATE cache SET {column} = {value} WHERE filename IS NOT NULL')
    return Cache(directory)


FILE_COLUMNS = [
    ('filename', "x'fffe'"),
    ('filename', '42'),
    ('filename', "CAST(x'fffe' AS TEXT)"),  # Text that isn't UTF-8, as a flipped bit in a name leaves it.
    ('size', "'big'"),
    ('size', '1.5'),
]
ids = [f'{column}={value}' for column, value in FILE_COLUMNS]


@pytest.mark.parametrize(('column', 'value'), FILE_COLUMNS, ids=ids)
def test_a_damaged_filename_or_size_is_a_miss(tmp_path: Path, column: str, value: str) -> None:
    with damaged(tmp_path / 'c', column, value) as cache:
        assert cache.get('k', 'default') == 'default'
        assert 'k' not in cache
        with pytest.raises(KeyError):
            cache['k']
        assert cache.get('a') == 'inline'
        assert cache.delete('k') is False, 'the miss removed the damaged row'
        assert len(cache) == 1


@pytest.mark.parametrize(('column', 'value'), FILE_COLUMNS, ids=ids)
def test_a_pop_of_a_damaged_row_is_a_miss_and_removes_it(tmp_path: Path, column: str, value: str) -> None:
    # Its own cache: pop reads the row under the write lock, another path than get's.
    with damaged(tmp_path / 'c', column, value) as cache:
        assert cache.pop('k', 'default') == 'default'
        assert sorted(str(key) for key in cache) == ['a']
        assert cache.check() == [] or column == 'size', 'only a damaged size leaves the size total off'


@pytest.mark.parametrize(('column', 'value'), FILE_COLUMNS, ids=ids)
def test_a_damaged_filename_or_size_doesnt_stop_a_delete_an_overwrite_or_a_clear(
    tmp_path: Path, column: str, value: str
) -> None:
    with damaged(tmp_path / 'delete', column, value) as cache:
        assert cache.delete('k') is True
        assert list(cache) == ['a']
    with damaged(tmp_path / 'set', column, value) as cache:
        assert cache.set('k', 'new') is True
        assert cache.get('k') == 'new'
    with damaged(tmp_path / 'clear', column, value) as cache:
        assert cache.clear() == 2
        assert len(cache) == 0
    with damaged(tmp_path / 'iterate', column, value) as cache:
        assert sorted(str(key) for key in cache) == ['a', 'k']
        assert len(cache) == 2 and cache.volume() > 0


def test_a_damaged_row_that_is_the_oldest_is_evicted_like_any_other(tmp_path: Path) -> None:
    with damaged(tmp_path / 'c', 'filename', "x'fffe'") as cache:
        cache.reset('size_limit', 2**20)
        for n in range(12):
            assert cache.set(f'fill{n}', BIG) is True, 'a set that had to evict raised on the damaged row'
        assert 'k' not in cache and 'a' not in cache, 'the two oldest rows were evicted'


WRONG_TYPES = [
    ('filename', "x'fffe'", 'blob'),
    ('size', "'big'", 'text'),
    ('mode', "'two'", 'text'),
    ('store_seq', "x'00'", 'blob'),
    ('store_seq', '9223372036854775807', 'an integer too large to be one'),
    ('store_seq', '4611686018427387903', 'an integer too large to be one'),  # The last one: nothing can follow it.
    ('size', '-9223372036854775807', 'an integer no size can be'),
    ('size', '9223372036854775807', 'an integer no size can be'),
    ('expire_time', "'soon'", 'text'),
]


@pytest.mark.parametrize(('column', 'value', 'kind'), WRONG_TYPES, ids=[f'{c}={v}' for c, v, _ in WRONG_TYPES])
def test_check_reports_a_wrong_typed_column_and_fix_removes_the_row(
    tmp_path: Path, column: str, value: str, kind: str
) -> None:
    with damaged(tmp_path / 'c', column, value) as cache:
        text = [str(w.message) for w in cache.check()]
        assert any(f'its {column} is stored as {kind}' in line for line in text), text
        assert len(cache) == 2, 'a check without fix removes nothing'
        assert [str(w.message) for w in cache.check()] == text, 'and finds the same again'

        cache.check(fix=True)
        assert len(cache) == 1 and cache.get('a') == 'inline' and 'k' not in cache
        assert cache.check() == []
        _core._wait_for_deletes(5)  # removed files are the deleter thread's (plan 37)
        files = [p for p in (tmp_path / 'c').rglob('*.val')]
        assert column == 'filename' or files == [], 'a row removed by fix takes its value file with it'


def test_check_reports_a_filename_that_isnt_utf8_and_fix_removes_the_row(tmp_path: Path) -> None:
    with damaged(tmp_path / 'c', 'filename', "CAST(x'fffe' AS TEXT)") as cache:
        text = [str(w.message) for w in cache.check()]
        assert any('damaged file name in a row' in line for line in text), text
        cache.check(fix=True)
        assert len(cache) == 1 and cache.check() == []


# A damaged `store_seq`, and whether `clear()` reaches that row: only one that still compares below
# the bound, a REAL inside the range.
DAMAGED_SEQS = [
    ("'abc'", 4),
    ("x'00'", 4),
    ('1e300', 4),
    ('1500.5', 5),
    ('9223372036854775807', 4),
    ('4611686018427387904', 4),
]


@pytest.mark.parametrize(('value', 'cleared'), DAMAGED_SEQS, ids=[value for value, _ in DAMAGED_SEQS])
def test_a_damaged_store_seq_gives_no_other_key_a_repeated_number(tmp_path: Path, value: str, cleared: int) -> None:
    """Plan 32, step 8. One row's damaged `store_seq` used to decide every later sequence number: text or
    a BLOB gave each later write the same one, so `clear()` returned 0 and left rows behind, and a large
    REAL made every `set` on any key raise."""
    with damaged(tmp_path / 'c', 'store_seq', value) as cache:
        assert cache.set('b', 1) is True
        assert cache.set('c', 2) is True
        assert cache.incr('n') == 1
        assert cache.incr('n') == 2
        assert (cache.get('a'), cache.get('b'), cache.get('c')) == ('inline', 1, 2)
        first = cache.push('x')
        second = cache.push('y')
        assert cache.pull() == (first, 'x')
        assert cache.pull() == (second, 'y')
        assert cache.pull() == (None, None), 'each pushed value came back exactly once'
        assert cache.expire() == 0
        assert cache.cull() == 0
        assert cache.set('a', 'again') is True, 'an overwrite'
        # The entries stored before it started all go: 'a', 'b', 'c' and 'n'.
        assert cache.clear() == cleared
        assert [key for key in ('a', 'b', 'c', 'n') if key in cache] == []
        assert cache.set('d', 1) is True
        assert len(cache) == 1 + (5 - cleared), 'the damaged row is left for check, where clear() could not reach it'
        cache.check(fix=True)
        assert cache.check() == []
        assert cache.get('d') == 1 and len(cache) == 1


DAMAGED_STATE = [
    ('next_seq', "'abc'", 'text'),
    ('next_seq', '1500.5', 'real'),
    ('next_seq', '4611686018427387904', 'an integer too large to be one'),
    ('size', '9.3e18', 'real'),
    ('count', "x'00'", 'blob'),
]


@pytest.mark.parametrize(('column', 'value', 'kind'), DAMAGED_STATE, ids=[f'{c}={v}' for c, v, _ in DAMAGED_STATE])
def test_check_reports_a_damaged_total_or_next_number_and_fix_repairs_it(
    tmp_path: Path, column: str, value: str, kind: str
) -> None:
    # Gemini's review of plan 32, M3 and M4: `check` raised on a total of another type, said nothing
    # of a damaged next sequence number (every write then fails), and repaired neither.
    directory = tmp_path / 'c'
    with Cache(directory) as cache:
        cache.set('k', BIG)
        cache.set('n', 1)
    sql(directory, f'UPDATE state SET {column} = {value}')
    with Cache(directory) as cache:
        assert cache.get('n') == 1, 'reads go on'
        if column == 'next_seq':
            # Loudly, and never with a number another row has, or one that isn't an integer.
            with pytest.raises(OSError):
                cache.set('new', 1)
            with pytest.raises(OSError):
                cache.incr('n')
            assert cache.get('n') == 1
        text = [str(w.message) for w in cache.check()]
        assert text == [f'damaged cache state: its {column} is stored as {kind}'], text
        cache.check(fix=True)
        assert cache.check() == []
        assert cache.set('new', 1) is True and cache.incr('n') == 2
        assert len(cache) == 3 and cache.volume() > len(BIG)
        assert cache.clear() == 3


# A key or a tag that can't be read (plan 40): a type code this format doesn't have, or bytes that
# don't parse. Format 3 never gains a key encoding, so it is damage, never a newer release's entry.
UNREADABLE = [
    ("key_type = 2, key = x'ff'", 'key', True),
    ('key_type = 7', 'key', False),  # A listing leaves out a type it doesn't know; `len()` counts it.
    ("tag_type = 9, tag = 'x'", 'tag', False),
    ("tag_type = 2, tag = x'70'", 'tag', False),
]


@pytest.mark.parametrize(('change', 'column', 'listing_raises'), UNREADABLE, ids=[c for c, _, _ in UNREADABLE])
def test_check_reports_a_key_or_tag_that_cant_be_read_and_fix_removes_the_entry(
    tmp_path: Path, change: str, column: str, listing_raises: bool
) -> None:
    directory = tmp_path / 'c'
    with Cache(directory) as cache:
        cache.set('k', BIG)
        cache.set('a', 'inline')
    sql(directory, f'UPDATE cache SET {change} WHERE filename IS NOT NULL')
    with Cache(directory) as cache:
        if listing_raises:
            with pytest.raises(CorruptKeyError):
                list(cache)
        text = [str(w.message) for w in cache.check()]
        assert len(text) == 1 and text[0].startswith('damaged row ') and f"its {column} can't be read (" in text[0], (
            text
        )
        assert len(cache) == 2, 'a check without fix removes nothing'
        cache.check(fix=True)
        assert cache.check() == []
        assert list(cache) == ['a'] and len(cache) == 1
        assert cache.volume() < len(BIG), 'its value file went with it'


def test_a_fanout_check_reports_an_entry_in_the_wrong_shard_and_fix_removes_it(tmp_path: Path) -> None:
    # What a damaged key that still parses looks like: a good key, in a shard no lookup for it reads.
    directory = tmp_path / 'f'
    with FanoutCache(directory, shards=2) as cache:
        here = next(f'k{n}' for n in range(100) if cache.shard_of(f'k{n}') == 0)
        there = next(f'k{n}' for n in range(100) if cache.shard_of(f'k{n}') == 1)
        cache.set(here, 1)
        cache.set('other', 2)
    shard = next(path.parent for path in sorted(directory.rglob('diskcache-oxide.sqlite')) if path.parent != directory)
    sql(shard, f"UPDATE cache SET key = '{there}' WHERE key = '{here}'")
    with FanoutCache(directory, shards=2) as cache:
        assert there in list(cache) and cache.get(there) is None, 'listed, and never found'
        text = [str(w.message) for w in cache.check()]
        assert len(text) == 1 and text[0].startswith('misplaced row '), text
        cache.check(fix=True)
        assert cache.check() == []
        assert list(cache) == ['other']


MARKER = 'marker-key-0123456789'
TABLE_LEAF, INDEX_LEAF = 0x0D, 0x0A  # SQLite's page kinds.


def flip(directory: Path, page_kind: int, byte: int) -> None:
    """Sets the last byte of `MARKER` to `byte` in the one page of `page_kind` that holds it: what one bad page
    does, changing the table's copy of a key or the index's, never both. The cache must be closed."""
    database = directory / 'diskcache-oxide.sqlite'
    data = bytearray(database.read_bytes())
    size = int.from_bytes(data[16:18], 'big')
    size = 65536 if size == 1 else size
    marker = MARKER.encode()
    hits = []
    at = data.find(marker)
    while at != -1:
        start = at // size * size
        if data[100 if start == 0 else start] == page_kind:
            hits.append(at)
        at = data.find(marker, at + 1)
    assert len(hits) == 1, hits
    data[hits[0] + len(marker) - 1] = byte
    database.write_bytes(data)


def flipped(directory: Path, page_kind: int, byte: int = 0xFF, other: str = 'a') -> Cache:
    with Cache(directory) as cache:
        cache.set(MARKER, 1)
        cache.set(other, 2)
        assert cache.checkpoint() is True, 'every page is in the main file'
    flip(directory, page_kind, byte)
    return Cache(directory)


def test_fix_rebuilds_the_indexes_before_it_removes_a_key_damaged_in_the_table(tmp_path: Path) -> None:
    with flipped(tmp_path / 'c', TABLE_LEAF) as cache:
        with pytest.raises(CorruptKeyError):
            list(cache)
        text = [str(w.message) for w in cache.check()]
        assert any("its key can't be read" in line for line in text), text
        assert 'indexes rebuilt from the table' not in text, 'nothing is rebuilt without fix'
        text = [str(w.message) for w in cache.check(fix=True)]
        assert 'indexes rebuilt from the table' in text, text
        assert cache.check() == []
        assert list(cache) == ['a'] and cache.get('a') == 2


def test_fix_heals_a_key_damaged_in_the_index_and_keeps_its_entry(tmp_path: Path) -> None:
    with flipped(tmp_path / 'c', INDEX_LEAF) as cache:
        assert cache.check() != []
        text = [str(w.message) for w in cache.check(fix=True)]
        assert 'indexes rebuilt from the table' in text and not any('damaged row' in line for line in text), text
        assert cache.check() == []
        assert cache.get(MARKER) == 1 and set(cache) == {'a', MARKER}


def test_fix_repairs_nothing_when_the_indexes_cant_be_rebuilt(tmp_path: Path) -> None:
    # The table's copy of one key damaged into another entry's key: no unique index fits both.
    with flipped(tmp_path / 'c', TABLE_LEAF, byte=ord('A'), other=MARKER[:-1] + 'A') as cache:
        text = [str(w.message) for w in cache.check(fix=True)]
        refused = [
            line for line in text if line.startswith("the indexes couldn't be rebuilt, so nothing was repaired: ")
        ]
        assert len(refused) == 1 and 'UNIQUE' in refused[0], text
        assert len(cache) == 2


def test_check_with_fix_runs_beside_writers_on_a_damaged_cache(tmp_path: Path) -> None:
    # The soak never calls check(), so this is where a repair meets live traffic: nothing but a
    # Timeout may be raised, and every entry the writers own ends as they last left it.
    import threading

    cache = flipped(tmp_path / 'c', TABLE_LEAF)
    stop = threading.Event()
    failures: list[BaseException] = []
    final: dict[str, object] = {}

    def write(worker: int) -> None:
        last: dict[str, object] = {}
        n = 0
        try:
            while not stop.is_set():
                key = f'w{worker}:{n % 20}'
                n += 1
                if n % 5 == 0:
                    cache.delete(key, retry=True)
                    last[key] = None
                else:
                    cache.set(key, n, retry=True)
                    last[key] = n
                assert cache.get(key, retry=True) == last[key]
        except BaseException as error:
            failures.append(error)
        final.update(last)

    threads = [threading.Thread(target=write, args=(worker,)) for worker in range(4)]
    for thread in threads:
        thread.start()
    try:
        text = [str(w.message) for w in cache.check(fix=True, retry=True)]
    finally:
        stop.set()
        for thread in threads:
            thread.join()
    assert failures == []
    assert 'indexes rebuilt from the table' in text, text
    assert final and all(cache.get(key) == value for key, value in final.items())
    assert cache.check() == []
    assert MARKER not in list(cache)
    cache.close()


def test_a_healthy_fanout_of_every_key_and_tag_type_has_nothing_to_fix(tmp_path: Path) -> None:
    # The shard test must never fire on a key routing put there: fix would delete the entry.
    keys = ['s', b'b', 0, -7, 2**62, 1.5, True, None, ('t', 1, (b'x', None)), ()]
    with FanoutCache(tmp_path / 'f', shards=8) as cache:
        for n, key in enumerate(keys * 20):
            unique = key if n < len(keys) else (key, n)
            cache.set(unique, n, tag=keys[n % len(keys)])
        count = len(cache)
        assert count == len(keys) * 20
        assert cache.check() == []
        assert cache.check(fix=True) == []
        assert len(cache) == count


def test_clear_still_empties_a_cache_whose_next_number_is_damaged(tmp_path: Path) -> None:
    directory = tmp_path / 'c'
    with Cache(directory) as cache:
        cache.set('k', BIG)
        cache.set('a', 'inline', tag='t')
    sql(directory, "UPDATE state SET next_seq = 'abc'")
    with Cache(directory) as cache:
        assert cache.evict('t') == 1
        assert cache.clear() == 1
        assert len(cache) == 0
