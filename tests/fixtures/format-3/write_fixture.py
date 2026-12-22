"""Writes the saved caches that `tests/unit/test_saved_caches.py` opens on every run (plan 40, step 4).

Run it with the release whose caches are to be saved, installed from its wheel, once, and commit what it writes:

    python tests/fixtures/format-3/write_fixture.py tests/fixtures/format-3/<release>

It writes two caches and `manifest.json`:

- `plain/`, a `Cache` opened with no settings at all, as most are. A value of 64 KiB or more is a file holding
  the value's own bytes, in each of the five ways a value is stored (`str`, `bytes`, msgpack, JSON, pickle), and
  one stored from a source is a compressed file. It also holds a queue.
- `fanout/`, a 2-shard `FanoutCache` with every setting changed (`SETTINGS`), `compress_all` among them, so the
  same values are compressed in their files.

Both hold the same entries: keys of every type and at the edges of each (an embedded NUL, the widest integers,
the infinities, a tuple nested as deep as tuples go, and keys Python calls equal that a cache keeps apart),
values of every type in both serializers, pickled values, two registered types, tags, and an entry that expires
in 2100. It reads everything back before it finishes, so what it saves is what it meant to.

**The data here is frozen.** The test imports this file for what every saved release holds, so once a
release's directory is committed, a change to `KEYS`, `VALUES` or the rest makes that directory's test fail.
The manifest carries a hash of the data to say so plainly (`data_hash`). To cover something new, write a
second script beside this one with directories of its own; don't edit this one's data.

It has to run under every release it is used with, so it uses nothing newer than 0.6.10's API, and never the
standard library's `sqlite3` in a process that has a cache open.
"""

from __future__ import annotations

import dataclasses
import datetime
import decimal
import hashlib
import importlib.metadata
import io
import json
import platform
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import diskcache_oxide
from diskcache_oxide import Cache, FanoutCache, TypeRegistry

DATABASE = 'diskcache-oxide.sqlite'
SHARDS = 2
DEFAULTS: dict[str, Any] = {
    'size_limit': 2**30,
    'cull_limit': 10,
    'eviction_policy': 'least-recently-stored',
    'compress': 3,
    'compress_all': False,
}
"""What a cache opened with no settings has. 1.x keeps these, so `plain/` is checked against them."""
SETTINGS: dict[str, Any] = {
    'size_limit': 64 * 2**20,
    'cull_limit': 5,
    'eviction_policy': 'none',
    'compress': 5,
    'compress_all': True,
}
FAR = 4_102_444_800.0  # 2100-01-01: an expiry no test run reaches.
QUEUE = ['first', b'second', {'third': 3}]
INLINE, FILE = 0, 1
STORED = [[mode, INLINE] for mode in (1, 2, 3, 4, 5, 6, 7)] + [
    [mode, FILE] for mode in (1, 2, 3, 4, 5, 9, 10, 11, 12, 13)
]
"""Every way a value is stored, as `[mode, in a file]`, and the saved caches must hold them all between them.
Modes 1 to 5 are `str`, `bytes`, msgpack, JSON and pickle, 6 and 7 are numbers, and 9 to 13 are 1 to 5
compressed. A value goes to a file at 64 KiB, before any compression, so a compressed one is always a file."""


@dataclasses.dataclass(frozen=True)
class Point:
    x: int
    y: int


@dataclasses.dataclass(frozen=True)
class Version:
    major: int
    minor: int


def types() -> TypeRegistry:
    registry = TypeRegistry()
    registry.register(Point, name='fixture.Point')
    registry.register(
        Version,
        name='fixture.Version',
        encode=lambda version: f'{version.major}.{version.minor}',
        decode=lambda text: Version(*map(int, text.split('.'))),
    )
    return registry


def noise(n: int) -> bytes:
    """`n` bytes that don't compress, the same on every run."""
    out, block = bytearray(), b'saved-cache'
    while len(out) < n:
        block = hashlib.sha256(block).digest()
        out += block
    return bytes(out[:n])


def deep(levels: int) -> Any:
    """A tuple nested `levels` deep."""
    key: Any = ()
    for _ in range(levels - 1):
        key = (key,)
    return key


def canon(value: Any) -> str:
    """`value` as text that tells apart what `==` doesn't: `1`, `1.0` and `True`, a list and a tuple, `0.0` and
    `-0.0`, two orders of one dict, one instant in two time zones, `Decimal('1.1')` and `Decimal('1.10')`."""
    name = type(value).__name__
    if isinstance(value, (list, tuple)):
        return f'{name}[{", ".join(canon(item) for item in value)}]'
    if isinstance(value, (set, frozenset)):
        return f'{name}{{{", ".join(sorted(canon(item) for item in value))}}}'
    if isinstance(value, dict):
        return f'{name}{{{", ".join(f"{canon(key)}: {canon(item)}" for key, item in value.items())}}}'
    return f'{name}:{value!r}'


UTC = datetime.UTC

# No two of these are equal in Python, so they can be the keys of one dict. `TWINS` has the ones that are.
KEYS: list[Any] = ['s', '', 'ünïcode', 'a\x00b', '\U0001f600', b'b', b'', b'\x00', b'a\x00\xffb', b'\xff']
KEYS += [7, -1, 2**62, 2**63 - 1, -(2**63), 1.5, -2.5, float('inf'), float('-inf'), True, False, None]
KEYS += [(), ((),), ('t', 1), ('t', 1, (b'x', None, (2.5, False))), ('a\x00b', b'\x00'), deep(32)]

TWINS: list[tuple[Any, str]] = [
    (1, 'the int 1'),
    (1.0, 'the float 1.0'),
    (0, 'the int 0'),
    (0.0, 'the float 0.0'),
    (('t', True), 'a tuple holding True'),
    (('t', 1.0), 'a tuple holding 1.0'),
]
"""Keys that Python calls equal to one in `KEYS`, or to each other, and a cache keeps apart (D-044)."""

VALUES: dict[str, Any] = {
    'none': None,
    'true': True,
    'false': False,
    'int': 7,
    'big int': 2**62,
    'negative': -(2**63),
    'past int64': 2**63,
    'past uint64': 2**64,
    'float': 1.5,
    'negative zero': -0.0,
    'infinity': float('inf'),
    'not a number': float('nan'),
    'str': 'text ünïcode',
    'empty str': '',
    'bytes': b'\x00bytes\xff',
    'empty bytes': b'',
    'list': [1, 'a', [None, 2.5, float('-inf')]],
    'dict': {'k': [1, 2], 'n': None, 'nested': {'deep': True}},
    'dict of other keys': {1: 'a', 2.5: 'b', (1, 2): 'c', None: 'd', b'k': 'e'},
    'dict with a dollar': {'$int': 'not one', 'k': 1},
    'tuple': (1, 'a', (2,)),
    'set': {1, 2, 3},
    'frozenset': frozenset({'a', 'b'}),
    'empties': [[], {}, (), set(), frozenset()],
    'empty list': [],
    'empty dict': {},
    'empty tuple': (),
    'empty set': set(),
    'datetime': datetime.datetime(2026, 12, 18, 9, 30, 15, 123456, tzinfo=UTC),
    'whole seconds': datetime.datetime(2026, 12, 18, 9, 30, 15, tzinfo=UTC),
    'before 1970': datetime.datetime(1969, 7, 20, 20, 17, 40, 5, tzinfo=UTC),
    'another offset': datetime.datetime(
        2026, 12, 18, 9, 30, 15, 1, tzinfo=datetime.timezone(datetime.timedelta(hours=5, minutes=30))
    ),
    'naive datetime': datetime.datetime(2026, 12, 18, 9, 30, 15),
    'second 01:30': datetime.datetime(2026, 11, 1, 1, 30, fold=1),
    'date': datetime.date(2026, 12, 18),
    'decimal': decimal.Decimal('1234567890.0123456789'),
    'decimal zeros': decimal.Decimal('1.10'),
    'point': Point(3, 4),
    'points': [Point(1, 2), {'at': Point(5, 6)}],
    'version': Version(1, 0),
    'versions': (Version(0, 6), [Version(1, 0)]),
}

ROWS = [{'row': n, 'text': 'the same words again'} for n in range(2_000)]


def entries() -> dict[Any, Any]:
    """What `Cache(directory, types=types())` reads back from either cache, key to value, but for `TWINS`."""
    out: dict[Any, Any] = {('key', n): key for n, key in enumerate(KEYS)}
    out.update({key: ('keyed', n) for n, key in enumerate(KEYS)})
    for serializer in ('msgpack', 'json'):
        out.update({(serializer, name): value for name, value in VALUES.items()})
    out['file: bytes'] = noise(70_000)
    out['file: str'] = noise(33_000).hex()
    out['packed: str'] = 'compressible text. ' * 3_500
    out['packed: bytes'] = b'compressible bytes. ' * 3_400
    out['packed: source'] = b'streamed in. ' * 6_000
    out['packed: msgpack'] = ROWS
    out['packed: json'] = ROWS
    out['tagged: str'] = 1
    out['tagged: typed'] = 2
    out['expires'] = 'in 2100'
    return out


def everything() -> list[tuple[Any, Any]]:
    return [*entries().items(), *TWINS]


PICKLED = {'pickle: complex': complex(1, 2), 'packed: pickle': [complex(n, 1) for n in range(2_800)]}
"""Read with `pickle=True` only: a handle without it refuses them."""
TAGS = {'tagged: str': 'group', 'tagged: typed': ('group', 2)}


def data_hash() -> str:
    """One hash over everything the saved caches hold. A manifest carries the one its cache was written from."""
    parts = [everything(), PICKLED, TAGS, QUEUE, SETTINGS, DEFAULTS, STORED, SHARDS, FAR]
    return hashlib.sha256('\n'.join(canon(part) for part in parts).encode()).hexdigest()


def is_json(key: Any) -> bool:
    return key == 'packed: json' or (isinstance(key, tuple) and key[:1] == ('json',))


def is_queue(key: Any) -> bool:
    return isinstance(key, str) and key.startswith('jobs-')


def fill(cache: Any, directory: Path, opener: Any) -> None:
    """Stores everything through handles opened the way each entry needs."""
    with opener(directory, serializer='json', types=types()) as as_json:
        for key, value in everything():
            if is_json(key):
                as_json.set(key, value)
    with opener(directory, pickle=True) as pickling:
        for key, value in PICKLED.items():
            pickling.set(key, value)
    for key, value in everything():
        if is_json(key):
            continue
        if key == 'packed: source':
            cache.set(key, io.BytesIO(value), read=True)
        elif key in ('tagged: str', 'tagged: typed'):
            cache.set(key, value, tag=TAGS[key])
        elif key == 'expires':
            cache.set(key, value, expire=FAR - time.time())
        else:
            cache.set(key, value)


def verify(cache: Any, pickling: Any, settings: dict[str, Any]) -> None:
    """Everything `fill` stored reads back as it was written, by `canon`. Used here and by the test."""
    missing = object()
    for key, value in everything():
        got = cache.get(key, default=missing)
        assert got is not missing, f'{canon(key)[:200]} is missing'
        assert canon(got) == canon(value), (canon(key)[:200], canon(got)[:200])
    for key, value in PICKLED.items():
        assert canon(pickling.get(key)) == canon(value), key
    listed = sorted(canon(key) for key in cache if not is_queue(key))
    stored = sorted(canon(key) for key in [*(key for key, _ in everything()), *PICKLED])
    assert listed == stored, set(listed) ^ set(stored)
    for key, tag in TAGS.items():
        assert canon(cache.get(key, tag=True)) == canon((entries()[key], tag)), key
    value, expires = cache.get('expires', expire_time=True)
    assert value == 'in 2100' and abs(expires - FAR) < 5, expires
    with cache.read('packed: source') as reader:
        assert reader.read() == entries()['packed: source']
    with cache.read('file: bytes') as reader:
        assert reader.read() == entries()['file: bytes']
    for name, setting in settings.items():
        assert getattr(cache, name) == setting, (name, getattr(cache, name))


def stored(databases: list[Path]) -> list[list[int]]:
    """Each `[mode, in a file]` in `databases`, read in another process (never a second SQLite in this one)
    and with `immutable=1`, so the system's SQLite changes nothing in a saved file."""
    script = (
        'import json, sqlite3, sys\nfound = set()\n'
        'for uri in sys.argv[1:]:\n'
        '    con = sqlite3.connect(uri, uri=True)\n'
        '    found |= set(con.execute("SELECT DISTINCT mode, filename IS NOT NULL FROM cache"))\n'
        '    con.close()\n'
        'print(json.dumps(sorted(found)))'
    )
    uris = [f'{database.resolve().as_uri()}?immutable=1' for database in databases]
    done = subprocess.run([sys.executable, '-c', script, *uris], check=True, capture_output=True)
    return json.loads(done.stdout)


def databases(out: Path) -> list[Path]:
    return [out / 'plain' / DATABASE, *(out / 'fanout' / f'{n:03}' / DATABASE for n in range(SHARDS))]


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def files(out: Path) -> dict[str, str]:
    """Every saved file but the manifest, by its path under `out`, with its SHA-256."""
    paths = sorted(path for path in out.rglob('*') if path.is_file() and path.name != 'manifest.json')
    return {path.relative_to(out).as_posix(): digest(path) for path in paths}


def write(out: Path) -> dict[str, Any]:
    """Writes both caches and the manifest into `out` with the build that is running, and returns the manifest."""
    kinds: list[tuple[str, Any, dict[str, Any], dict[str, Any]]] = [
        ('plain', Cache, {}, DEFAULTS),
        ('fanout', FanoutCache, {'shards': SHARDS, **SETTINGS}, SETTINGS),
    ]
    for name, opener, asked, settings in kinds:
        directory = out / name
        with opener(directory, types=types(), **asked) as cache:
            fill(cache, directory, opener)
            if name == 'plain':
                for item in QUEUE:
                    cache.push(item, prefix='jobs')
            with opener(directory, pickle=True) as pickling:
                verify(cache, pickling, settings)
            assert cache.check() == []
            assert cache.checkpoint() is True, 'everything is in the database files'
    for database in databases(out):
        assert database.stat().st_size > 0, database
        for suffix in ('-wal', '-shm'):
            leftover = database.with_name(database.name + suffix)
            assert not leftover.exists() or suffix == '-shm' or leftover.stat().st_size == 0, leftover
            leftover.unlink(missing_ok=True)
    found = stored(databases(out))
    lacking = [way for way in STORED if way not in found]
    assert not lacking, f'no value is stored as {lacking} ([mode, in a file]); found {found}'
    extension = next(Path(diskcache_oxide.__file__).parent.glob('_core.*.*'))
    manifest = {
        'written_by': diskcache_oxide.__version__,
        'sqlite': diskcache_oxide.sqlite_version(),
        'python': sys.version.split()[0],
        'platform': platform.platform(),
        'extension': {'name': extension.name, 'sha256': digest(extension)},
        'data': data_hash(),
        'stored': found,
        'files': files(out),
    }
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return manifest


def main(out: Path) -> None:
    """`write`, after refusing what a saved cache must never be: rewritten, misnamed, or from a source tree."""
    version = diskcache_oxide.__version__
    if out.exists():
        raise SystemExit(f'{out} exists: a saved cache is written once, by its release, and never again')
    if out.name != version:
        raise SystemExit(f'{out.name} is not the release that is installed, {version}: name the directory for it')
    origin = importlib.metadata.distribution('diskcache-oxide').read_text('direct_url.json') or ''
    if '"editable"' in origin:
        raise SystemExit('diskcache-oxide is an editable install here: write a saved cache with the released wheel')
    print(f'wrote {out}: {json.dumps(write(out), indent=2)}')


if __name__ == '__main__':
    main(Path(sys.argv[1]))
