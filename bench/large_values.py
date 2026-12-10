"""Large values: peak memory and throughput of set and get, oxide against diskcache (plans 35 and 36).

Usage (AC power, a quiet machine, not under nice; needs about 4 GiB free on the temp disk):
    venv/bin/python -m bench.large_values [--sizes 1,100,1024] [--rounds 3] [--out bench/results] [--label step3]
        [--corpus random|text]

Every operation runs in a fresh child process, so its peak RSS (`ru_maxrss`) belongs to that operation alone. A
child records its high-water mark after its setup (imports, the open, the caller's own value for a `set` of
`bytes`) and again after the operation, and reports the growth: the memory the operation itself needed, beyond
what the caller already had. A `set` also reports the bytes its cache directory holds afterwards: the disk side.

`--corpus random` (the default) is random bytes, so nothing compresses and oxide stores every value as it is.
`--corpus text` is JSON lines shaped like API responses (an 8 MiB block of distinct records, repeated: further
apart than the 2 MiB window, so no repeat is ever matched), which oxide's streamed `set` stores as a zstd frame.

Rows:
- `set bytes`: `cache.set(key, value)` with `value` a `bytes` the caller already holds;
- `get bytes`: `cache.get(key)` of a value stored as `bytes`, until the result is dropped;
- `set read=True`: `cache.set(key, file, read=True)` from an open file;
- `get read=True`: `cache.get(key, read=True)`, read to the end in 1 MiB chunks;
- `set bytes compress=True` and `get bytes (compressed)`, oxide only, with `--corpus text`: a `bytes` value the
  call asks to have compressed, and the `get` that inflates it.

The `read=True` rows run on oxide from 0.6.10, the first version with streamed values. The files without a label
are plan 35's baseline (oxide 0.5.9, which had none), and `-prototype` is that plan's throwaway branch.
"""

from __future__ import annotations

import argparse
import json
import os
import random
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
PACKED_OPS = ('set bytes compress=True', 'get bytes (compressed)')
BLOCK = 8 * MIB


def text_block() -> bytes:
    """8 MiB of JSON lines with random ids, names, numbers and timestamps: no two records alike."""
    rng = random.Random(36)
    words = 'alpha beta gamma delta cache value python rust sqlite record user order item price status'.split()
    out, size = [], 0
    while size < BLOCK:
        record = {
            'id': rng.getrandbits(48),
            'user': f'{rng.choice(words)}.{rng.choice(words)}{rng.randrange(1000)}',
            'title': ' '.join(rng.choice(words) for _ in range(rng.randrange(4, 12))),
            'price': round(rng.random() * 500, 2),
            'at': f'2026-{rng.randrange(1, 13):02}-{rng.randrange(1, 29):02}T{rng.randrange(24):02}:00:00Z',
            'tags': [rng.choice(words) for _ in range(rng.randrange(1, 5))],
            'ok': rng.random() < 0.9,
        }
        line = json.dumps(record).encode() + b'\n'
        out.append(line)
        size += len(line)
    return b''.join(out)[:BLOCK]


def write_source(path: str, size_mib: int, corpus: str) -> None:
    block = text_block() if corpus == 'text' else b''
    with open(path, 'wb') as out:
        for n in range(size_mib):
            out.write(block[(n * MIB) % BLOCK :][:MIB] if corpus == 'text' else os.urandom(MIB))


def on_disk(directory: str) -> int:
    return sum(path.stat().st_size for path in Path(directory).rglob('*') if path.is_file())


def peak_bytes() -> int:
    """This process's RSS high-water mark, in bytes. On Linux from `VmHWM`, not `ru_maxrss`, which carries the
    parent's peak across fork and exec."""
    if sys.platform == 'darwin':
        return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    with open('/proc/self/status') as status:
        return next(int(line.split()[1]) for line in status if line.startswith('VmHWM:')) * 1024


def open_cache(backend: str, directory: str) -> Any:
    if backend == 'oxide':
        import diskcache_oxide

        return diskcache_oxide.Cache(directory, size_limit=64 * 1024 * MIB)
    import diskcache

    return diskcache.Cache(directory, size_limit=64 * 1024 * MIB)


def has_streaming() -> bool:
    import diskcache_oxide

    return hasattr(diskcache_oxide.Cache, 'read')


def has_compression() -> bool:
    import diskcache_oxide

    return hasattr(diskcache_oxide.Cache, 'compress')


def child(backend: str, op: str, directory: str, source: str, size: int) -> None:
    """One operation, timed and measured; prints one JSON line."""
    with open_cache(backend, directory) as cache:
        if op in ('set bytes', 'set bytes compress=True'):
            value = Path(source).read_bytes()
            before = peak_bytes()
            start = time.perf_counter()
            if op == 'set bytes':
                cache.set('k', value)
            else:
                cache.set('k', value, compress=True)
            seconds = time.perf_counter() - start
        elif op.startswith('get bytes'):
            before = peak_bytes()
            start = time.perf_counter()
            value = cache.get('k')
            seconds = time.perf_counter() - start
            assert isinstance(value, bytes) and len(value) == size, 'get returned the wrong value'
            del value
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
    print(json.dumps({'growth': after - before, 'seconds': seconds, 'disk': on_disk(directory)}))


def run_child(backend: str, op: str, directory: str, source: str, size: int) -> dict[str, Any]:
    cmd = [sys.executable, '-m', 'bench.large_values', '--child', backend, op, directory, source, str(size)]
    done = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        return {'error': (done.stderr.strip().splitlines() or ['exit ' + str(done.returncode)])[-1]}
    return json.loads(done.stdout.strip().splitlines()[-1])


def store(backend: str, directory: str, source: str, how: str) -> None:
    """Puts the value in place for a get, in its own process, so the get's child starts clean."""
    op = {'bytes': 'set bytes', 'packed': 'set bytes compress=True'}.get(how, 'set read=True')
    result = run_child(backend, op, directory, source, os.path.getsize(source))
    if 'error' in result:
        raise RuntimeError(f'{backend} could not store the value for a get: {result["error"]}')


def ops_for(backend: str, corpus: str) -> tuple[str, ...]:
    if backend == 'oxide' and corpus == 'text' and has_compression():
        return OPS + PACKED_OPS
    return OPS


def measure(sizes: list[int], rounds: int, corpus: str) -> dict[str, Any]:
    results: dict[str, Any] = {}
    for size_mib in sizes:
        size = size_mib * MIB
        with tempfile.TemporaryDirectory(prefix='dco-large-') as tmp:
            source = os.path.join(tmp, 'value.bin')
            write_source(source, size_mib, corpus)
            for round_no in range(rounds):
                for backend in BACKENDS:
                    for op in ops_for(backend, corpus):
                        if backend == 'oxide' and 'read=True' in op and not has_streaming():
                            continue
                        directory = os.path.join(
                            tmp, f'{backend}-{op.translate({32: 45, 40: None, 41: None})}-{round_no}'
                        )
                        if op.startswith('get'):
                            how = 'file' if 'read=True' in op else 'packed' if 'compressed' in op else 'bytes'
                            store(backend, directory, source, how)
                        result = run_child(backend, op, directory, source, size)
                        results.setdefault(f'{size_mib}|{backend}|{op}', []).append(result)
                        shutil.rmtree(directory, ignore_errors=True)
                        print(f'{size_mib} MiB, round {round_no + 1}/{rounds}: {backend} {op} {result}', flush=True)
    return results


def table(results: dict[str, Any], sizes: list[int]) -> str:
    lines = [
        '| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s | On disk (MiB) |',
        '|---|---|---|---|---|---|---|',
    ]
    for size_mib in sizes:
        for backend in BACKENDS:
            for op in OPS + PACKED_OPS:
                runs = results.get(f'{size_mib}|{backend}|{op}')
                if not runs:
                    continue
                errors = [r['error'] for r in runs if 'error' in r]
                if errors:
                    lines.append(f'| {size_mib} MiB | {backend} | {op} | failed: {errors[0]} | | | |')
                    continue
                growth = statistics.median(r['growth'] for r in runs) / MIB
                rate = size_mib / statistics.median(r['seconds'] for r in runs)
                disk = statistics.median(r.get('disk', 0) for r in runs) / MIB
                lines.append(
                    f'| {size_mib} MiB | {backend} | {op} | {growth:,.1f} | {growth / size_mib:.2f}x | {rate:,.0f} '
                    f'| {disk:,.1f} |'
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
    parser.add_argument('--label', default='', help='a suffix for the result files, such as the step measured')
    parser.add_argument('--corpus', default='random', choices=('random', 'text'))
    args = parser.parse_args()
    sizes = [int(s) for s in args.sizes.split(',')]
    import diskcache_oxide

    results = measure(sizes, args.rounds, args.corpus)
    what = 'random bytes (nothing compresses)' if args.corpus == 'random' else 'JSON lines (text that compresses)'
    header = (
        f'Large values, {what}, median of {args.rounds} rounds, each operation in a fresh '
        f'process. oxide {diskcache_oxide.__version__}, Python {sys.version.split()[0]}'
        f"{'t' if not sys._is_gil_enabled() else ''}, {args.machine}. Peak growth is the rise in the process's RSS "
        'high-water mark during the operation, beyond what the caller already held. On disk is everything in the '
        'cache directory once the value is stored.'
    )
    text = header + '\n\n' + table(results, sizes) + '\n'
    print('\n' + text)
    # Not `with_suffix`: a label with a dot in it would lose its tail.
    stem = f'large-values-{args.machine}' + ('-text' if args.corpus == 'text' else '')
    stem += f'-{args.label}' if args.label else ''
    (Path(args.out) / f'{stem}.md').write_text(text)
    (Path(args.out) / f'{stem}.json').write_text(json.dumps(results, indent=1) + '\n')


if __name__ == '__main__':
    main()
