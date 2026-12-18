"""Compression for large values: ratio and single-core speed of the candidate codecs, streamed (plan 35, question 9).

Usage (AC power, a quiet machine, not under nice; LZ4 needs the `lz4` package, which the project doesn't install):
    uv run --no-project --python 3.14 --with lz4 python -m bench.compression [--out bench/results]

Each codec compresses and decompresses every corpus as a stream of 1 MiB chunks, one thread, through the Python
bindings to the C libraries (zstd from Python 3.14's `compression.zstd`, zlib's gzip, `lz4.frame`). The `zstd`
crate wraps the same C library as `compression.zstd`, so the zstd rows are what a Rust build would get; the LZ4
rows are the C library, which `lz4_flex` (pure Rust) roughly matches. Speeds are MB/s of uncompressed data, the
median of 3 runs. Ratio is the disk space side: the uncompressed size over the stored size.

Corpora:
- `repo text`: this repo's own HTML, Rust, Python, Markdown, JSON and text files, concatenated (real text);
- `json records`: generated JSON lines shaped like API responses, with random ids, names, numbers and timestamps;
- `csv numbers`: a generated table of floats and ints, shaped like a dataset export;
- `gzipped text`: `repo text` through gzip level 6, standing in for files that arrive already compressed;
- `random`: random bytes, the worst case.

`first MiB` is the ratio of the first 1 MiB alone at zstd level 1: the test a writer could use to decide, from the
first chunk, whether a value is worth compressing.

With `--oxide` (plan 36, step 4; needs oxide 0.6.10 or later, and no `lz4`) the same corpora go through the cache
itself instead of the bare codecs:
    venv/bin/python -m bench.compression --oxide
Each corpus is stored from a source in 1 MiB chunks (`set(key, chunks, read=True, compress=level)`) at level 0
(stored as it is) and levels 1, 3, 6 and 9, then read back as a stream (`cache.read(key)`, 1 MiB at a time) and
whole (`cache.get(key)`). Ratio is the corpus over the value file's size on disk, so it shows the first-MiB test
at work: a corpus that doesn't shrink is stored as it is at every level. Results go to `compression-oxide-*`.
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import random
import statistics
import sys
import tempfile
import time
import zlib
from compression import zstd
from pathlib import Path
from typing import Any, Callable, Iterator

MIB = 1024 * 1024
CHUNK = MIB
RUNS = 3
TEXT_SUFFIXES = {'.html', '.rs', '.py', '.md', '.qmd', '.txt', '.json', '.toml', '.pyi'}

try:
    import lz4.frame as lz4frame  # ty: ignore[import-not-found]
except ImportError:
    lz4frame = None


def repo_text() -> bytes:
    parts = []
    for top in ('site', 'crates', 'python', 'docs-source', 'plans', 'tests', 'bench', 'upstream'):
        for path in sorted(Path(top).rglob('*')):
            if path.is_file() and path.suffix in TEXT_SUFFIXES and 'results' not in path.parts:
                parts.append(path.read_bytes())
    return b''.join(parts)


def json_records(size: int, rng: random.Random) -> bytes:
    words = 'alpha beta gamma delta cache value python rust sqlite record user order item price status'.split()
    out = []
    total = 0
    n = 0
    while total < size:
        n += 1
        record = {
            'id': rng.getrandbits(63),
            'user': f'{rng.choice(words)}_{rng.randrange(100_000)}',
            'email': f'{rng.choice(words)}{rng.randrange(10_000)}@example.com',
            'score': round(rng.random() * 1000, 3),
            'tags': rng.sample(words, 3),
            'created': f'2026-{rng.randrange(1, 13):02d}-{rng.randrange(1, 29):02d}T{rng.randrange(24):02d}:'
            f'{rng.randrange(60):02d}:{rng.randrange(60):02d}Z',
            'active': rng.random() < 0.5,
            'seq': n,
        }
        line = json.dumps(record).encode() + b'\n'
        out.append(line)
        total += len(line)
    return b''.join(out)


def csv_numbers(size: int, rng: random.Random) -> bytes:
    out = [b'id,x,y,z,count,label\n']
    total = 0
    n = 0
    while total < size:
        n += 1
        line = (
            f'{n},{rng.gauss(0, 1):.6f},{rng.random() * 100:.4f},{rng.uniform(-1e3, 1e3):.2f},'
            f'{rng.randrange(1000)},{rng.choice("ABCDE")}\n'.encode()
        )
        out.append(line)
        total += len(line)
    return b''.join(out)


def chunks(data: bytes) -> Iterator[bytes]:
    view = memoryview(data)
    for start in range(0, len(data), CHUNK):
        yield bytes(view[start : start + CHUNK])


Codec = tuple[Callable[[Iterator[bytes]], list[bytes]], Callable[[Iterator[bytes]], int]]


def zstd_codec(level: int) -> Codec:
    def compress(source: Iterator[bytes]) -> list[bytes]:
        c = zstd.ZstdCompressor(level=level)
        out = [c.compress(chunk) for chunk in source]
        out.append(c.flush())
        return out

    def decompress(source: Iterator[bytes]) -> int:
        d = zstd.ZstdDecompressor()
        return sum(len(d.decompress(chunk)) for chunk in source)

    return compress, decompress


def gzip_codec(level: int) -> Codec:
    def compress(source: Iterator[bytes]) -> list[bytes]:
        c = zlib.compressobj(level, zlib.DEFLATED, 31)
        out = [c.compress(chunk) for chunk in source]
        out.append(c.flush())
        return out

    def decompress(source: Iterator[bytes]) -> int:
        d = zlib.decompressobj(31)
        return sum(len(d.decompress(chunk)) for chunk in source)

    return compress, decompress


def lz4_codec() -> Codec:
    def compress(source: Iterator[bytes]) -> list[bytes]:
        c = lz4frame.LZ4FrameCompressor()  # ty: ignore[missing-union-attribute]
        out = [c.begin()]
        out += [c.compress(chunk) for chunk in source]
        out.append(c.flush())
        return out

    def decompress(source: Iterator[bytes]) -> int:
        d = lz4frame.LZ4FrameDecompressor()  # ty: ignore[missing-union-attribute]
        return sum(len(d.decompress(chunk)) for chunk in source)

    return compress, decompress


def codecs() -> dict[str, Codec]:
    found = {
        'zstd 1': zstd_codec(1),
        'zstd 3': zstd_codec(3),
        'zstd 6': zstd_codec(6),
        'zstd 9': zstd_codec(9),
        'zstd 19': zstd_codec(19),
        'gzip 1': gzip_codec(1),
        'gzip 6': gzip_codec(6),
    }
    if lz4frame is not None:
        found['lz4'] = lz4_codec()
    return found


def timed(work: Callable[[], Any]) -> tuple[float, Any]:
    times = []
    result = None
    for _ in range(RUNS):
        start = time.perf_counter()
        result = work()
        times.append(time.perf_counter() - start)
    return statistics.median(times), result


def first_mib_ratio(data: bytes) -> float:
    head = data[:MIB]
    return len(head) / len(zstd.compress(head, level=1))


def through_oxide(corpora: dict[str, bytes], out: str, machine: str) -> None:
    """The corpora through the cache itself: streamed set, streamed read and `get`, with the space on disk."""
    import diskcache_oxide

    rows: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix='dco-compression-') as tmp:
        with diskcache_oxide.Cache(tmp, size_limit=64 * 1024 * MIB) as cache:
            for name, data in corpora.items():
                mb = len(data) / 1e6
                for level in (0, 1, 3, 6, 9):
                    seconds_set, _ = timed(lambda: cache.set('k', chunks(data), read=True, compress=level))
                    [file] = list(Path(tmp).rglob('*.val'))
                    stored = file.stat().st_size

                    def stream() -> int:
                        with cache.read('k') as reader:
                            return sum(len(chunk) for chunk in reader)

                    seconds_read, total = timed(stream)
                    assert total == len(data), f'level {level} did not round-trip {name}'
                    seconds_get, value = timed(lambda: len(cache.get('k')))
                    assert value == len(data)
                    row = {
                        'corpus': name,
                        'mib': len(data) / MIB,
                        'level': level,
                        'ratio': len(data) / stored,
                        'stored_mib': stored / MIB,
                        'set_mb_s': mb / seconds_set,
                        'read_mb_s': mb / seconds_read,
                        'get_mb_s': mb / seconds_get,
                    }
                    rows.append(row)
                    print(json.dumps(row), flush=True)
    lines = [
        f'Compression through the cache: `set(key, chunks, read=True, compress=level)` from 1 MiB chunks, then '
        f'`read(key)` in 1 MiB chunks and `get(key)`, one thread, median of {RUNS} runs. oxide '
        f'{diskcache_oxide.__version__}, Python {sys.version.split()[0]}, {machine}. MB/s of uncompressed data; '
        'level 0 stores the value as it is. Ratio is the corpus over its value file on disk: 1.00x at a level above '
        '0 is the first-MiB test storing a value that does not shrink as it is.',
        '',
        '| Corpus | Size (MiB) | Level | On disk (MiB) | Ratio | Set MB/s | Read MB/s | Get MB/s |',
        '|---|---|---|---|---|---|---|---|',
    ]
    for r in rows:
        lines.append(
            f'| {r["corpus"]} | {r["mib"]:.1f} | {r["level"]} | {r["stored_mib"]:.1f} | {r["ratio"]:.2f}x | '
            f'{r["set_mb_s"]:,.0f} | {r["read_mb_s"]:,.0f} | {r["get_mb_s"]:,.0f} |'
        )
    text_out = '\n'.join(lines) + '\n'
    print('\n' + text_out)
    (Path(out) / f'compression-oxide-{machine}.md').write_text(text_out)
    (Path(out) / f'compression-oxide-{machine}.json').write_text(json.dumps(rows, indent=1) + '\n')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--oxide', action='store_true', help='measure the cache itself, not the bare codecs')
    parser.add_argument('--out', default='bench/results')
    parser.add_argument('--size', type=int, default=64, help='MiB of each generated corpus')
    parser.add_argument('--machine', default=os.uname().nodename.split('.')[0])
    args = parser.parse_args()
    rng = random.Random(35)
    text = repo_text()
    corpora: dict[str, bytes] = {
        'repo text': text,
        'json records': json_records(args.size * MIB, rng),
        'csv numbers': csv_numbers(args.size * MIB, rng),
        'gzipped text': gzip.compress(text, 6),
        'random': os.urandom(args.size * MIB),
    }
    if args.oxide:
        through_oxide(corpora, args.out, args.machine)
        return
    rows: list[dict[str, Any]] = []
    for name, data in corpora.items():
        mb = len(data) / 1e6
        head = first_mib_ratio(data)
        for codec_name, (compress, decompress) in codecs().items():
            seconds_c, frames = timed(lambda: compress(chunks(data)))
            packed = b''.join(frames)
            seconds_d, total = timed(lambda: decompress(chunks(packed)))
            assert total == len(data), f'{codec_name} did not round-trip {name}'
            row = {
                'corpus': name,
                'mib': len(data) / MIB,
                'codec': codec_name,
                'ratio': len(data) / len(packed),
                'compress_mb_s': mb / seconds_c,
                'decompress_mb_s': mb / seconds_d,
                'first_mib_ratio': head,
            }
            rows.append(row)
            print(json.dumps(row), flush=True)
    lines = [
        f'Compression, streamed in 1 MiB chunks, one thread, median of {RUNS} runs. Python {sys.version.split()[0]}, '
        f'zstd {".".join(map(str, zstd.zstd_version_info))}, zlib {zlib.ZLIB_RUNTIME_VERSION}'
        f'{", lz4 " + lz4frame.__dict__.get("__version__", "frame") if lz4frame else ", no lz4"}, {args.machine}. '
        'MB/s of uncompressed data. `first MiB` is the zstd level 1 ratio of the first 1 MiB alone.',
        '',
        '| Corpus | Size (MiB) | first MiB | Codec | Ratio | Compress MB/s | Decompress MB/s |',
        '|---|---|---|---|---|---|---|',
    ]
    for r in rows:
        lines.append(
            f'| {r["corpus"]} | {r["mib"]:.1f} | {r["first_mib_ratio"]:.2f}x | {r["codec"]} | {r["ratio"]:.2f}x | '
            f'{r["compress_mb_s"]:,.0f} | {r["decompress_mb_s"]:,.0f} |'
        )
    text_out = '\n'.join(lines) + '\n'
    print('\n' + text_out)
    stem = Path(args.out) / f'compression-{args.machine}'
    stem.with_suffix('.md').write_text(text_out)
    stem.with_suffix('.json').write_text(json.dumps(rows, indent=1) + '\n')


if __name__ == '__main__':
    main()
