"""Large values today: peak memory and throughput of set and get, oxide against diskcache (plan 35, step 1).

Usage (AC power, a quiet machine, not under nice; needs about 4 GiB free on the temp disk):
    venv/bin/python -m bench.large_values [--sizes 1,100,1024] [--rounds 3] [--out bench/results]

Every operation runs in a fresh child process, so its peak RSS (`ru_maxrss`) belongs to that operation alone. A
child records its high-water mark after its setup (imports, the open, the caller's own value for a `set` of
`bytes`) and again after the operation, and reports the growth: the memory the operation itself needed, beyond
what the caller already had. The value is random bytes, so nothing compresses.

Rows:
- `set bytes`: `cache.set(key, value)` with `value` a `bytes` the caller already holds;
- `get bytes`: `cache.get(key)` of a value stored as `bytes`, until the result is dropped;
- `set read=True` (diskcache only): `cache.set(key, file, read=True)` from an open file;
- `get read=True` (diskcache only): `cache.get(key, read=True)`, read to the end in 1 MiB chunks.
"""

from __future__ import annotations

import argparse
import json
import os
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

MIB = 1024 * 1024
CHUNK = MIB
BACKENDS = ('oxide', 'diskcache')
OPS = ('set bytes', 'get bytes', 'set read=True', 'get read=True')
# The plan 35 prototype's streamed calls, at two chunk sizes (MiB); measured only on a build that has them.
STREAM_OPS = ('set stream 1', 'set stream 4', 'get stream 1', 'get stream 4')


def peak_bytes() -> int:
    """This process's RSS high-water mark, in bytes (macOS reports bytes, Linux KiB)."""
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return peak if sys.platform == 'darwin' else peak * 1024


def open_cache(backend: str, directory: str) -> Any:
    if backend == 'oxide':
        import diskcache_oxide

        return diskcache_oxide.Cache(directory, size_limit=64 * 1024 * MIB)
    import diskcache

    return diskcache.Cache(directory, size_limit=64 * 1024 * MIB)


def has_streaming() -> bool:
    import diskcache_oxide

    return hasattr(diskcache_oxide.Cache, 'stream_set')


def child(backend: str, op: str, directory: str, source: str, size: int) -> None:
    """One operation, timed and measured; prints one JSON line."""
    with open_cache(backend, directory) as cache:
        if op == 'set bytes':
            value = Path(source).read_bytes()
            before = peak_bytes()
            start = time.perf_counter()
            cache.set('k', value)
            seconds = time.perf_counter() - start
        elif op == 'get bytes':
            before = peak_bytes()
            start = time.perf_counter()
            value = cache.get('k')
            seconds = time.perf_counter() - start
            assert isinstance(value, bytes) and len(value) == size, 'get returned the wrong value'
            del value
        elif op.startswith('set stream'):
            chunk = int(op.split()[-1]) * MIB
            with open(source, 'rb') as file:
                before = peak_bytes()
                start = time.perf_counter()
                cache.stream_set('k', file, chunk=chunk)
                seconds = time.perf_counter() - start
        elif op.startswith('get stream'):
            chunk = int(op.split()[-1]) * MIB
            before = peak_bytes()
            start = time.perf_counter()
            reader = cache.stream_open('k')
            total = 0
            while data := reader.read(chunk):
                total += len(data)
            seconds = time.perf_counter() - start
            assert total == size, 'the streamed read returned the wrong length'
        elif op == 'set read=True':
            with open(source, 'rb') as file:
                before = peak_bytes()
                start = time.perf_counter()
                cache.set('k', file, read=True)
                seconds = time.perf_counter() - start
        else:
            before = peak_bytes()
            start = time.perf_counter()
            file = cache.get('k', read=True)
            total = 0
            while chunk := file.read(CHUNK):
                total += len(chunk)
            file.close()
            seconds = time.perf_counter() - start
            assert total == size, 'read=True returned the wrong length'
        after = peak_bytes()
    print(json.dumps({'growth': after - before, 'seconds': seconds}))


def run_child(backend: str, op: str, directory: str, source: str, size: int) -> dict[str, Any]:
    cmd = [sys.executable, '-m', 'bench.large_values', '--child', backend, op, directory, source, str(size)]
    done = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        return {'error': (done.stderr.strip().splitlines() or ['exit ' + str(done.returncode)])[-1]}
    return json.loads(done.stdout.strip().splitlines()[-1])


def store(backend: str, directory: str, source: str, how: str) -> None:
    """Puts the value in place for a get, in its own process, so the get's child starts clean."""
    op = 'set bytes' if how == 'bytes' or backend == 'oxide' else 'set read=True'
    result = run_child(backend, op, directory, source, os.path.getsize(source))
    if 'error' in result:
        raise RuntimeError(f'{backend} could not store the value for a get: {result["error"]}')


def measure(sizes: list[int], rounds: int) -> dict[str, Any]:
    results: dict[str, Any] = {}
    for size_mib in sizes:
        size = size_mib * MIB
        with tempfile.TemporaryDirectory(prefix='dco-large-') as tmp:
            source = os.path.join(tmp, 'value.bin')
            with open(source, 'wb') as out:
                for _ in range(size_mib):
                    out.write(os.urandom(MIB))
            for round_no in range(rounds):
                for backend in BACKENDS:
                    for op in OPS + STREAM_OPS:
                        if backend == 'oxide' and 'read=True' in op:
                            continue
                        if 'stream' in op and (backend != 'oxide' or not has_streaming()):
                            continue
                        directory = os.path.join(tmp, f'{backend}-{op.replace(" ", "-")}-{round_no}')
                        if op.startswith('get'):
                            store(backend, directory, source, 'file' if 'read=True' in op else 'bytes')
                        result = run_child(backend, op, directory, source, size)
                        results.setdefault(f'{size_mib}|{backend}|{op}', []).append(result)
                        shutil.rmtree(directory, ignore_errors=True)
                        print(f'{size_mib} MiB, round {round_no + 1}/{rounds}: {backend} {op} {result}', flush=True)
    return results


def table(results: dict[str, Any], sizes: list[int]) -> str:
    lines = [
        '| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s |',
        '|---|---|---|---|---|---|',
    ]
    for size_mib in sizes:
        for backend in BACKENDS:
            for op in OPS + STREAM_OPS:
                runs = results.get(f'{size_mib}|{backend}|{op}')
                if not runs:
                    continue
                errors = [r['error'] for r in runs if 'error' in r]
                if errors:
                    lines.append(f'| {size_mib} MiB | {backend} | {op} | failed: {errors[0]} | | |')
                    continue
                growth = statistics.median(r['growth'] for r in runs) / MIB
                rate = size_mib / statistics.median(r['seconds'] for r in runs)
                lines.append(
                    f'| {size_mib} MiB | {backend} | {op} | {growth:,.1f} | {growth / size_mib:.2f}x | {rate:,.0f} |'
                )
    return '\n'.join(lines)


def main() -> None:
    if len(sys.argv) > 1 and sys.argv[1] == '--child':
        backend, op, directory, source, size = sys.argv[2:7]
        child(backend, op, directory, source, int(size))
        return
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--sizes', default='1,100,1024', help='value sizes in MiB')
    parser.add_argument('--rounds', type=int, default=3)
    parser.add_argument('--out', default='bench/results')
    parser.add_argument('--machine', default=os.uname().nodename.split('.')[0])
    args = parser.parse_args()
    sizes = [int(s) for s in args.sizes.split(',')]
    import diskcache_oxide

    results = measure(sizes, args.rounds)
    header = (
        f'Large values, random bytes (nothing compresses), median of {args.rounds} rounds, each operation in a fresh '
        f'process. oxide {diskcache_oxide.__version__}, Python {sys.version.split()[0]}'
        f"{'t' if not sys._is_gil_enabled() else ''}, {args.machine}. Peak growth is the rise in the process's RSS "
        'high-water mark during the operation, beyond what the caller already held.'
    )
    text = header + '\n\n' + table(results, sizes) + '\n'
    print('\n' + text)
    stem = Path(args.out) / f'large-values-{args.machine}'
    stem.with_suffix('.md').write_text(text)
    stem.with_suffix('.json').write_text(json.dumps(results, indent=1) + '\n')


if __name__ == '__main__':
    main()
