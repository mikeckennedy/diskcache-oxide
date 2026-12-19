#!/usr/bin/env bash
# Runs tests/unit/test_mixed_versions.py: 0.1.2 and this build on one cache directory (0.1.2 refuses
# format 3; this build opens its own cache in diskcache-oxide-format-3 beside 0.1.2's; and
# remove_old_formats() with a 0.1.2 worker still running never touches the new cache). Then
# tests/unit/test_mixed_compressed.py: 0.5.8 on a cache holding this build's compressed values. Then
# tests/unit/test_mixed_sqlite.py: the last release and this build, with their two SQLites, on one cache at once.
#
# Usage: scripts/mixed-version.sh [wheel-or-requirement]
#   default: the shipped 0.1.2 wheel for this platform and CPython 3.14, from dist/0.1.2/ or dist/.
#   0.1.2 was never on PyPI, so without a wheel there's nothing to install. The old version gets its
#   own venv in target/mixed-version/ (never the project's).
set -euo pipefail
cd "$(dirname "$0")/.."

old="${1:-}"
if [[ -z "$old" ]]; then
    # Chosen by platform tag: uv venvs have no pip, so `pip debug` can't be asked.
    case "$(uname -s)-$(uname -m)" in
        Darwin-arm64) platform='macosx_*_arm64' ;;
        Linux-x86_64 | Linux-aarch64) platform="manylinux_*_$(uname -m)" ;;
        *) platform='' ;;
    esac
    shopt -s nullglob
    if [[ -n "$platform" ]]; then
        for wheel in dist/0.1.2/diskcache_oxide-0.1.2-cp314-cp314-$platform.whl \
            dist/diskcache_oxide-0.1.2-cp314-cp314-$platform.whl; do
            old="$wheel"
            break
        done
    fi
    shopt -u nullglob
    if [[ -z "$old" ]]; then
        echo "no diskcache-oxide 0.1.2 wheel for $(uname -s) $(uname -m) and CPython 3.14 in dist/0.1.2/ or dist/;" \
            "pass one: scripts/mixed-version.sh path/to/diskcache_oxide-0.1.2-....whl" >&2
        exit 1
    fi
fi
echo "old side from: $old"
env_dir="$PWD/target/mixed-version"
rm -rf "$env_dir"
uv venv -q --python 3.14 "$env_dir"
uv pip install -q --python "$env_dir/bin/python" "$old"
"$env_dir/bin/python" -c 'import diskcache_oxide; print("old side:", diskcache_oxide.__version__)'
ulimit -n 10240 2>/dev/null || true
DCO_OLD_PYTHON="$env_dir/bin/python" venv/bin/pytest -q -p no:cacheprovider tests/unit/test_mixed_versions.py

# The last release before compressed values (plan 36): it shares format 3 with this build, so it opens the
# same cache and meets rows in a mode it has never heard of (tests/unit/test_mixed_compressed.py).
# DCO_PREVIOUS takes a wheel or a requirement; the default comes from PyPI.
previous="${DCO_PREVIOUS:-diskcache-oxide==0.5.8}"
echo "previous side from: $previous"
previous_dir="$PWD/target/mixed-version-previous"
rm -rf "$previous_dir"
uv venv -q --python 3.14 "$previous_dir"
uv pip install -q --python "$previous_dir/bin/python" "$previous"
"$previous_dir/bin/python" -c 'import diskcache_oxide; print("previous side:", diskcache_oxide.__version__)'
DCO_PREVIOUS_PYTHON="$previous_dir/bin/python" venv/bin/pytest -q -p no:cacheprovider tests/unit/test_mixed_compressed.py

# The last release and this build at the same moment, as a rolling deploy runs them: two SQLites on one WAL and
# -shm (tests/unit/test_mixed_sqlite.py). DCO_ROLLING takes a wheel or a requirement; set the default to the
# last release. It says so when both sides bundle the same SQLite, since then only the engines differ.
rolling="${DCO_ROLLING:-diskcache-oxide==0.6.11}"
echo "rolling side from: $rolling"
rolling_dir="$PWD/target/mixed-version-rolling"
rm -rf "$rolling_dir"
uv venv -q --python 3.14 "$rolling_dir"
uv pip install -q --python "$rolling_dir/bin/python" "$rolling"
"$rolling_dir/bin/python" -c 'import diskcache_oxide as d; print("rolling side:", d.__version__, "SQLite", d.sqlite_version())'
venv/bin/python -c 'import diskcache_oxide as d; print("this build:", d.__version__, "SQLite", d.sqlite_version())'
sqlite_of() { "$1" -c 'import diskcache_oxide as d; print(d.sqlite_version())'; }
if [[ "$(sqlite_of "$rolling_dir/bin/python")" == "$(sqlite_of venv/bin/python)" ]]; then
    echo "NOTE: both sides bundle the same SQLite, so this stage compares the two engines only"
fi
DCO_ROLLING_PYTHON="$rolling_dir/bin/python" DCO_ROLLING_SECONDS="${DCO_ROLLING_SECONDS:-60}" \
    venv/bin/pytest -q -p no:cacheprovider tests/unit/test_mixed_sqlite.py
