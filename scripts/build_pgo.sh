#!/usr/bin/env bash
# Profile-guided release wheels, into dist/. Usage: scripts/build_pgo.sh [python ...]
#
# For each Python (default: 3.14 3.14t 3.15 3.15t): build instrumented, train on bench.baseline's
# workloads plus bench.pgo_train in a throwaway venv, merge the profiles, rebuild with them, and put
# the wheel in dist/. The GIL and free-threaded builds compile different code, so each gets its own
# profile. Each OS and architecture gets its own work dir under target/pgo/, so the Mac and the
# Linux containers (scripts/build_linux.sh) can share a checkout.
#
# Each wheel is then installed in a fresh venv and smoke-tested (scripts/wheel_smoke.py), and the
# Django backend checked from it. Tool output goes to logs under the work dir, printed whole when a
# step fails, so a build nobody watched can still be read.
#
# This optimizes the Rust code only. The bundled SQLite is C, built by the system compiler, whose
# LLVM and profile format don't match rustc's, so it builds as in a normal release.
set -euo pipefail
cd "$(dirname "$0")/.."

PYTHONS=("$@")
(( ${#PYTHONS[@]} )) || PYTHONS=(3.14 3.14t 3.15 3.15t)

work="$PWD/target/pgo/$(uname -s)-$(uname -m)"
mkdir -p "$work" dist

# Runs a command with its output in a log, and prints the whole log if it fails.
logged() {
    local log=$1; shift
    "$@" >"$log" 2>&1 || {
        local code=$?
        printf '\nfailed (exit %s): %s\n--- %s ---\n' "$code" "$*" "$log" >&2
        cat "$log" >&2
        exit "$code"
    }
}

toolchain=$(rustup show active-toolchain | cut -d' ' -f1)
logged "$work/rustup.log" rustup component add llvm-tools --toolchain "$toolchain"
profdata=$(find "$(rustc --print sysroot)/lib/rustlib" -name llvm-profdata | head -1)
[[ -x "$profdata" ]] || { echo "llvm-profdata not found in $toolchain" >&2; exit 1; }

maturin() { uvx --from 'maturin>=1.15,<2' maturin "$@"; }
smoke="$PWD/scripts/wheel_smoke.py"
built=()  # the wheels this run put in dist/, for the Django check below
step() { printf '\n==> %s\n' "$*"; }

# The inputs that float (maturin's range, the C compiler that builds SQLite and zstd), so a release's
# log says what built it.
step "inputs: $(maturin --version), $(uv --version), $(rustc --version), $("${CC:-cc}" --version | head -1)"
# The macosx_11_0 tag every release has had. maturin and the cc crate default to it on arm64 already;
# this makes it explicit, here rather than in the workflow, so a local build and a GitHub one agree.
if [[ $(uname -s) == Darwin ]]; then export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-11.0}; fi

for python in "${PYTHONS[@]}"; do
    root="$work/$python"
    rm -rf "$root"
    mkdir -p "$root/profiles" "$root/wheel"

    step "$python: instrumented build"
    CARGO_TARGET_DIR="$work/target-generate" RUSTFLAGS="-Cprofile-generate=$root/profiles" \
        logged "$root/instrumented.log" maturin build --release --locked --interpreter "$python" --out "$root/wheel"
    tail -1 "$root/instrumented.log"

    step "$python: training"
    UV_PYTHON_PREFERENCE=only-managed uv venv --quiet --python "$python" "$root/venv"
    uv pip install --quiet --python "$root/venv/bin/python" "$root"/wheel/*.whl 'diskcache==5.6.3' setproctitle pytest
    LLVM_PROFILE_FILE="$root/profiles/train_%m_%p.profraw" "$root/venv/bin/python" -m bench.baseline \
        --backend oxide --quick --out "$root/baseline.json" >/dev/null
    LLVM_PROFILE_FILE="$root/profiles/train_%m_%p.profraw" "$root/venv/bin/python" -m bench.pgo_train
    # Only the training runs. The instrumented build's own build scripts and proc-macros also drop
    # default_*.profraw files here, and they profile the compiler's helpers, not the extension.
    count=$(find "$root/profiles" -name 'train_*.profraw' | wc -l | tr -d ' ')
    (( count > 0 )) || { echo "$python: training wrote no profiles" >&2; exit 1; }
    "$profdata" merge -o "$root/merged.profdata" "$root"/profiles/train_*.profraw
    echo "merged $count profiles"

    step "$python: optimized build"
    CARGO_TARGET_DIR="$work/target-use" RUSTFLAGS="-Cprofile-use=$root/merged.profdata -Cllvm-args=-pgo-warn-missing-function=false" \
        logged "$root/optimized.log" maturin build --release --locked --interpreter "$python" --out "$root/dist"
    tail -1 "$root/optimized.log"
    # Built beside the profiles and copied, so this run knows its own wheels by name. Taking whatever
    # in dist/ was newer than the run's start also took the Windows wheels copied in during a build.
    for wheel in "$root"/dist/*.whl; do
        step "$python: smoke test of $(basename "$wheel") in a fresh venv"
        UV_PYTHON_PREFERENCE=only-managed uv venv --quiet --python "$python" "$root/smoke"
        uv pip install --quiet --python "$root/smoke/bin/python" "$wheel"
        # From a temporary directory, so the repo's python/ package can't shadow the installed wheel.
        (cd "${TMPDIR:-/tmp}" && "$root/smoke/bin/python" -I -W error "$smoke" "$(basename "$wheel")")
        cp "$wheel" dist/
        built+=("dist/$(basename "$wheel")")
        echo "dist/$(basename "$wheel")"
    done
done

# Each new wheel, installed in a clean venv: no Django loaded by `import diskcache_oxide`, and the
# Django backend working through django.core.cache with the `django` extra (plan 31, step 9).
step 'the Django backend from each new wheel'
(( ${#built[@]} )) || { echo 'no new wheels in dist/' >&2; exit 1; }
scripts/wheel_django_check.sh "${built[@]}"

step 'dist/'
command ls -la dist/*.whl
