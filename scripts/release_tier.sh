#!/usr/bin/env bash
# Which release gate a change needs (CLAUDE.md, "Release tiers"), from the files changed since a base.
#
# Usage: scripts/release_tier.sh [base]     base defaults to the newest v* tag; head is HEAD
#
# Prints the tier (none, patch or full) and each file that set it. The tier is a floor, not
# a ceiling: a patch-tier change that touches concurrency in a way this list can't see still gets
# the full gate. A "format?" line means the change may alter what's on disk: if it does, the
# release is a format change (a major bump, the full gate and upgrade notes); if it doesn't, the
# line is advice only.
set -euo pipefail
cd "$(dirname "$0")/.."

base=${1:-$(git tag -l 'v*' --sort=-version:refname | head -1)}
[[ -n "$base" ]] || { echo "no v* tag yet: pass the last release's commit, e.g. scripts/release_tier.sh 8f98065" >&2; exit 2; }
git rev-parse -q --verify "$base^{commit}" >/dev/null || { echo "unknown base: $base" >&2; exit 2; }

core=crates/diskcache-oxide-core/src
# The areas the long soak and the sanitizers exist for: locks, the fork gate, our SQLite mutexes,
# the lock-free stack, connections, the WAL, value files, the row writer, eviction and maintenance, and
# background maintenance's thread (plan 28).
full_re="^($core/(gate|genlock|sync|model|stack|sqlite_mutex|sqlite|lockwait|poison|pool|store|open|wal|spill|rows|ops|maintenance|background)(\.rs|/)|crates/diskcache-oxide-core/tests/|\.cargo/config\.toml$|rust-toolchain\.toml$)"
# What's written to disk: the schema, key encoding, the fanout root, the value codecs.
format_re="^($core/(schema|key|fanout)\.rs$|crates/diskcache-oxide-py/src/codec/)"
# Shipped code that isn't in either list above.
code_re="^(crates/|python/diskcache_oxide/.*\.py$|Cargo\.toml$|pyproject\.toml$)"

tier=none
rank() { case $1 in none) echo 0;; patch) echo 1;; full) echo 2;; esac; }
raise() { (( $(rank "$1") > $(rank "$tier") )) && tier=$1 || true; }

# A release's own version bump in Cargo.toml isn't a change to what it ships.
only_version_changed() {
    diff -q <(git show "$base:Cargo.toml" | grep -v '^version = ') <(git show HEAD:Cargo.toml | grep -v '^version = ') >/dev/null
}

lines=()
while IFS= read -r f; do
    if [[ $f =~ $full_re ]]; then raise full; lines+=("full     $f")
    elif [[ $f =~ $format_re ]]; then raise patch; lines+=("format?  $f")
    elif [[ $f == Cargo.toml ]] && only_version_changed; then :
    elif [[ $f =~ $code_re ]]; then raise patch; lines+=("patch    $f")
    fi
done < <(git diff --name-only "$base" HEAD)

# Cargo.lock ships too: it picks the C libraries and crates the wheel is built from, so a plain `cargo update` counts.
# Compares the crates' name and version pairs, so a moved or reordered entry is no change. The workspace's own
# crates have no `source` line and are left out: their version changes with every release.
full_crates="^(rusqlite|libsqlite3-sys|pyo3[a-z0-9-]*|zstd|zstd-safe|zstd-sys|libc|cc)$"
# Crates whose output is on disk: the shard hash and the JSON and msgpack codecs.
format_crates="^(xxhash-rust|base64|rmp|serde_json)$"
locked_crates() {
    git show "$1:Cargo.lock" | awk -F'"' '/^name = /{n=$2} /^version = /{v=$2} /^source = /{print n, v}' | LC_ALL=C sort
}
while read -r name versions; do
    if [[ $name =~ $full_crates ]]; then raise full; lines+=("full     Cargo.lock: $name $versions")
    elif [[ $name =~ $format_crates ]]; then raise patch; lines+=("format?  Cargo.lock: $name $versions")
    else raise patch; lines+=("patch    Cargo.lock: $name $versions")
    fi
done < <(LC_ALL=C comm -3 <(locked_crates "$base") <(locked_crates HEAD) | awk '
    # comm -3 indents the lines only HEAD has with a tab.
    { new = /^\t/; sub(/^\t/, ""); if (!($1 in seen)) { seen[$1]; order[++n] = $1 }
      if (new) to[$1] = to[$1] " +" $2; else from[$1] = from[$1] " -" $2 }
    END { for (i = 1; i <= n; i++) print order[i] from[order[i]] to[order[i]] }')

echo "changes since $base ($(git rev-parse --short "$base")..$(git rev-parse --short HEAD))"
((${#lines[@]})) && printf '  %s\n' "${lines[@]}"
echo "tier: $tier"
case $tier in
    none)   echo "  no release needed for these changes" ;;
    patch)  echo "  gate: scripts/check.sh, scripts/sanitize.sh --quick, a 2-hour soak; then the 24-hour soak on the released commit" ;;
    full)   echo "  gate: scripts/sanitize.sh (every lane), a 24-hour soak on the final commit, before the release" ;;
esac
