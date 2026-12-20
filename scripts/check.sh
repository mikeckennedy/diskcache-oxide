#!/usr/bin/env bash
# Everything a CI job would run, locally. Usage: scripts/check.sh [--slow] [--coverage]
#
# Builds the extension into one environment per supported Python, then runs the Rust checks, the
# extension smoke test, ty and ruff, and the conformance suite against diskcache 5.6.3
# (the oracle) and against diskcache-oxide in each.
set -euo pipefail
cd "$(dirname "$0")/.."
# dco_env: environments are built with `uv pip install`, never `uv sync`.
source scripts/uv_env.sh

SLOW=0
COVERAGE=0
for arg in "$@"; do
    case "$arg" in
        --slow) SLOW=1 ;;
        --coverage) COVERAGE=1 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

# environment directory : uv Python request
ENVS=("venv:3.14" ".venv-ft:3.14t" ".venv-315:3.15" ".venv-315t:3.15t")

step() { printf '\n==> %s\n' "$*"; }
# The shipped SQLite flags from .cargo/config.toml, with memory statistics turned back on.
memstatus_flags() { sed -n 's/^LIBSQLITE3_FLAGS = "\(.*\)"$/\1/p' .cargo/config.toml | sed 's/DEFAULT_MEMSTATUS=0/DEFAULT_MEMSTATUS=1/'; }

step 'cargo fmt --check'
cargo fmt --all --check

step 'cargo clippy'
cargo clippy --all-targets --quiet -- -D warnings

step 'cargo test'
cargo test --quiet

step 'cargo doc (warnings are errors)'
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --quiet

step 'cargo deny check'
cargo deny --log-level error check

# The shuttle models of the fork gate and the write lock (scripts/model-check.sh).
step 'model check (shuttle)'
if (( SLOW )); then scripts/model-check.sh 1000000; else scripts/model-check.sh 100000; fi

for spec in "${ENVS[@]}"; do
    env="${spec%%:*}"
    python="${spec##*:}"

    step "build + test on Python $python ($env)"
    dco_env "$env" "$python"
    # The `django` group (not a default one, so dco_env leaves it out): ty and tests/unit/test_django.py
    # need Django importable, and Django's own suite below needs its dependencies.
    uv export --quiet --locked --only-group django --no-emit-project --no-hashes --format requirements-txt \
        | uv pip install --quiet --python "$env/bin/python" -r -

    # -W error also catches CPython's warning if the extension ever re-enables the GIL.
    "$env/bin/python" -W error -c '
import sys
import diskcache_oxide as d
assert d.sqlite_version() == d.BUNDLED_SQLITE_VERSION, "linked the system SQLite, not the bundled one"
assert issubclass(d.Timeout, TimeoutError) and issubclass(d.UnsafeValueError, TypeError)
opts = d.sqlite_compile_options()
assert "ENABLE_STAT4" not in opts and "DEFAULT_MEMSTATUS=0" in opts, f"built without the SQLite flags from .cargo/config.toml: {opts}"
build = "free-threaded" if not sys._is_gil_enabled() else "GIL"
print(f"diskcache_oxide {d.__version__} on {sys.version.split()[0]} ({build}), SQLite {d.sqlite_version()}")
'
    # The extension exports its init function and nothing else: a bundled zstd or SQLite symbol that
    # leaked would be bound by whatever else the process loads (Python's own `compression.zstd`).
    so=$("$env/bin/python" -c 'import diskcache_oxide._core as c; print(c.__file__)')
    if command -v nm >/dev/null; then
        case "$(uname -s)" in
            Darwin) exported=$(nm -gU "$so" | awk '{print $NF}') ;;
            *) exported=$(nm -D --defined-only "$so" | awk '{print $NF}') ;;
        esac
        leaked=$(grep -E '^_?(ZSTD|ZDICT|HUF|FSE|XXH|sqlite3)_' <<<"$exported" || true)
        [[ -z "$leaked" ]] || { echo "the extension exports bundled C symbols:" "$leaked" >&2; exit 1; }
    fi
    # The whole repo (library, tests, bench, soak, scripts), not just the package: it takes seconds.
    "$env/bin/ty" check --python "$env"
    # Lint and formatting don't depend on the interpreter, so they run once, in the first env.
    if [[ "$spec" == "${ENVS[0]}" ]]; then
        "$env/bin/ruff" format --check --quiet .
        "$env/bin/ruff" check --quiet .
    fi

    # The suite against diskcache 5.6.3 (the behavior oracle), then against diskcache-oxide.
    "$env/bin/pytest" -q -p no:cacheprovider
    "$env/bin/pytest" -q -p no:cacheprovider --backend=oxide tests/conformance
    if (( SLOW )); then
        "$env/bin/pytest" -q -p no:cacheprovider -m slow
        "$env/bin/pytest" -q -p no:cacheprovider -m slow --backend=oxide tests/conformance
    fi

    # Django's own cache tests against DjangoCache, from each pinned sdist: 6.1 everywhere, 5.2 and 6.0
    # on 3.14 and 3.14t (they don't support 3.15).
    scripts/django-suite.sh --env "$env"

    # The example apps (examples/webapp and examples/django), on 3.14 and 3.14t: the `example`
    # dependency group, their type checks (the repo-wide ty run excludes them), and their tests,
    # multi-process gunicorn runs included.
    if [[ "$python" == 3.14 || "$python" == 3.14t ]]; then
        uv export --quiet --locked --only-group example --no-emit-project --no-hashes --format requirements-txt \
            | uv pip install --quiet --python "$env/bin/python" -r -
        "$env/bin/ty" check --python "$env" examples/webapp
        "$env/bin/pytest" -q -p no:cacheprovider -c examples/webapp/pyproject.toml examples/webapp/tests
        # The Django example (examples/django): Django from the `django` group, gunicorn from `example`.
        "$env/bin/ty" check --python "$env" examples/django
        "$env/bin/pytest" -q -p no:cacheprovider -c examples/django/pyproject.toml examples/django/tests
    fi
done

# The example apps, Django's suite harness, the tests and the benchmarks stay out of what we ship:
# maturin builds the wheel from python/ only, and this checks the source distribution too. Top-level
# directories only (the tarball's entries start with its own folder), so a crate's tests/ is fine.
step 'sdist leaves out examples/, django_suite/, tests/ and bench/'
sdist_dir="$(mktemp -d)"
uv build --quiet --sdist --out-dir "$sdist_dir"  # through the build backend, as build_sdist.sh; errors still show
# Listed into a variable first, so a missing tarball or a failed tar stops the script under set -e.
sdist_listing="$(tar tzf "$sdist_dir"/*.tar.gz)"
rm -rf "$sdist_dir"
if leaked="$(grep -E '^[^/]+/(examples|django_suite|tests|bench)/' <<<"$sdist_listing")"; then
    echo "these ended up in the sdist:" >&2
    echo "$leaked" >&2
    exit 1
fi

# The memory-instrumented build: SQLite's memory statistics on (they cost a process-wide mutex per
# allocation, so the shipped build turns them off). Free-threaded, since that's where memory grows
# with the thread count. Not editable, so its extension doesn't overwrite the 3.14t one in python/;
# its own target dir keeps the two SQLite builds from evicting each other.
step 'memory-instrumented build (3.14t, SQLITE_DEFAULT_MEMSTATUS=1)'
LIBSQLITE3_FLAGS="$(memstatus_flags)" CARGO_TARGET_DIR="$PWD/target/memstatus" \
    DCO_EDITABLE=0 dco_env .venv-mem 3.14t
DCO_REQUIRE_MEMSTATUS=1 .venv-mem/bin/pytest -q -p no:cacheprovider tests/unit/test_memory.py
# Memory numbers only; its throughput column is informational (take performance from bench.gate).
.venv-mem/bin/python -m bench.memory --threads 1,8,32 --seconds 1

# Line coverage on 3.14 and 3.14t (scripts/coverage.sh: about 10 minutes, needs cargo-llvm-cov). The
# floor sits a little under where coverage is (96.3% Rust and 98% Python lines, 2026-11-08), so a
# change that drops it shows up without every small dip failing the run.
if (( COVERAGE )); then
    step 'line coverage, 3.14 (floor 95%)'
    scripts/coverage.sh --fail-under 95
    step 'line coverage, 3.14t (floor 95%)'
    scripts/coverage.sh --ft --fail-under 95
fi

step 'all checks passed'
