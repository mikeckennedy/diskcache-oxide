"""The files a release is made of, for the release workflows (plan 39) and for checking them by hand.

    python3 scripts/release_files.py version                    # workspace.package.version from Cargo.toml
    python3 scripts/release_files.py changelog VERSION          # CHANGELOG.md has a dated entry for VERSION
    python3 scripts/release_files.py expected VERSION           # the 17 file names, one per line
    python3 scripts/release_files.py collect DIR SUMS VERSION   # DIR holds exactly those files; write SUMS
    python3 scripts/release_files.py verify DIR SUMS VERSION    # DIR holds exactly those files, as SUMS says

A release is the sdist and a wheel for each of four Pythons on four platforms. The names are those 0.6.11
shipped with; a build that comes out with any other name (a new macOS deployment target, a manylinux tag
that moved) fails `collect`, so the change is a decision and not a surprise on PyPI.

Standard library only, Python 3.11 or later (the runners' system Python).
"""

import argparse
import hashlib
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PYTHONS = ('cp314-cp314', 'cp314-cp314t', 'cp315-cp315', 'cp315-cp315t')
PLATFORMS = ('macosx_11_0_arm64', 'manylinux_2_28_aarch64', 'manylinux_2_28_x86_64', 'win_amd64')


def version() -> str:
    with open(ROOT / 'Cargo.toml', 'rb') as f:
        return tomllib.load(f)['workspace']['package']['version']


def expected(ver: str) -> list[str]:
    wheels = [f'diskcache_oxide-{ver}-{py}-{plat}.whl' for plat in PLATFORMS for py in PYTHONS]
    return sorted([f'diskcache_oxide-{ver}.tar.gz', *wheels])


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            digest.update(block)
    return digest.hexdigest()


def same_names(directory: Path, ver: str) -> list[str]:
    """The problems with DIR's names: anything missing from the expected list, and anything extra."""
    found = {p.name for p in directory.iterdir()}
    want = set(expected(ver))
    return [f'missing: {n}' for n in sorted(want - found)] + [f'unexpected: {n}' for n in sorted(found - want)]


def read_sums(sums: Path) -> dict[str, str]:
    table = {}
    for number, line in enumerate(sums.read_text().splitlines(), 1):
        parts = line.split(maxsplit=1)
        if len(parts) != 2 or not re.fullmatch(r'[0-9a-f]{64}', parts[0]):
            raise ValueError(f'{sums}, line {number}: not "<sha256>  <name>": {line!r}')
        table[parts[1].lstrip('*')] = parts[0]
    return table


def check_changelog(ver: str) -> list[str]:
    text = (ROOT / 'CHANGELOG.md').read_text()
    if re.search(rf'^## \[{re.escape(ver)}\] - \d{{4}}-\d{{2}}-\d{{2}}$', text, re.M):
        return []
    return [f'CHANGELOG.md has no "## [{ver}] - YYYY-MM-DD" entry']


def collect(directory: Path, sums: Path, ver: str) -> list[str]:
    if problems := same_names(directory, ver):
        return problems
    # The format sha256sum -c reads: digest, two spaces, name.
    sums.write_text(''.join(f'{sha256(directory / n)}  {n}\n' for n in expected(ver)))
    return []


def verify(directory: Path, sums: Path, ver: str) -> list[str]:
    if problems := same_names(directory, ver):
        return problems
    try:
        table = read_sums(sums)
    except ValueError as e:
        return [str(e)]
    if sorted(table) != expected(ver):
        return [f'{sums} lists {sorted(table)}, not the expected files']
    return [f'checksum mismatch: {n}' for n in expected(ver) if sha256(directory / n) != table[n]]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('version')
    commands.add_parser('changelog').add_argument('version')
    commands.add_parser('expected').add_argument('version')
    for name in ('collect', 'verify'):
        sub = commands.add_parser(name)
        sub.add_argument('directory', type=Path)
        sub.add_argument('sums', type=Path)
        sub.add_argument('version')
    args = parser.parse_args(argv)

    if args.command == 'version':
        print(version())
        return 0
    if args.command == 'expected':
        print('\n'.join(expected(args.version)))
        return 0
    if args.command == 'changelog':
        problems = check_changelog(args.version)
    elif args.command == 'collect':
        problems = collect(args.directory, args.sums, args.version)
    else:
        problems = verify(args.directory, args.sums, args.version)
    for problem in problems:
        print(f'{args.command}: {problem}', file=sys.stderr)
    if not problems:
        print(f'{args.command}: ok')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
