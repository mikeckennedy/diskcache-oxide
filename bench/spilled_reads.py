"""Repeated reads of values that live in value files, oxide against diskcache (plan 36, steps 1 and 3).

Usage (AC power, a quiet machine, not under nice):
    venv/bin/python -m bench.spilled_reads [--sizes 64,450,1024,102400] [--threads 1,8] [--seconds 2] [--rounds 3]
    .venv-ft/bin/python -m bench.spilled_reads

`bench.gate` judges small inline values and `bench.large_values` one operation at a time, so neither sees what a
change to the spilled read path does to a busy reader. This fills that gap: each thread reads one `bytes` value
of the given size (in KiB) in a loop, from one shared handle, for a fixed time; the result is `get` calls a second
over all threads, the median of the rounds. Each thread reads its own key, in a share-nothing loop, as the gate's
thread rows do. The value is random bytes. The sizes start at the 64 KiB spill threshold; a page-sized entry
(450 KiB) and 1 MiB are where a per-read cost that grows with the value, such as zero-filling a new `bytes`
before reading into it, would show first.
"""

from __future__ import annotations

import argparse
import json
import os
import statistics
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

KIB = 1024
BACKENDS = ('oxide', 'diskcache')


def open_cache(backend: str, directory: str) -> Any:
    if backend == 'oxide':
        import diskcache_oxide

        return diskcache_oxide.Cache(directory, size_limit=8 * 1024**3)
    import diskcache

    return diskcache.Cache(directory, size_limit=8 * 1024**3)


def reads_a_second(cache: Any, threads: int, seconds: float) -> float:
    counts = [0] * threads
    start = threading.Barrier(threads + 1)
    stop = threading.Event()

    def loop(n: int) -> None:
        key = f'k{n}'
        get = cache.get
        done = 0
        start.wait()
        while not stop.is_set():
            for _ in range(8):
                get(key)
            done += 8
        counts[n] = done

    workers = [threading.Thread(target=loop, args=(n,)) for n in range(threads)]
    for worker in workers:
        worker.start()
    start.wait()
    began = time.perf_counter()
    time.sleep(seconds)
    stop.set()
    for worker in workers:
        worker.join()
    return sum(counts) / (time.perf_counter() - began)


def measure(sizes: list[int], thread_counts: list[int], seconds: float, rounds: int) -> dict[str, Any]:
    results: dict[str, Any] = {}
    for size in sizes:
        for backend in BACKENDS:
            with tempfile.TemporaryDirectory(prefix='dco-spilled-') as directory:
                cache = open_cache(backend, directory)
                for n in range(max(thread_counts)):
                    cache.set(f'k{n}', os.urandom(size * KIB))
                for threads in thread_counts:
                    runs = [reads_a_second(cache, threads, seconds) for _ in range(rounds)]
                    results[f'{size}:{backend}:{threads}'] = statistics.median(runs)
                    print(
                        f'{size:>7} KiB  {backend:<9} x{threads}  {statistics.median(runs):>12,.0f} gets/s', flush=True
                    )
                cache.close()
    return results


def table(results: dict[str, Any], sizes: list[int], thread_counts: list[int]) -> str:
    lines = ['| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |', '|---|---|---|---|---|---|']
    for size in sizes:
        for threads in thread_counts:
            oxide = results[f'{size}:oxide:{threads}']
            stock = results[f'{size}:diskcache:{threads}']
            lines.append(
                f'| {size:,} KiB | {threads} | {oxide:,.0f} | {stock:,.0f} | {oxide / stock:.2f}x | '
                f'{oxide * size / 1024:,.0f} |'
            )
    return '\n'.join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--sizes', default='64,450,1024,102400', help='value sizes in KiB')
    parser.add_argument('--threads', default='1,8')
    parser.add_argument('--seconds', type=float, default=2.0)
    parser.add_argument('--rounds', type=int, default=3)
    parser.add_argument('--out', default='bench/results')
    parser.add_argument('--machine', default=os.uname().nodename.split('.')[0])
    parser.add_argument('--label', default='', help='a suffix for the result files, such as the step measured')
    args = parser.parse_args()
    sizes = [int(s) for s in args.sizes.split(',')]
    thread_counts = [int(t) for t in args.threads.split(',')]
    import diskcache_oxide

    results = measure(sizes, thread_counts, args.seconds, args.rounds)
    python = f'{sys.version.split()[0]}{"t" if not sys._is_gil_enabled() else ""}'
    header = (
        f'Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, '
        f'{args.seconds:g} s a round, median of {args.rounds}. '
        f'oxide {diskcache_oxide.__version__}, Python {python}, {args.machine}'
        f'{", " + args.label if args.label else ""}.'
    )
    text = header + '\n\n' + table(results, sizes, thread_counts) + '\n'
    print('\n' + text)
    minor = '.'.join(python.split('.')[:2]) + ('t' if python.endswith('t') else '')
    name = f'spilled-reads-{args.machine}-{minor}' + (f'-{args.label}' if args.label else '')
    # Not `with_suffix`: the version's dots would be taken for one.
    (Path(args.out) / f'{name}.md').write_text(text)
    (Path(args.out) / f'{name}.json').write_text(json.dumps(results, indent=1) + '\n')


if __name__ == '__main__':
    main()
