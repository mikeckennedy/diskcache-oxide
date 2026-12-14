"""What a spilled key's `delete` and overwrite cost while other threads keep the interpreter busy (plan 37).

    python -m bench.scaling.spilled_delete [--busy 4] [--ops 400] [--size 1048576]

Plan 37 sends every unlink through the gate's blocker, one-file deletes included, where plan 28 had kept fewer than
eight files attached because a one-file `delete` measured 27 ms detached against 4 spinning threads on a GIL build:
getting the interpreter back after the unlink means waiting out a busy thread's 5 ms switch interval, or several.
This times `delete` of a spilled key and a spilled overwrite of one, with `--busy` threads spinning pure Python, and
prints p50 and p99 for each. Plan 37's bar (Michael, 2026-12-14): p50 at most twice today's and p99 at most 30 ms,
on 3.14 at 4 busy threads.
"""

from __future__ import annotations

import argparse
import statistics
import sys
import tempfile
import threading
import time


def percentile(samples: list[float], q: float) -> float:
    ordered = sorted(samples)
    return ordered[min(len(ordered) - 1, round(q * (len(ordered) - 1)))]


def main() -> None:
    from diskcache_oxide import Cache

    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('--busy', type=int, default=4, help='threads spinning pure Python')
    parser.add_argument('--ops', type=int, default=400, help='timed deletes, and as many timed overwrites')
    parser.add_argument('--size', type=int, default=1 << 20, help='bytes per value (spilled at 64 KiB and up)')
    args = parser.parse_args()

    value = b'v' * args.size
    other = b'w' * args.size
    stop = threading.Event()

    def spin() -> None:
        n = 0
        while not stop.is_set():
            n += 1

    deletes: list[float] = []
    overwrites: list[float] = []
    with tempfile.TemporaryDirectory() as tmp, Cache(tmp) as cache:
        busy = [threading.Thread(target=spin, daemon=True) for _ in range(args.busy)]
        for t in busy:
            t.start()
        try:
            for i in range(args.ops):
                cache.set('k', value)
                started = time.perf_counter()
                cache.delete('k')
                deletes.append(time.perf_counter() - started)
                cache.set('k', value)
                started = time.perf_counter()
                cache.set('k', other if i % 2 else value)
                overwrites.append(time.perf_counter() - started)
        finally:
            stop.set()
            for t in busy:
                t.join()

    gil = 'GIL' if sys._is_gil_enabled() else 'free-threaded'
    print(f'Python {sys.version.split()[0]} ({gil}), {args.busy} busy threads, {args.size:,} bytes, {args.ops} ops')
    for name, samples in (('delete', deletes), ('overwrite', overwrites)):
        p50 = statistics.median(samples) * 1e3
        p99 = percentile(samples, 0.99) * 1e3
        print(f'  {name:9} p50 {p50:7.2f} ms   p99 {p99:7.2f} ms   max {max(samples) * 1e3:7.2f} ms')


if __name__ == '__main__':
    main()
