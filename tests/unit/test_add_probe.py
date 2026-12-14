"""Plan 37, decision 4: a large `add` asks, without waiting, whether its key is live before it writes a value file.

An `add` that finds its key stores nothing, so the file it used to write first was created and discarded for nothing,
two filesystem calls that can each stall on a busy volume. Each test stalls value-file creates, so a create that
happens shows up as a slow call.
"""

import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest
from diskcache_oxide import Cache, FanoutCache, _core

BIG = b'x' * (1 << 18)
STALL = 0.4


@pytest.fixture
def stalled_creates() -> Iterator[None]:
    _core._set_io_delay_for_tests('create', STALL)
    try:
        yield
    finally:
        _core._set_io_delay_for_tests('create', 0)


def timed(work: Callable[[], object]) -> tuple[object, float]:
    started = time.perf_counter()
    result = work()
    return result, time.perf_counter() - started


def test_an_add_on_a_live_key_writes_no_file(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', BIG)
        _core._set_io_delay_for_tests('create', STALL)
        try:
            added, took = timed(lambda: cache.add('k', BIG + b'y'))
        finally:
            _core._set_io_delay_for_tests('create', 0)
        assert added is False
        assert took < STALL / 2, f'the add made a value file ({took:.3f} s)'
        assert cache.get('k') == BIG
        assert len(list((tmp_path / 'c').rglob('*.val'))) == 1
        assert not list((tmp_path / 'c').rglob('*.tmp'))


@pytest.mark.usefixtures('stalled_creates')
def test_an_add_on_a_missing_or_expired_key_still_stores(tmp_path: Path) -> None:
    now = [1000.0]
    with Cache(tmp_path / 'c', clock=lambda: now[0]) as cache:
        assert cache.add('missing', BIG)
        cache.set('expiring', b'v', expire=10)
        now[0] += 10  # Expires exactly now: expired, as diskcache counts it.
        assert cache.add('expiring', BIG)
        assert cache.get('expiring') == BIG


def test_delete_then_add_inside_one_transaction_stores(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        cache.set('k', BIG)
        with cache.transact():
            assert cache.delete('k')
            # The probe sees this thread's uncommitted delete, not the committed row.
            assert cache.add('k', BIG + b'z')
        assert cache.get('k') == BIG + b'z'


def test_a_fanout_shard_probes_as_a_cache_does(tmp_path: Path) -> None:
    with FanoutCache(tmp_path / 'f', shards=4) as cache:
        cache.set('k', BIG)
        _core._set_io_delay_for_tests('create', STALL)
        try:
            added, took = timed(lambda: cache.add('k', BIG))
        finally:
            _core._set_io_delay_for_tests('create', 0)
        assert added is False
        assert took < STALL / 2, f'the add made a value file ({took:.3f} s)'


def test_a_small_add_is_unchanged(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        assert cache.add('k', 1)
        assert not cache.add('k', 2)
        assert cache.get('k') == 1


def test_an_add_racing_deletes_never_refuses_a_key_missing_throughout(tmp_path: Path) -> None:
    # The key is this thread's alone and gone before each add; the other thread only deletes it (a
    # no-op) and churns a different large key, so the probe must never answer for the wrong key or a
    # stale row.
    stop = threading.Event()

    def churn(cache: Cache) -> None:
        while not stop.is_set():
            cache.delete('k')
            cache.set('other', BIG)
            cache.delete('other')

    with Cache(tmp_path / 'c') as cache:
        other = threading.Thread(target=churn, args=(cache,))
        other.start()
        try:
            for _ in range(200):
                cache.delete('k')
                assert cache.add('k', BIG), 'an add refused a key that was missing'
        finally:
            stop.set()
            other.join()
