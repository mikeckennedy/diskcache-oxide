"""Plan 37's deleter thread, seen from Python: value files a write replaced or removed are unlinked off the caller's
thread, the thread is stopped for every fork as the maintenance thread is, and a clean exit leaves no files behind.
"""

import subprocess
import sys
import textwrap
from pathlib import Path

import pytest
from diskcache_oxide import Cache, _core

from tests.platforms import unix_only
from tests.unit.test_maintenance import FORK_WARNING, a_joined_thread_leaves_this_interpreter_multithreaded

BIG = b'x' * (1 << 18)


def run(script: str, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, '-W', 'always', '-c', textwrap.dedent(script), *args],
        capture_output=True,
        text=True,
        timeout=60,
    )


def value_files(directory: Path) -> list[Path]:
    return sorted(directory.rglob('*.val'))


def test_a_delete_returns_before_its_file_goes_and_a_wait_sees_it_gone(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        for i in range(10):
            cache.set(f'k{i}', BIG)
        assert len(value_files(tmp_path / 'c')) == 10
        for i in range(10):
            assert cache.delete(f'k{i}')
        assert _core._wait_for_deletes(10)
        assert value_files(tmp_path / 'c') == []


def test_close_waits_for_the_stores_files(tmp_path: Path) -> None:
    # `close()` then removing the directory is the usual teardown: the last close waits for the deleter, so nothing
    # unlinks under a caller that's walking the directory.
    cache = Cache(tmp_path / 'c')
    for i in range(20):
        cache.set(f'k{i}', BIG)
    _core._set_io_delay_for_tests('remove', 0.01)
    try:
        for i in range(20):
            cache.delete(f'k{i}')
        cache.close()
    finally:
        _core._set_io_delay_for_tests('remove', 0)
    assert value_files(tmp_path / 'c') == []


def test_check_never_reports_a_file_a_queued_unlink_is_about_to_remove(tmp_path: Path) -> None:
    with Cache(tmp_path / 'c') as cache:
        for i in range(10):
            cache.set(f'k{i}', BIG)
        _core._set_io_delay_for_tests('remove', 0.05)
        try:
            for i in range(10):
                cache.delete(f'k{i}')
            findings = cache.check()
        finally:
            _core._set_io_delay_for_tests('remove', 0)
        assert findings == [], findings


@pytest.mark.skipif(sys.platform == 'win32', reason='no fork() on Windows')
def test_forking_with_the_deleter_busy_never_warns_and_both_sides_carry_on(tmp_path: Path) -> None:
    script = """
        import os, sys, time
        from pathlib import Path
        from diskcache_oxide import Cache, _core
        directory = Path(sys.argv[1])
        cache = Cache(directory, maintenance_interval=0)
        for i in range(20):
            cache.set(f'k{i}', b'x' * (1 << 18))
        # Every unlink stalls, so the deleter is mid-job when the fork comes, with more queued.
        _core._set_io_delay_for_tests('remove', 0.05)
        for i in range(20):
            cache.delete(f'k{i}')
        time.sleep(0.02)
        started = time.monotonic()
        pid = os.fork()
        if pid == 0:
            # The parent's queue isn't the child's: nothing to wait for, and nothing unlinked here.
            waited = time.monotonic()
            ok = _core._wait_for_deletes(5) and time.monotonic() - waited < 0.5
            os._exit(0 if ok else 3)
        print('fork', round(time.monotonic() - started, 3))
        _, status = os.waitpid(pid, 0)
        print('child', os.waitstatus_to_exitcode(status))
        _core._set_io_delay_for_tests('remove', 0)
        print('parent', _core._wait_for_deletes(10), len(list(directory.rglob('*.val'))))
        cache.close()
    """
    done = run(script, str(tmp_path / 'c'))
    assert done.returncode == 0, done.stderr
    assert 'child 0' in done.stdout and 'parent True 0' in done.stdout, (done.stdout, done.stderr)
    fork = float(done.stdout.split('fork ')[1].split()[0])
    assert fork < 0.5, f'the fork waited {fork} s for the deleter, more than its one unlink'
    if not a_joined_thread_leaves_this_interpreter_multithreaded():
        assert FORK_WARNING not in done.stderr, done.stderr


def test_a_clean_exit_leaves_no_queued_file_behind(tmp_path: Path) -> None:
    script = """
        import sys
        from diskcache_oxide import Cache, _core
        cache = Cache(sys.argv[1])
        for i in range(20):
            cache.set(f'k{i}', b'x' * (1 << 18))
        _core._set_io_delay_for_tests('remove', 0.005)
        for i in range(20):
            cache.delete(f'k{i}')
        # Exits without closing: the package's atexit drains the queue.
    """
    done = run(script, str(tmp_path / 'c'))
    assert (done.returncode, done.stderr) == (0, '')
    assert value_files(tmp_path / 'c') == []


def test_a_wait_keeps_its_deadline_behind_a_deep_queue_on_a_stalled_volume(tmp_path: Path) -> None:
    import time

    with Cache(tmp_path / 'c') as cache:
        for i in range(40):
            cache.set(f'k{i}', BIG)
        _core._set_io_delay_for_tests('remove', 0.05)
        try:
            for i in range(40):
                cache.delete(f'k{i}')
            started = time.monotonic()
            settled = _core._wait_for_deletes(0.2)
            took = time.monotonic() - started
        finally:
            _core._set_io_delay_for_tests('remove', 0)
        # 40 stalled unlinks are 2 s of work; the wait gives up at its deadline plus one unlink in hand.
        assert not settled
        assert took < 0.2 + 0.05 * 3, f'the wait took {took:.3f} s past a 0.2 s deadline'
        assert _core._wait_for_deletes(10)
        assert value_files(tmp_path / 'c') == []


@pytest.mark.parametrize(
    'method',
    [
        pytest.param('fork', marks=unix_only('fork')),
        pytest.param('forkserver', marks=unix_only('fork')),
        'spawn',
    ],
)
def test_a_multiprocessing_child_that_never_closes_its_cache_leaves_no_files(tmp_path: Path, method: str) -> None:
    # A multiprocessing child ends with os._exit, which runs no atexit hook; the package waits for
    # queued unlinks from threading's exit hooks, which the child's bootstrap runs first. Each unlink
    # stalls 20 ms in the child, so its queue is still draining when its work returns.
    script = """
        import multiprocessing, sys
        from pathlib import Path
        from diskcache_oxide import Cache, _core

        KEEP = []

        def child(directory):
            _core._set_io_delay_for_tests('remove', 0.02)
            cache = Cache(directory)
            KEEP.append(cache)  # Open to the end, as a worker's module-level cache is.
            for i in range(20):
                cache.delete(f'k{i}')

        if __name__ == '__main__':
            directory, method = sys.argv[1], sys.argv[2]
            with Cache(directory) as cache:
                for i in range(20):
                    cache.set(f'k{i}', b'x' * 100_000)
            multiprocessing.set_start_method(method)
            process = multiprocessing.Process(target=child, args=(directory,))
            process.start()
            process.join(30)
            assert process.exitcode == 0, process.exitcode
            print(len(list(Path(directory).rglob('*.val'))))
    """
    script_file = tmp_path / 'child_exit.py'
    script_file.write_text(textwrap.dedent(script))
    done = subprocess.run(
        [sys.executable, str(script_file), str(tmp_path / 'c'), method], capture_output=True, text=True, timeout=60
    )
    assert done.returncode == 0, done.stderr
    assert done.stdout.strip() == '0', f'the child left {done.stdout.strip()} value files'
