"""Hunts for a macOS bug with nothing but the standard library: a short timed wait that never returns.

Two 24-hour soaks on macOS 27.2 (2026-12-13 and 2026-12-15, CPython 3.14.10 and 3.14.11, GIL builds)
each caught one thread stuck for minutes in an `Event.wait()` of a few milliseconds. The native stack
was `_PyParkingLot_Park` -> `_pthread_cond_wait` -> `__psynch_cvwait`, inside a relative timed wait
(plan 37's last Log entry has the disassembly). This script runs that shape with no extension module
loaded, so a hit is evidence against the OS or CPython and not against diskcache-oxide.

    python soak/macos_timed_wait_repro.py --hours 24 --out stuck-waits
    python soak/macos_timed_wait_repro.py --self-test        # proves a stuck thread is caught

Each worker process runs threads that wait 5 to 8 ms in a loop, while its main thread forks and a timer
delivers signals. Every thread counts its waits in a mapped file. The parent reports a thread whose
count stands still, then records a faulthandler dump and, on macOS, a native `sample` of the process.
Exit status: 1 if a wait got stuck, 0 if none did, 2 if the hunt itself failed.
"""

import argparse
import faulthandler
import mmap
import os
import platform
import random
import signal
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Optional

COUNTER = struct.Struct('=Q')
FORK_EVERY = (0.2, 0.6)
SIGNAL_EVERY = 0.05


def worker(counters: Path, dump: Path, threads: int, wedge: bool) -> None:
    parent = os.getppid()
    with counters.open('r+b') as file:
        counts = mmap.mmap(file.fileno(), threads * COUNTER.size)
    dump_file = dump.open('w')
    faulthandler.register(signal.SIGUSR2, file=dump_file, all_threads=True)
    signal.signal(signal.SIGALRM, lambda signum, frame: None)
    signal.setitimer(signal.ITIMER_REAL, SIGNAL_EVERY, SIGNAL_EVERY)
    never = threading.Event()

    def wait_loop(index: int) -> None:
        rng = random.Random(os.getpid() * 1000 + index)
        waits = 0
        while True:
            never.wait(rng.uniform(0.005, 0.008))
            waits += 1
            COUNTER.pack_into(counts, index * COUNTER.size, waits)
            if wedge and index == 0 and waits == 100:
                never.wait()

    for index in range(threads):
        threading.Thread(target=wait_loop, args=(index,), daemon=True).start()
    rng = random.Random(os.getpid())
    while os.getppid() == parent:  # a worker whose parent died goes too
        time.sleep(rng.uniform(*FORK_EVERY))
        pid = os.fork()
        if pid == 0:
            os._exit(0)
        os.waitpid(pid, 0)


class Hunt:
    def __init__(self, args: argparse.Namespace) -> None:
        self.args = args
        self.out: Path = args.out
        self.out.mkdir(parents=True, exist_ok=True)
        self.events = (self.out / 'events.log').open('a', buffering=1)
        self.workers: list[subprocess.Popen[bytes]] = []
        self.maps: list[mmap.mmap] = []
        self.stuck = 0

    def note(self, text: str) -> None:
        line = f'{time.strftime("%Y-%m-%d %H:%M:%S")} {text}'
        print(line, flush=True)
        self.events.write(line + '\n')

    def start(self, index: int) -> None:
        counters = self.out / f'worker-{index}.counts'
        counters.write_bytes(bytes(self.args.threads * COUNTER.size))
        with counters.open('r+b') as file:
            self.maps.append(mmap.mmap(file.fileno(), 0))
        command = [sys.executable, '-W', 'ignore::DeprecationWarning', __file__, '--worker', str(counters)]
        command += ['--dump', str(self.out / f'worker-{index}.tracebacks.txt'), '--threads', str(self.args.threads)]
        if self.args.self_test and index == 0:
            command.append('--wedge')
        self.workers.append(subprocess.Popen(command))

    def record(self, index: int, thread: int, still_for: float) -> None:
        self.stuck += 1
        pid = self.workers[index].pid
        self.note(f'STUCK worker {index} (pid {pid}) thread {thread}: no wait returned for {still_for:.0f} s')
        os.kill(pid, signal.SIGUSR2)
        if sys.platform == 'darwin':
            sample = self.out / f'worker-{index}-thread-{thread}-{time.strftime("%H%M%S")}.sample.txt'
            subprocess.run(['sample', str(pid), '3', '-file', str(sample)], capture_output=True, timeout=120)

    def waits(self) -> int:
        return sum(
            COUNTER.unpack_from(counts, n * COUNTER.size)[0] for counts in self.maps for n in range(self.args.threads)
        )

    def run(self) -> int:
        args = self.args
        self.note(
            f'start: {platform.platform()}, Python {sys.version.split()[0]}, '
            f'{args.procs} processes of {args.threads} threads, {args.hours:g} h'
        )
        for index in range(args.procs):
            self.start(index)
        now = time.monotonic()
        end = now + args.hours * 3600
        next_summary = now + 600
        # (worker, thread) -> its last count, when that was first seen, and whether it was reported
        seen: dict[tuple[int, int], tuple[int, float, bool]] = {}
        last_poll = now
        while now < end:
            time.sleep(1)
            now = time.monotonic()
            # The whole machine slept or stalled: that isn't one stuck thread, so start counting again.
            if now - last_poll > 5:
                self.note(f'this process was held up for {now - last_poll:.0f} s; every count starts over')
                seen.clear()
            for index, process in enumerate(self.workers):
                if process.poll() is not None:
                    self.note(f'worker {index} exited with {process.returncode}')
                    return 2
                for thread in range(args.threads):
                    count = COUNTER.unpack_from(self.maps[index], thread * COUNTER.size)[0]
                    last = seen.get((index, thread))
                    if last is None or last[0] != count:
                        if last is not None and last[2]:
                            self.note(f'worker {index} thread {thread} moved again after {now - last[1]:.0f} s')
                        seen[index, thread] = (count, now, False)
                    elif not last[2] and now - last[1] >= args.stuck_after:
                        seen[index, thread] = (count, last[1], True)
                        self.record(index, thread, now - last[1])
            if args.self_test and self.stuck:
                break
            if now >= next_summary:
                next_summary += 600
                self.note(f'running: {self.waits():,} waits, {self.stuck} stuck')
            last_poll = time.monotonic()
        self.note(f'end: {self.waits():,} waits, {self.stuck} stuck')
        return 1 if self.stuck else 0

    def stop(self) -> None:
        for process in self.workers:
            process.kill()
        for process in self.workers:
            process.wait()


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description='Hunt for a timed wait that never returns.')
    parser.add_argument('--hours', type=float, default=24.0)
    parser.add_argument('--procs', type=int, default=10)
    parser.add_argument('--threads', type=int, default=8)
    parser.add_argument('--stuck-after', type=float, default=20.0, help='seconds without a wait returning')
    parser.add_argument('--out', type=Path, default=Path('soak-results/stuck-waits'))
    parser.add_argument('--self-test', action='store_true', help='wedge one thread on purpose and catch it')
    parser.add_argument('--worker', type=Path, help=argparse.SUPPRESS)
    parser.add_argument('--dump', type=Path, help=argparse.SUPPRESS)
    parser.add_argument('--wedge', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    if args.worker:
        worker(args.worker, args.dump, args.threads, args.wedge)
        return 0
    hunt = Hunt(args)
    try:
        return hunt.run()
    finally:
        hunt.stop()


if __name__ == '__main__':
    sys.exit(main())
