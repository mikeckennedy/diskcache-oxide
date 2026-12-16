# Plan 38: bring the dependencies and toolchain up to date

Status: draft (2026-12-16), after 0.6.10 is released. Reviewed once by the-rust-architect (2026-12-16: ready with changes, all folded in; see the Log). Michael answered its open questions the same day, and decided the `base64` SIMD question after a measurement (see Decided by Michael).

## Why

Nothing in the project updates dependencies on a schedule. Each bump so far happened inside the plan that needed it (`serde_json` to 1.0.157 for three advisories, `zstd` when plan 36 added it), and `cargo deny check` in `check.sh` is the only automatic signal, which fires on an advisory, a license or an unmaintained crate, never on a crate that is merely behind. After 0.6.10 the tree is three releases behind on `rusqlite`, two on `getrandom`, one on `base64`, and one minor release behind on Rust itself. Each jump gets riskier the longer it waits, and the full gate costs the same for one bump as for all of them, so this plan does them together, once, and leaves a process that runs after every release.

Michael's decision (2026-12-16): not in 0.6.10, since it would restart that release's gate; do it right after.

## Decided by Michael (2026-12-16)

1. **Cadence: after every release.** A branch from `main` right after each release, so the bumps ride the next release's gate instead of restarting one, and every jump stays small.
2. **Benchmark drift: look at anything over 10%.** A release ships if every `bench.gate` row passes its target, but a row more than 10% slower than the previous release's numbers on the same machine gets a look and a line in the plan's Log before release.
3. **Scope: Rust and Python both.** The Python tooling in `uv.lock` (pytest, ruff, ty, Great Docs, Django for the backend's tests) is refreshed in the same plan.

4. **`base64`'s SIMD engines: off.** `base64 = { version = "0.23.1", default-features = false, features = ["std"] }`, and the codec keeps `general_purpose::STANDARD`. Nothing changes at runtime, and no third-party `unsafe` SIMD code goes into the wheel. Measurement (a) showed the `Simd` engine about 2x faster from 1 KiB up, but that saves about 0.1 ms at 1 MiB, only for JSON caches with `bytes` nested in a structure, so it isn't worth a codec change (see the Log). Measurement (b) and the x86-64 run are no longer needed.

## Where things stand (2026-12-16, from `cargo update --dry-run --verbose`, `cargo search` and `rustup check`)

| Crate | Locked | Newest | Kind of jump | Used in |
|---|---|---|---|---|
| `rusqlite` (`bundled` only) | 0.41.0 | 0.44.0 | breaking (0.x minor) | the core, everywhere; full tier |
| `libsqlite3-sys` | 0.39.1 | follows `rusqlite` | a new SQLite (3.54.1 today) | SQLite itself, our mutex methods, `.cargo/config.toml`'s flags |
| `getrandom` | 0.2.17 | 0.4.4 | breaking (`getrandom::getrandom` became `getrandom::fill` in 0.3) | value-file names (`spill.rs:1051`), two tests (`compress.rs:588`, `tests/compressed.rs:85`) |
| `base64` | 0.22.1 | 0.23.1 | breaking (0.x minor) | the JSON codec's `bytes` encoding (`codec/json.rs:8-9, 239, 492`), on-disk bytes |
| `arc-swap` | 1.9.3 | 1.9.5 | compatible | the type registry snapshot |
| `serde` | 1.0.229 | 1.0.230 | compatible | |
| `xxhash-rust` | 0.8.19 | 0.8.21 | compatible | the fan-out shard hash, which is on-disk format |
| `shuttle` | 0.9.9 | 0.9.12 | compatible | model checking only |
| `pyo3`, `pyo3-build-config` | 0.30.1 | 0.30.1 | current | |
| `zstd` | 0.14.5 | 0.14.5 | current (bundles zstd 1.6.0) | compressed value files |
| `serde_json`, `rmp`, `thiserror`, `winapi-util`, `libc` | | current | `libc` 1.0 is still an alpha: stay on 0.2 | |
| Rust toolchain | 1.99.1 | 1.100.1 | `rust-toolchain.toml`, `rust-version`, the Linux dev image | full tier |

`cargo update` alone also moves about 20 transitive crates (`cc`, `syn`, `hashbrown`, `smallvec`, `zerocopy`, `tracing` and others) and adds `windows-sys` 0.61. The lockfile will keep `getrandom` 0.2.17 beside 0.4 (`shuttle` pulls `rand` 0.8, under `cfg(shuttle)` only); 0.4.4 is already there through `cc` and `jobserver`.

On the Python side, `uv.lock` pins the dev, docs, django and community groups. Two pins are deliberate and stay exactly as they are: `diskcache==5.6.3` (the oracle) and `diskcache-community==5.8.1` (the second witness).

## A gap to close first

`scripts/release_tier.sh` treats `Cargo.toml` as shipped code but not `Cargo.lock` (`release_tier.sh:40-44` only looks for `rusqlite`, `libsqlite3-sys` and PyO3). A lockfile-only change is otherwise tier "none", so a plain `cargo update` that moves `zstd` and the C library it builds, `libc` or `cc` would be reported as needing no release. The fix compares crate name and version pairs between `git show $base:Cargo.lock` and `HEAD`'s, rather than extending the `-U2 | grep -B2` trick:

- **full**: `rusqlite`, `libsqlite3-sys`, `pyo3*` (as today), plus `zstd`, `zstd-safe`, `zstd-sys` (C code over value files, and `spill` is full tier), `libc` (`sqlite_mutex`'s pthreads) and `cc` (it compiles SQLite and zstd);
- **format?**: `xxhash-rust`, `base64`, `rmp`, `serde_json`, printed as a line to check, as the script does for codec files;
- **patch**: any other third-party crate that changed;
- **ignored**: the two workspace crates' own version lines.

## Steps

Each step ends with `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo deny check`, and the suite green on 3.14 and 3.14t against oxide. One branch, `plan-38-dependencies`, from `main` after the 0.6.10 release commit, with one commit per step. The branch and its mid-phase commits need Michael's go before work starts (`CLAUDE.md`).

1. **`release_tier.sh` counts the lockfile**, as above. Tested with three scratch commits on top of the release: one that bumps only `workspace.package.version` (still tier none: the version lines are ignored); one that runs `cargo update -p arc-swap` (patch, was none); and one that moves `rusqlite` (still full). The `v0.6.10` tag doesn't exist until the release, so this step starts after it.
2. **The toolchain first.** To the latest stable Rust when the step starts (1.100.1 as of 2026-12-16; if a newer stable is out by then, take that one instead): `rust-toolchain.toml` to 1.100.1, `rust-version` to 1.100, and `docker/linux-dev.Dockerfile:8`'s `ARG RUST_TOOLCHAIN` (it doesn't read the toml). Fix new clippy lints (pedantic is on); 1.100 stabilizes the never type, which can change inference in edge cases. 1.100 also maps `ENOTSUP` to `ErrorKind::Unsupported`: `os_error.rs:17-18` says std reports it as uncategorized, which becomes untrue. The check below it tests the kind and the raw code both, so it stays correct; reword the comment, and keep the raw-code check while `rust-version` could still be older. Miri's pinned `nightly-2026-11-04` is rustc 1.101.0-nightly, so it already satisfies `rust-version = 1.100` and stays. Done first so a crate that needs 1.100 isn't blocked, and so clippy fallout and benchmark movement can be told apart from the crates'. Run `bench.gate` on 3.14 and 3.14t here as the baseline for the SQLite step.
3. **Compatible updates.** `cargo update`, nothing else: the lockfile moves, no source changes. The `xxhash-rust` golden vectors must pass unchanged (they pin the shard hash, which decides where a key lives). `scripts/model-check.sh`, since `shuttle` moves.
4. **`getrandom` 0.4.** Three call sites become `getrandom::fill`. Keep the `std` feature if it still exists, since `spill.rs:1052` converts the error with `io::Error::from(e)`. Read 0.3's and 0.4's changelogs for the backends and reword the `spill.rs:1047-1049` doc comment to match: the review recalls (unverified) that Windows moved to `ProcessPrng` and that Linux falls back to `/dev/urandom` on `ENOSYS` unless a `getrandom_backend` cfg is set. Value-file names stay 128 random bits as 32 hex characters.
5. **`base64` 0.23, behind a real guard.** First, in its own commit before the bump, a golden test in `tests/unit/test_codec.py` that pins the encoding of all 256 byte values and of lengths 0 to 3 (both padding lengths, `+` and `/`), and the malformed inputs the decoder rejects; today only `b'\x00'` → `AA==` (`test_codec.py:416`) and one rejection (`:532`) are pinned. Then the bump. The golden must pass unchanged; any change in the encoded output is a stop (Format tier), not a fix-up. 0.23 adds SIMD engines with `unsafe` code behind a default-on `simd-unsafe` feature; they're turned off (decision 4): `default-features = false, features = ["std"]` in `[workspace.dependencies]`, and the codec stays on `general_purpose::STANDARD`, which is the scalar engine whatever the feature says. Check with `cargo tree -e features -i base64` that no other crate turns `simd-unsafe` back on.
6. **`rusqlite` 0.44 and the SQLite it bundles.** Read the three releases' changelogs (0.42, 0.43, 0.44) and the SQLite release notes from 3.54.1 to the new version before writing code. What we use, each to check:
   - 0.44 refactors the `ToSql` trait (rusqlite #1896), and we implement it three times: `Key` (`key.rs:427`), `Stored` (`rows.rs:39`) and `TextBytes` (`check.rs:481`). The rework must bind the same SQLite types as today (a key's type and bytes are on-disk format, and `Stored` is how every value row is written), so the key-encoding and row golden tests must pass unchanged. 0.43 also rejects SQL that is empty or only comments, and 0.44 rejects an extended error code of zero (only our tests build errors by hand, `error.rs:286`);
   - `set_db_config` (`open.rs:257`; `pool.rs:158, 209`, where the result is discarded, so a change in behavior would be silent: check its result there in a test);
   - `StatementStatus::VmStep` (`maintenance.rs:1008`, `rows.rs:797`, `queue.rs:567`), `busy_handler` (`lockwait.rs:44`), the `ErrorCode` variants we match (`error.rs:207-215`), `ffi::Error::new`, `ffi::SQLITE_VERSION` as a `CStr` (`sqlite.rs:70`), `set_prepared_statement_cache_capacity`;
   - `Connection::open_with_flags_and_vfs(.., c"win32-longpath")` (`sqlite.rs:28`), which compiles only on Windows;
   - plan 12's premise (`plans/12-performance-work.md:160`) that rusqlite makes no SQLite init or config call before ours, which our mutex methods (`sqlite_mutex`) depend on; `sqlite_mutex.rs:146` already fails the build if the static mutex ids move;
   - `.cargo/config.toml`'s flags (`-USQLITE_ENABLE_STAT4`, `-DSQLITE_DEFAULT_MEMSTATUS=0`) still apply, and `check.sh`'s smoke test still asserts them and `BUNDLED_SQLITE_VERSION`;
   - the grep test that bans direct opens and raw C API calls still passes; if `rusqlite` added a new way to open, ban it too;
   - the WAL behavior plan 33 measured and the checkpoint behavior the maintenance thread relies on: the turn tests and `bench.wal_burst`.
   Then `bench.gate` on 3.14 and 3.14t against step 2's baseline and against 0.6.10's numbers, under decision 2.
7. **Windows.** Windows wheels ship (`make wheels-windows`) and 36 `cfg(windows)` sites, `sqlite.rs:28` and `winapi-util` compile only there, so a signature change is invisible on the Mac. On the plan 25 machine: install 1.100.1 (it has 1.99.1 and `llvm-tools` installed by hand), build, and run the unit and oxide conformance suites. Repeat after any later step that changes Rust code.
8. **The Python tooling.** `uv lock --upgrade` with `diskcache` and `diskcache-community` held at their pins (check the lock diff: neither may move), then refresh every environment with `dco_env` (never `uv sync`). Fix what a new ruff or ty reports. A newer Django runs `tests/unit/test_django.py` and `scripts/django-suite.sh`; the `django>=5.2` range users see doesn't change unless that suite says it must. The docs group's Great Docs moves to the latest, which matches the machine-wide `uv tool` one.
9. **Docs and changelog.** Every place that names a version: `_core.pyi:107` (the `sqlite_version()` example), `sqlite_mutex.rs:143` (static mutex ids "in 3.54"), `docs-source/user_guide/building-from-source.qmd:16, 222` (the Rust version), and any page `make docs` reports. The skill names no version. A Changed entry naming the new SQLite, `rusqlite` and Rust versions. `make docs`, and commit the regenerated `site/`.
10. **Gate.** `scripts/release_tier.sh` must report full. So: `scripts/check.sh` on all four Pythons; `scripts/linux-check.sh`; `scripts/mixed-version.sh` against a 0.6.10 wheel, since a rolling deploy puts 0.6.10's SQLite 3.54.1 and the new one on the same WAL and `-shm` at once and the soak only ever runs one version; Windows from step 7; every sanitizer lane; `bench.gate` under decision 2; then the 24-hour soak in the release shape on the final commit. Release as 0.6.11: no new feature and no behavior change, so only the last number goes up. Check the manylinux tag on the new Linux wheels, since a new `cc` or toolchain can change what they link.

## Not in this plan

- `libc` 1.0: still an alpha.
- New features the new versions offer (a newer SQLite's pragmas, say). One worth having gets its own plan.
- A zstd bump: it's current. But the process below asks new zstd versions to read old frames, and no committed fixture of an old frame exists today (`compress.rs`, `tests/compressed.rs`). Adding one is the first thing the next zstd bump does.

## The process this leaves behind

Written here, and linked from `CLAUDE.md`'s Workflow section once this plan is done. It runs after every release (decision 1):

1. A branch from `main` right after a release, so the bumps get the next release's gate rather than restarting one.
2. `cargo update --dry-run --verbose` lists compatible updates and the `(available: ...)` breaking ones; `cargo search <crate>` confirms the newest; `rustup check` for the toolchain; `uv lock --upgrade --dry-run` for the Python side, with the oracle and witness pins held.
3. The toolchain first, always to the latest stable Rust (`CLAUDE.md`: the toolchain tracks the latest stable, and `rust-version` moves with it), then compatible updates in one commit, then each breaking update in its own commit with its changelog read first.
4. `scripts/release_tier.sh` picks the gate; a new SQLite, `rusqlite`, PyO3, zstd, `libc`, `cc` or toolchain is always full, and a full gate includes Windows and `mixed-version.sh`.
5. Format-sensitive crates get their golden tests checked explicitly: `xxhash-rust` (shard hash), `base64`, `rmp` and `serde_json` (codec bytes), and `zstd` (new versions must read an old frame from a committed fixture; the bytes they write may differ, which is fine while older releases can read them).
6. `bench.gate` against the previous release on the same machine; any row more than 10% slower gets a look and a Log line (decision 2).

## Log

- 2026-12-16, drafted from `cargo update --dry-run --verbose`, `cargo search` and `rustup check` on `plan-37-file-io` at `83353de5`.
- 2026-12-16, Michael's answers: after every release, a look at any benchmark row more than 10% slower, and the Python tooling in scope too.
- 2026-12-16, the-rust-architect's review (on Fable): ready with changes, four must-fixes and eight should-fixes, all taken. Must-fix: (1) Windows is a shipped platform, with code that compiles only there (`sqlite.rs:28`), so it gets its own step and is in the gate; (2) the base64 guard was one pinned byte, so a 256-value golden lands before the bump; (3) the gate had no mixed-version run, which a rolling deploy across two SQLite versions needs; (4) step 1's test was vacuous (no lockfile diff against a fresh tag) and its tiers too low, so it now has three scratch-commit cases and puts `zstd*`, `libc` and `cc` in full and the codec and hash crates in `format?`. Should-fix: `getrandom` has three call sites and needs `std` for the error conversion, with the backend claims to verify; step 6 now lists what we actually use from `rusqlite` and drops hooks and backup, which we don't; the toolchain moves first; the version strings the draft missed (the Linux dev image, the build-from-source page, `_core.pyi:107`, `sqlite_mutex.rs:143`); Miri's nightly already satisfies 1.100; `model-check.sh` after `shuttle` moves and `cargo deny` after each bump; no committed old zstd frame exists, so the process now asks for one; and the manylinux tag is rechecked on the new wheels.
- 2026-12-16, from the four projects' release notes: rusqlite 0.44's `ToSql` refactor touches our three implementations (step 6); base64 0.23's default-on SIMD engines are an open question (step 5); Rust 1.100's `ENOTSUP` mapping makes `os_error.rs`'s comment untrue (step 2). SQLite 3.55.0 brings a faster and stricter `integrity_check` (which `check()` runs), faster `LIKE`/`GLOB` and materialized CTEs, a CTE limit, DDL blocked during a write on the same connection, and a 64 GiB default mmap ceiling, which doesn't affect us since we never set `mmap_size`.
- 2026-12-16, step 5's measurement (a), on the Mac Studio (Apple M5 Max, arm64, so NEON), AC power, the wheel build finished, not niced: a standalone crate on base64 =0.23.1 (`std` plus `simd-unsafe`, release, fat LTO) times `encode` to a `String` and `decode` to a `Vec`, as the codec calls them, on `general_purpose::STANDARD` against `Simd::standard(PAD)`, the median of nine rounds of about 150 ms, run twice (within 3%). The two engines agree byte for byte both ways at every size. Scalar to SIMD, ns per call: 32 B encode 24.1 to 23.8 (1.0x), decode 23.1 to 22.3 (1.0x); 1 KiB encode 236 to 109 (2.2x), decode 230 to 137 (1.7x); 64 KiB encode 15,161 to 7,247 (2.1x), decode 14,928 to 8,741 (1.7x); 1 MiB encode 229,381 to 101,186 (2.3x), decode 226,307 to 133,655 (1.7x). The scalar engine runs at about 4.4 GB/s from 1 KiB up. Also found reading 0.23's source: the feature never changes `general_purpose::STANDARD`, so it speeds up nothing unless the codec switches engine. Still to run: (a) on an x86-64 host (AVX2), and (b).
- 2026-12-16, Michael's decision on `base64`'s SIMD engines: off (decision 4). Measurement (b) and the x86-64 run of (a) are dropped.
