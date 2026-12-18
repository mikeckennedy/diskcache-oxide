"""The last release and this build, which bundle different SQLites, working on one cache at the same moment, as
during a rolling deploy (plan 38, step 10).

Both sides map the same `-shm`, append to the same WAL, and checkpoint and restart it under each other, so any
difference between the two SQLites in the WAL, its index or their locks would show here as a lost update, a torn
transaction, a damaged value or a failed `check()`. `test_mixed_compressed.py` covers what an old release does
with rows it doesn't know, one process at a time; nothing there runs both at once.

The old side runs the released wheel in a Python of its own named by `DCO_ROLLING_PYTHON`
(`scripts/mixed-version.sh` builds it); without it the tests are skipped. `DCO_ROLLING_SECONDS` sets how long
each run lasts.
"""

import json
import os
import random
import subprocess
import sys
import time
from pathlib import Path

import diskcache_oxide
import pytest
from diskcache_oxide import Cache

ROLLING_PYTHON = os.environ.get('DCO_ROLLING_PYTHON')
SECONDS = float(os.environ.get('DCO_ROLLING_SECONDS', '5'))
pytestmark = [
    pytest.mark.skipif(
        not ROLLING_PYTHON, reason='set DCO_ROLLING_PYTHON to a Python with the last released diskcache-oxide'
    ),
    pytest.mark.timeout(2 * SECONDS + 180),
]

# The same program on both sides. Every value says who wrote it and carries its own digest, so a page read from
# the wrong place in the WAL can't pass for a value.
WORKER = """
import hashlib, json, os, random, sys, time
import diskcache_oxide
from diskcache_oxide import Cache

directory, name, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
# One byte for every commit, written once the commit has returned. The kernel keeps it when this process is
# killed, so the files' sizes say how many commits the cache must still hold.
incr_log, pair_log = (
    os.open(f'{directory}.{name}.{os.getpid()}.{kind}', os.O_CREAT | os.O_EXCL | os.O_WRONLY)
    for kind in ('incr', 'pair')
)
rng = random.Random(name)

def make(n, size):
    body = rng.randbytes(size)
    return name.encode() + b':' + str(n).encode() + b':' + hashlib.sha256(body).digest() + body

def verify(value):
    head, number, rest = value.split(b':', 2)
    assert hashlib.sha256(rest[32:]).digest() == rest[:32], ('damaged value', head, number)

def open_cache():
    return Cache(directory, timeout=30, wal_size_limit=1024 * 1024)

done = {'incr': 0, 'pairs': 0, 'seen': 0, 'checkpoints': 0, 'opens': 1}
cache = open_cache()
print(json.dumps({'version': diskcache_oxide.__version__, 'sqlite': diskcache_oxide.sqlite_version()}), flush=True)
deadline = time.monotonic() + seconds
n = 0
while time.monotonic() < deadline:
    n += 1
    cache.incr('total')
    os.write(incr_log, b'.')
    done['incr'] += 1
    # Small values in the WAL, and now and then one in a value file.
    cache.set(f'shared{rng.randrange(200)}', make(n, 100_000 if n % 50 == 0 else rng.randrange(2_000)))
    for _ in range(5):
        value = cache.get(f'shared{rng.randrange(200)}')
        if value is not None:
            verify(value)
            done['seen'] += 1
    with cache.transact():
        left, right = cache.get('left', 0), cache.get('right', 0)
        assert left == right, ('torn transaction', left, right)
        cache.set('left', left + 1)
        cache.set('right', right + 1)
    os.write(pair_log, b'.')
    done['pairs'] += 1
    if n % 7 == 0:
        cache.delete(f'shared{rng.randrange(200)}')
    if n % 40 == 0:
        done['checkpoints'] += bool(cache.checkpoint())
    if n % 150 == 0:
        # A close and an open, so each side also joins a WAL the other is part way through.
        cache.close()
        cache = open_cache()
        done['opens'] += 1
cache.close()
print(json.dumps(done), flush=True)
"""

CHECK = """
import json, sys
from diskcache_oxide import Cache
with Cache(sys.argv[1]) as cache:
    print(json.dumps([str(w.message) for w in cache.check()]))
"""


def start(python: str, directory: Path, name: str, seconds: float) -> subprocess.Popen[str]:
    return subprocess.Popen(
        [python, '-c', WORKER, str(directory), name, str(seconds)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        cwd='/',
    )


def sides() -> dict[str, str]:
    assert ROLLING_PYTHON
    return {'old': ROLLING_PYTHON, 'new': sys.executable}


def assert_sound(directory: Path, first: str = 'old') -> None:
    """Both builds find the cache sound, SQLite's own integrity check included. `first` opens it first."""
    for side, python in sorted(sides().items(), key=lambda item: item[0] != first):
        done = subprocess.run(
            [python, '-c', CHECK, str(directory)], capture_output=True, text=True, timeout=120, cwd='/'
        )
        assert done.returncode == 0, (side, done.stderr)
        assert json.loads(done.stdout) == [], side


def assert_commits_kept(directory: Path, kills: int) -> int:
    """Every commit a worker saw return is still there, and nothing else but one more per killed process: the
    commit it died after making and before recording. Returns the number recorded."""

    def recorded(kind: str) -> int:
        return sum(log.stat().st_size for log in directory.parent.glob(f'{directory.name}.*.{kind}'))

    with Cache(directory) as cache:
        assert recorded('incr') <= cache.get('total', 0) <= recorded('incr') + kills
        assert cache.get('left', 0) == cache.get('right', 0)
        assert recorded('pair') <= cache.get('left', 0) <= recorded('pair') + kills
    return recorded('incr')


def test_two_sqlites_lose_no_update_and_tear_no_transaction(tmp_path: Path) -> None:
    directory = tmp_path / 'c'
    Cache(directory).close()
    workers = {
        f'{side}{n}': start(python, directory, f'{side}{n}', SECONDS)
        for side, python in sides().items()
        for n in range(2)
    }
    reports = {}
    try:
        for name, worker in workers.items():
            out, err = worker.communicate(timeout=SECONDS + 120)
            assert worker.returncode == 0, (name, err)
            reports[name] = [json.loads(line) for line in out.splitlines()]
    finally:
        for worker in workers.values():
            worker.kill()

    versions = {name: first['version'] for name, (first, _) in reports.items()}
    assert versions['new0'] == diskcache_oxide.__version__, versions
    totals = {name: last for name, (_, last) in reports.items()}
    assert all(last['seen'] and last['opens'] > 1 for last in totals.values()), totals
    for side in sides():
        assert sum(last['checkpoints'] for name, last in totals.items() if name.startswith(side)), (side, totals)
    print(totals)
    with Cache(directory) as cache:
        assert cache['total'] == sum(last['incr'] for last in totals.values()), totals
        assert cache['left'] == cache['right'] == sum(last['pairs'] for last in totals.values()), totals
    assert_commits_kept(directory, kills=0)
    assert_sound(directory)


def test_either_sqlite_recovers_a_wal_the_other_was_killed_writing(tmp_path: Path) -> None:
    directory = tmp_path / 'c'
    Cache(directory).close()
    rng = random.Random(38)
    deadline = time.monotonic() + SECONDS
    rounds = kills = recoveries = 0
    workers = {side: start(python, directory, side, 600) for side, python in sides().items()}
    try:
        while time.monotonic() < deadline:
            time.sleep(rng.uniform(0.2, 0.5))
            # Every other round both die, so whoever opens next recovers the WAL from its file alone.
            victims = list(workers) if rounds % 2 else [rng.choice(list(workers))]
            for side in victims:
                assert workers[side].poll() is None, (side, workers[side].communicate()[1])
                workers[side].kill()
            for side in victims:
                workers[side].communicate()
            rounds += 1
            kills += len(victims)
            if len(victims) == len(workers):
                recoveries += 1
                assert_sound(directory, first='new' if recoveries % 2 else 'old')
                assert_commits_kept(directory, kills)
            for side in victims:
                workers[side] = start(sides()[side], directory, side, 600)
    finally:
        for worker in workers.values():
            worker.kill()
            worker.communicate()
    kills += len(workers)
    commits = assert_commits_kept(directory, kills)
    print(f'{kills} processes killed, {recoveries} recoveries with no process left, {commits} increments kept')
    assert recoveries >= 2, 'too short a run for each side to recover once'
    assert commits > 0
    assert_sound(directory)
