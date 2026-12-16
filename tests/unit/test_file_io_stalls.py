"""Plan 37: a stalled value-file call never holds up the rest of the interpreter.

Each test stalls one kind of filesystem call with `_set_io_delay_for_tests`, as APFS stalled metadata calls for one
to two seconds under the soak's stream lane, runs a large operation that makes that call on a worker thread, and
watches the main thread keep running Python while it waits. Before plan 37 several of these calls ran attached, so on
a GIL build the main thread froze for the whole stall. On a free-threaded build a busy loop doesn't need the other
thread at all, so the main thread also runs `gc.collect()` on every pass: that stops the world, which waits for every
attached thread, as a fork does.

Left out of sanitizer lanes D and E by name: they bound wall-clock gaps, which the sanitizers stretch.
"""

import gc
import io
import os
import threading
import time
import warnings
from collections.abc import Callable, Iterator
from pathlib import Path

import diskcache_oxide
import pytest
from diskcache_oxide import _core

STALL = 0.5
# Most the main thread may go without running while a worker sits in a stalled call. A GIL build hands the
# interpreter over every 5 ms; an attached stall would show the whole STALL.
LONGEST_GAP = 0.25
BIG = b'x' * (1 << 20)


@pytest.fixture
def cache(tmp_path: Path) -> Iterator[diskcache_oxide.Cache]:
    with diskcache_oxide.Cache(str(tmp_path / 'cache')) as c:
        yield c


def longest_gap_while(work: Callable[[], object]) -> tuple[float, float]:
    """Runs `work` on a worker thread; returns how long it took and the longest the main thread went without a turn."""
    took = 0.0
    failed: list[BaseException] = []

    def run() -> None:
        nonlocal took
        started = time.perf_counter()
        try:
            work()
        except BaseException as e:  # noqa: BLE001 - re-raised on the main thread
            failed.append(e)
        took = time.perf_counter() - started

    worker = threading.Thread(target=run)
    gap = 0.0
    last = time.perf_counter()
    worker.start()
    while worker.is_alive():
        gc.collect()
        now = time.perf_counter()
        gap = max(gap, now - last)
        last = now
    worker.join()
    if failed:
        raise failed[0]
    return took, gap


def stalled(call: str, work: Callable[[], object]) -> None:
    _core._set_io_delay_for_tests(call, STALL)
    try:
        took, gap = longest_gap_while(work)
    finally:
        _core._set_io_delay_for_tests(call, 0)
    assert took >= STALL, f'the {call} stall never happened ({took:.3f} s)'
    assert gap < LONGEST_GAP, f'the main thread waited {gap:.3f} s while a {call} call stalled'


def test_a_stalled_rename_under_a_set_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    stalled('rename', lambda: cache.set('k', BIG))


def test_a_stalled_create_under_a_set_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    stalled('create', lambda: cache.set('k', BIG))


def queued(work: Callable[[], object]) -> None:
    """A call whose stalled unlink is the deleter's (plan 37): it returns before the stall, and waiting for the
    deleter, which unlinks what's queued itself, released, holds up nobody either."""
    _core._set_io_delay_for_tests('remove', STALL)
    try:
        took, gap = longest_gap_while(work)
        assert took < LONGEST_GAP, f'the call waited {took:.3f} s for its own unlink'
        assert gap < LONGEST_GAP, f'the main thread waited {gap:.3f} s'
        waited, gap = longest_gap_while(lambda: _core._wait_for_deletes(10))
        assert gap < LONGEST_GAP, f'the main thread waited {gap:.3f} s while the deleter was waited for'
    finally:
        _core._set_io_delay_for_tests('remove', 0)


def test_a_stalled_remove_under_an_overwrite_holds_up_nobody(cache: diskcache_oxide.Cache, tmp_path: Path) -> None:
    cache.set('k', BIG)
    [old] = (tmp_path / 'cache').rglob('*.val')
    queued(lambda: cache.set('k', BIG + b'y'))
    assert not old.exists()


def test_a_stalled_remove_under_a_delete_holds_up_nobody(cache: diskcache_oxide.Cache, tmp_path: Path) -> None:
    cache.set('k', BIG)
    queued(lambda: cache.delete('k'))
    assert not list((tmp_path / 'cache').rglob('*.val'))


def test_a_stalled_discard_under_an_add_that_timed_out_holds_up_nobody(tmp_path: Path) -> None:
    # An `add` that finds its key writes no file (plan 37, decision 4), so the discard is reached by one that wrote its
    # file and then timed out behind another thread's transaction: Astra's second case.
    with diskcache_oxide.Cache(str(tmp_path / 'cache'), timeout=0.05) as cache:
        holding = threading.Event()
        done = threading.Event()

        def hold() -> None:
            with cache.transact():
                cache.set('held', 1)
                holding.set()
                done.wait(10)

        holder = threading.Thread(target=hold)
        holder.start()
        holding.wait()

        def add() -> None:
            with pytest.raises(diskcache_oxide.Timeout):
                cache.add('k', BIG)

        try:
            stalled('remove', add)
        finally:
            done.set()
            holder.join()
        assert not list((tmp_path / 'cache').rglob('*.tmp'))


def test_a_stalled_open_under_a_get_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    cache.set('k', BIG)
    stalled('open', lambda: cache.get('k'))


def test_a_stalled_rename_under_a_streamed_set_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    stalled('rename', lambda: cache.set('k', io.BytesIO(BIG), read=True))
    assert cache.get('k') == BIG


def test_a_stalled_close_under_a_streamed_set_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    stalled('close', lambda: cache.set('k', io.BytesIO(BIG), read=True))


def test_a_stalled_rename_under_a_push_holds_up_nobody(cache: diskcache_oxide.Cache) -> None:
    stalled('rename', lambda: cache.push(BIG))


def test_the_hook_refuses_an_unknown_call_or_a_bad_delay() -> None:
    with pytest.raises(ValueError, match='unknown call'):
        _core._set_io_delay_for_tests('fsync', 0.1)
    with pytest.raises(ValueError, match='positive'):
        _core._set_io_delay_for_tests('open', -1.0)
    with pytest.raises(ValueError, match='positive'):
        _core._set_io_delay_for_tests('open', float('nan'))


@pytest.mark.skipif(not hasattr(os, 'fork'), reason='needs os.fork')
def test_a_fork_lands_while_a_create_stalls(cache: diskcache_oxide.Cache) -> None:
    # The create runs before the write takes any gate level, so nothing of ours holds the fork; before plan 37 a
    # stalled call made attached held it anyway (on 3.14t, the stop-the-world waited for it). Astra's third case.
    _core._set_io_delay_for_tests('create', STALL)
    worker = threading.Thread(target=lambda: cache.set('k', BIG))
    try:
        worker.start()
        time.sleep(STALL / 5)
        with warnings.catch_warnings():
            warnings.simplefilter('ignore', DeprecationWarning)
            started = time.perf_counter()
            pid = os.fork()
            if pid == 0:
                os._exit(0)
            took = time.perf_counter() - started
        os.waitpid(pid, 0)
    finally:
        worker.join()
        _core._set_io_delay_for_tests('create', 0)
    assert took < LONGEST_GAP, f'the fork waited {took:.3f} s for a stalled create'
