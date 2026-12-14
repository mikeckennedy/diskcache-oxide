"""How long a large write takes when the volume stalls its metadata calls (plan 37).

    python -m bench.scaling.fs_stall [--stall 1.6] [--timeout 0.25] [--rounds 3] [--fork]

APFS stalled metadata calls for one to two seconds under the soak's stream lane, and a `durable` call overran its
0.25 s budget by 3.3 to 3.6 s. Astra's review reproduced it with injected delays; these are those two cases, with
the delays injected through `_core._set_io_delay_for_tests`:

1. **set beside an unlink.** Thread A `set`s a large value while its value file's create stalls; thread B deletes a
   spilled key, whose unlink stalls. Before plan 37 B's one-file unlink ran attached, so on a GIL build A couldn't
   get the interpreter back after its own stall: A took both stalls (3.31 s with 1.6 s stalls). With `--fork`, a
   third thread forks while B's unlink stalls (on 3.14t the stop-the-world waited for B's attached call).
2. **add behind a held transaction.** A large `add` of a missing key: its create stalls, then it waits out its
   timeout behind another thread's `transact()`, then its discard stalls (3.36 s before plan 37).

Each case prints the slowest of `--rounds` rounds, and case 1 also the same `set` with nothing beside it. A call pays
for its own stalled calls (a fresh cache's first `set` makes two creates, its value directory and its file), and after
plan 37 never for another thread's, so the two numbers match. Case 2 is its own creates, its timeout and its own
discard.
"""

from __future__ import annotations

import argparse
import os
import sys
import tempfile
import threading
import time
from pathlib import Path

BIG = b'x' * (1 << 20)


def delays(stall: float, *calls: str) -> None:
    from diskcache_oxide import _core

    for call in ('create', 'rename', 'open', 'stat', 'touch', 'remove', 'close'):
        _core._set_io_delay_for_tests(call, stall if call in calls else 0.0)


def set_alone(directory: Path, stall: float, timeout: float) -> float:
    """Case 1's `set` with nothing beside it: what its own stalled calls cost (on a fresh cache, two creates: the
    value directory and the file)."""
    from diskcache_oxide import Cache

    with Cache(str(directory), timeout=timeout) as cache:
        delays(stall, 'create', 'remove')
        try:
            started = time.perf_counter()
            cache.set('k', BIG)
            return time.perf_counter() - started
        finally:
            delays(0.0)


def set_beside_unlink(directory: Path, stall: float, timeout: float, fork: bool) -> float:
    from diskcache_oxide import Cache

    with Cache(str(directory), timeout=timeout) as cache:
        cache.set('victim', BIG)
        took = 0.0
        unlink_started = threading.Event()

        def writer() -> None:
            nonlocal took
            unlink_started.wait()
            started = time.perf_counter()
            cache.set('k', BIG)
            took = time.perf_counter() - started

        def deleter() -> None:
            unlink_started.set()
            cache.delete('victim')

        def forker() -> None:
            unlink_started.wait()
            time.sleep(stall / 4)
            pid = os.fork()
            if pid == 0:
                os._exit(0)
            os.waitpid(pid, 0)

        delays(stall, 'create', 'remove')
        threads = [threading.Thread(target=writer), threading.Thread(target=deleter)]
        if fork:
            threads.append(threading.Thread(target=forker))
        try:
            for t in threads:
                t.start()
            for t in threads:
                t.join()
        finally:
            delays(0.0)
        return took


def add_behind_transaction(directory: Path, stall: float, timeout: float) -> float:
    from diskcache_oxide import Cache

    with Cache(str(directory), timeout=timeout) as cache:
        holding = threading.Event()
        done = threading.Event()

        def holder() -> None:
            with cache.transact():
                cache.set('held', 1)
                holding.set()
                done.wait(stall * 3 + timeout + 5)

        t = threading.Thread(target=holder)
        t.start()
        holding.wait()
        delays(stall, 'create', 'remove')
        started = time.perf_counter()
        try:
            cache.add('k', BIG)
        except Exception as e:  # noqa: BLE001 - a Timeout is the expected end
            kind = type(e).__name__
        else:
            kind = 'returned'
        took = time.perf_counter() - started
        delays(0.0)
        done.set()
        t.join()
        if kind != 'Timeout':
            print(f'  (the add ended with {kind}, not Timeout)', file=sys.stderr)
        return took


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('--stall', type=float, default=1.6, help='seconds each stalled call sleeps')
    parser.add_argument('--timeout', type=float, default=0.25, help="the caches' timeout")
    parser.add_argument('--rounds', type=int, default=3)
    parser.add_argument('--fork', action='store_true', help='case 1 also forks during the unlink')
    args = parser.parse_args()

    gil = 'GIL' if sys._is_gil_enabled() else 'free-threaded'
    print(f'Python {sys.version.split()[0]} ({gil}), stall {args.stall} s, timeout {args.timeout} s')
    with tempfile.TemporaryDirectory() as tmp:
        alone = max(set_alone(Path(tmp) / f'z{i}', args.stall, args.timeout) for i in range(args.rounds))
        one = max(
            set_beside_unlink(Path(tmp) / f'a{i}', args.stall, args.timeout, args.fork) for i in range(args.rounds)
        )
        two = max(add_behind_transaction(Path(tmp) / f'b{i}', args.stall, args.timeout) for i in range(args.rounds))
    fork = ', with a fork' if args.fork else ''
    print(f'1. set beside an unlink{fork}: slowest {one:.3f} s; the same set alone {alone:.3f} s')
    print(f'2. add behind a held transaction: slowest {two:.3f} s')


if __name__ == '__main__':
    main()
