"""Smoke test for one built wheel, installed in a fresh venv (plan 39, step 1).

Run by scripts/build_pgo.sh and scripts/build_pgo.ps1 on every wheel they build, with the venv's Python, from a
directory outside the repo so the source tree's `python/diskcache_oxide` can't shadow the installed package:

    <venv>/bin/python -I -W error scripts/wheel_smoke.py diskcache_oxide-1.0.12-cp314-cp314t-macosx_11_0_arm64.whl

`-W error` turns CPython's warning about an extension re-enabling the GIL into a failure. The wheel's file name
gives the version and build it should be. It checks what a build machine nobody watches could get wrong: the
bundled SQLite and its flags from `.cargo/config.toml`, SQLite's mutexes, no bundled C symbol exported (macOS and
Linux, with `nm`), the GIL staying off on a free-threaded build, and a round trip through each part of the API a
wheel could break, compressed values included, since zstd is C from the build machine's compiler too.
"""

from __future__ import annotations

import io
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import diskcache_oxide as d


def check_build(wheel: str) -> None:
    match = re.fullmatch(r'diskcache_oxide-([^-]+)-cp3(\d+)-cp3\2(t?)-[^-]+\.whl', wheel)
    assert match, f'not a diskcache_oxide wheel name: {wheel}'
    version, minor, threaded = match.groups()
    assert d.__version__ == version, f'the wheel says {version}, the package {d.__version__}'
    assert sys.version_info[:2] == (3, int(minor)), f'a cp3{minor} wheel running on {sys.version}'
    free = not sys._is_gil_enabled()
    assert free == bool(threaded), f'GIL {"off" if free else "on"} after the import, for a cp3{minor}{threaded} wheel'
    assert Path(d.__file__).is_relative_to(sys.prefix), f'imported from {d.__file__}, not the venv'


def check_sqlite() -> None:
    assert d.sqlite_version() == d.BUNDLED_SQLITE_VERSION, 'linked the system SQLite, not the bundled one'
    options = d.sqlite_compile_options()
    assert 'ENABLE_STAT4' not in options and 'DEFAULT_MEMSTATUS=0' in options, (
        f"built without .cargo/config.toml's SQLite flags: {options}"
    )
    # Opening a cache is what installs the mutexes, so this runs after one is open.
    status = d._core._sqlite_mutex_status()
    if sys.platform == 'win32':
        assert 'MUTEX_W32' in options and status == 'native', (options, status)
    else:
        assert 'MUTEX_PTHREADS' in options and status == 'installed', (options, status)


def check_symbols() -> None:
    """The extension exports its init function and no bundled C symbol: a bundled zstd or SQLite symbol that leaked
    would be bound by whatever else the process loads (Python's own `compression.zstd`)."""
    if sys.platform == 'win32':
        return  # A DLL exports only what is marked for export.
    nm = shutil.which('nm')
    assert nm, 'nm is needed to check the exported symbols'
    flags = ['-gU'] if sys.platform == 'darwin' else ['-D', '--defined-only']
    listed = subprocess.run([nm, *flags, d._core.__file__], check=True, capture_output=True, text=True).stdout
    names = [line.split()[-1] for line in listed.splitlines() if line.strip()]
    leaked = [name for name in names if re.match(r'_?(ZSTD|ZDICT|HUF|FSE|XXH|sqlite3)_', name)]
    assert not leaked, f'the extension exports bundled C symbols: {leaked[:10]}'
    assert any(name.lstrip('_') == 'PyInit__core' for name in names), names[:10]


def check_round_trips(tmp: str) -> None:
    assert issubclass(d.Timeout, TimeoutError) and issubclass(d.UnsafeValueError, TypeError)
    big, packed = b'x' * 200_000, b'compressible bytes. ' * 20_000
    with d.Cache(tmp + '/c') as cache:
        check_sqlite()
        cache.set('small', 1, tag='t')
        cache.set('big', big)
        assert cache.get('small') == 1 and cache.get('big') == big
        assert cache.evict('t') == 1 and 'small' not in cache
        cache.push('job')
        assert cache.pull()[1] == 'job'
        # Compressed: from a source, and through compress= on a value passed whole.
        cache.set('streamed', io.BytesIO(big), read=True)
        cache.set('packed', packed, compress=9)
        for key in ('streamed', 'packed'):
            with cache.read(key) as reader:
                assert not reader.seekable(), f'{key} was stored uncompressed'
        with cache.read('streamed') as reader:
            assert reader.read() == big
        assert cache.get('streamed') == big and cache.get('packed') == packed
        assert cache.check() == []
    with d.FanoutCache(tmp + '/f', shards=4) as fanout:
        for n in range(50):
            fanout.set(n, b'y' * 70_000)
        assert len(fanout) == 50 and fanout.get(7) == b'y' * 70_000
        assert fanout.check() == []


def main() -> None:
    wheel = Path(sys.argv[1]).name
    check_build(wheel)
    check_symbols()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        check_round_trips(tmp)
    build = 'free-threaded' if not sys._is_gil_enabled() else 'GIL'
    print(f'smoke ok: {wheel} on {sys.version.split()[0]} ({build}), SQLite {d.sqlite_version()}')


if __name__ == '__main__':
    main()
