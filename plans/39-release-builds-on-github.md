# Plan 39: build and publish releases on GitHub

Status: in progress. Steps 1 to 4 done by 2026-12-20 (see the Log): the build runs on GitHub and a rehearsal reached TestPyPI. Next: step 5 (compare GitHub's wheels with local ones), then step 6 (publishing to PyPI). Reviewed once by the-rust-architect (2026-12-16: approve after changes, all folded in; see the Log). Michael's decisions the same day replaced the approval click with a release branch plus a tag; that part came after the review. Work starts after 0.6.11 ships; the first release through it is the one after that.

## Why

A release today is four builds in two places and an upload by hand: `make wheels` on the Mac (macOS, then two Linux architectures in Docker, x86_64 under Rosetta), `build_pgo.ps1` on the Windows machine, the Windows wheels copied over, then 17 files uploaded from Michael's account. Any of those can be forgotten or built from the wrong checkout, and nothing on PyPI says which commit a file came from.

This plan moves that part, and only that part, to GitHub Actions: pushing a commit to the `release` branch builds all 17 files, and pushing the `v*` tag on that commit uploads those same files through PyPI's trusted publishing, with no stored PyPI token.

**What it isn't:** CI. No workflow runs on a push to `main` or any branch but `release`, on a pull request or on a schedule. `scripts/check.sh`, the sanitizers, the soak and `bench.gate` stay where they are, run by hand before the tag. This narrows "no GitHub Actions yet" (plan 3) to releases and leaves "no CI service" (roadmap) true.

## Cost

Nothing. The repo is public, and GitHub's standard runners are "free and unlimited on public repositories"; nothing we read about trusted publishing mentions a charge. If the repo ever went private, the rates are $0.006 a minute for Linux x64, $0.005 for Linux arm64, $0.010 for Windows and $0.062 for macOS, each job rounded up to a minute. At a guessed 30 minutes a platform that is about $2.50 a release, against $12 of included compute a month on the Free plan.

## Decided by Michael (2026-12-16)

1. GitHub Actions for PyPI release builds only, with trusted publishing. Not for regular CI and not for pull requests.
2. **A branch builds, a tag publishes.** Pushing to `release` builds the files, which can then be downloaded and tried. Pushing the `v*` tag on the same commit uploads those exact files, with no rebuild and no approval click: the tag is the approval. A tag whose commit has no finished build on `release` publishes nothing.
3. **The GitHub release stays by hand**, with `gh`, from the workflow's files, so no job gets write access to the repo.
4. **A platform whose GitHub-built wheels are more than 10% slower**, with no fix: decided when it happens, on the numbers (step 5).
5. **The whole plan, step 1 included, waits for 0.6.11.**

The local path stays too: `make wheels` and `build_pgo.ps1` keep working, for test wheels and as the fallback if GitHub is down.

## The workflows

Two files, so the one that can publish contains no build at all.

**`.github/workflows/release-build.yml`**, on a push to `release`:

| Job | Runner | Does | Files |
|---|---|---|---|
| `check` | `ubuntu-24.04` | the commit is on `main` (so a checkout with full history) and the changelog has an entry for `workspace.package.version` | |
| `sdist` | `ubuntu-24.04` | `scripts/build_sdist.sh` | 1 |
| `linux` (x2) | `ubuntu-24.04`, `ubuntu-24.04-arm` | `scripts/build_linux.sh --arch x86_64` or `aarch64`, both native | 8 |
| `macos` | `macos-26` (arm64) | `scripts/build_pgo.sh` | 4 |
| `windows` | `windows-2025` | `scripts/build_pgo.ps1` | 4 |
| `collect` | `ubuntu-24.04` | all artifacts in one directory; compares the names with the exact list of 17 for this version; `twine check --strict` with a pinned `twine`; writes `SHA256SUMS`, prints it in the run's summary, and uploads the files as `release-files` and the sums beside them | |

The builds need `check`, and `collect` needs every build. The build jobs call the existing scripts. The workflow holds no build logic of its own, so a wheel built locally and one built there differ only in the machine.

**`.github/workflows/release-publish.yml`**, on a `v*` tag (to PyPI) or a manual run on the `release` branch (to TestPyPI):

| Job | Runner | Does |
|---|---|---|
| `fetch` | `ubuntu-24.04` | finds the successful `release-build.yml` run for this exact commit, started by a push to `release`, and fails if there is none; downloads its files, checks them against `SHA256SUMS` and the list of 17, and uploads them as this run's own artifact. On a tag it also requires that the tag equals `v` plus the version and that PyPI has no files for the version, on every attempt |
| `testpypi` | `ubuntu-24.04` | manual runs only; environment `testpypi`; uploads `fetch`'s files |
| `pypi` | `ubuntu-24.04` | tag pushes only; environment `pypi`; uploads `fetch`'s files |

Both upload jobs need `fetch`, and a TestPyPI run takes the same path as a real release up to the last job, so a rehearsal tests the part that finds and checks the build.

**Security.** The file that can publish is worth attacking, so:

- Workflow permissions are `contents: read`. `fetch` adds `actions: read`, which downloading from another run needs. Only `testpypi` and `pypi` get `id-token: write`, and neither checks out the repo nor runs any of our code: they download the files and run PyPA's action. Everything that runs third-party code (cargo build scripts, `uvx maturin`, the training run) is in the other workflow, which can't get a PyPI token. This protects the token, not the contents: a compromised build dependency could still alter a wheel, as it could on the Mac.
- With no approval click, the tag is the only gate, so who can push one matters. Repository rulesets let only admins create, move or delete `v*` tags, and only admins push to `release`, with no force pushes and no deletion (deleting `release` and pushing it again is the only other way to get two push builds of one commit, which would make `fetch`'s "newest successful build" ambiguous). The `pypi` environment accepts only `v*` tags.
- Every action is pinned to a full commit SHA with its version in a comment, and is bumped in plan 38's after-release update.
- Checkouts set `persist-credentials: false`.
- No build caches, `setup-uv`'s included. A release build starts clean, and a cache could carry something in from another run.
- Branch and tag names reach shell steps through `env:`, never pasted in with `${{ }}`.

**Settings.** `concurrency` is per ref with `cancel-in-progress: false`, so nothing cancels a half-done upload. Build jobs get a 90-minute timeout (to be tightened after step 4's timings). Artifacts are kept 30 days, so a tag has to follow its build within that, and uploads of artifacts set `overwrite: true`, so a job that fails after its upload can be run again. Attestations stay on, the action's default under trusted publishing: each file gets signed, public proof that this repo's workflow uploaded it. PyPA's action is Docker-based, so it must run on Linux, and it can't run inside a reusable workflow, so the upload jobs stay in this file.

## What a clean runner changes

The scripts have only run on machines set up by hand. Known gaps:

- **uv.** It isn't on the runner images. The `sdist`, `macos`, `windows` and `collect` jobs install it first, at an explicit version, with `astral-sh/setup-uv`. The Linux wheels use the container's copy.
- **Interpreters.** The macOS and Windows jobs run `uv python install 3.14 3.14t 3.15 3.15t` first. `build_pgo.ps1` looks them up with `uv python find --managed-python`, which fails rather than downloading. On macOS, `build_pgo.sh` passes `--interpreter 3.14t` to maturin, which here finds `python3.14t` and the 3.15s in `~/.local/bin`. So uv's directory goes at the front of `PATH`: the macOS image ships a Python 3.15 of its own, and the wheels must be built with uv's.
- **Rust.** The pinned toolchain isn't on the runners. The `sdist`, `macos` and `windows` jobs run `rustup toolchain install` before the scripts (maturin needs cargo for the sdist too), as `build_linux.sh` already does in its container.
- **C compilers.** Rust is pinned, but the bundled SQLite and zstd are C, built by the runner's Xcode and MSVC. Both move when GitHub updates the images, with no commit of ours. Linux doesn't change: the compiler is in the manylinux image either way. Each job prints its compiler version, and step 5 measures the effect.
- **Floating inputs.** The manylinux image is pulled as `latest`, and maturin as `>=1.15,<2`, as today. Print both (the image's digest, maturin's version) in the log, so a release's inputs can be read back.
- **The manylinux container writes `dist/` as root** on a Linux host, which the Mac hides. Uploading only needs to read the files; confirm it.
- **Fewer cores.** PGO training counts what ran, not how long it took, but with 3 or 4 cores the threaded training meets a different amount of contention. Step 5 covers it.
- **SQLite's flags aren't checked on macOS and Linux wheels.** `build_pgo.ps1` smoke-tests each wheel for them; `build_pgo.sh` runs only the Django check, because `check.sh` asserts them on this machine's development build. Once the wheels are built elsewhere that isn't enough (step 1).

## Steps

1. **The build scripts, ready for a machine nobody is watching.** Worth having with or without the rest.
   - **One smoke test for every wheel.** Move `build_pgo.ps1`'s inline smoke test to `scripts/wheel_smoke.py` and run it from both build scripts on each wheel, in a fresh venv, outside the repo, under `-W error` (which catches the extension turning the GIL back on). Beyond what it checks today: `__version__` matches the filename; the GIL is off after the import on `t` builds; the mutexes are `MUTEX_PTHREADS` and `installed` on Unix, `MUTEX_W32` and `native` on Windows; and a compressed value round-trips, whole and streamed, since zstd is C from the runner's compiler too and nothing in the smoke test compresses. On macOS and Linux, `check.sh`'s `nm` check for exported `sqlite3_` and `ZSTD_` symbols runs on each wheel. Prove it can fail: a wheel built with `LIBSQLITE3_FLAGS` overridden must be rejected.
   - **Failures that can be read.** `build_pgo.sh` pipes maturin through `tail -2` and throws away rustup's output, which leaves two lines of a compile error. Write both to a log under its work directory and print all of it on failure.
   - **`--locked`** on maturin in both PGO scripts, so a stale `Cargo.lock` fails the build instead of being resolved again.
   - **Optional:** `*.py text eol=lf` and `*.pyi text eol=lf` in `.gitattributes`. 0.6.10's Windows wheels carry CRLF Python files: harmless, but the same source should give the same files everywhere.
2. **The workflows without PyPI**: all of `release-build.yml`, and `release-publish.yml` with `fetch` and `testpypi` and only the manual trigger. Both land on `main`, since GitHub offers the manual button only for a workflow on the default branch.
3. **Settings (Michael, in the browser).**
   - GitHub: environments `pypi` (no reviewer, deployment limited to `v*` tags) and `testpypi` (limited to `release`), and the two rulesets: on `v*` tags (only admins create, update or delete), and on `release` (only admins push; restrict force pushes and deletions).
   - TestPyPI: a trusted publisher for `mikeckennedy/diskcache-oxide`, workflow `release-publish.yml`, environment `testpypi`. If the project doesn't exist there, it's a pending publisher, added from the account's Publishing page.
   - PyPI: the same, with environment `pypi`, under the project's Publishing page.
4. **Rehearse.** Push `main`'s commit to `release`, let it build, then a manual run sends the files to TestPyPI. Check: the names match 0.6.11's on PyPI, apart from the version if it has been bumped; a wheel installs from TestPyPI on macOS, Windows and both Linux architectures and passes the smoke test; the attestations are there. TestPyPI refuses a filename it already has, so it's one upload per version; later rehearsals only build. Record each job's time in the Log.
5. **Compare the wheels.** `bench.gate` only compares oxide with diskcache, so this takes two venvs, one with the GitHub-built wheel and one with a local build of the same commit, alternating `bench.baseline --backend oxide` runs and comparing medians (plan 38's lesson: separate runs drift by more than 10%). macOS on the Studio and x86_64 Linux on htz, 3.14 and 3.14t each. Linux aarch64 isn't measured: its compiler is in the same container image, so only the PGO profile can differ, and there's no arm64 Linux host to measure on. On Windows, one `bench.gate` run, the gate of record there (plan 25, decision 4). Any row more than 10% slower gets a look before that platform moves. If one platform is worse and can't be fixed, stop and bring Michael the numbers (decision 4). The choices then: ship GitHub's build anyway, or keep building that platform at home, where the expected list drops its four files and they're uploaded by hand with a project-scoped token made for that release, without attestations.
6. **Turn on publishing.** Add the `v*` tag trigger, `fetch`'s tag checks and the `pypi` job. Prove `fetch` refuses a tag that doesn't match the version, a commit with no build on `release`, and a version PyPI already has, by running its script locally against each, not by pushing bad tags.
7. **The first real release**, by the process below. Compare every file's SHA-256 on PyPI with the run's summary. Then Michael revokes the PyPI token used for uploads until now.
8. **Docs.** `CLAUDE.md` (Commands, Workflow's release line), the roadmap's "Checks" and "Release wheels" lines, and the changelog if the attestations are worth a line to users.

Nothing here changes shipped code, so `scripts/release_tier.sh` says none and there's no gate of its own. It needs no release either: the next one uses it.

## A release, once this is done

1. The gate for its tier passes on the final commit, as today, and the commit is on `main`.
2. Push that commit to `release`. The 17 files build.
3. Download `release-files` and try what's worth trying.
4. Push the tag `vX.Y.Z` on the same commit. Those files go to PyPI within minutes, with nothing more to confirm and no filename that can ever be reused, so the tag is the moment of release: it says the gate passed, which the workflow can't know. Michael pushes it, or asks for it by name.
5. `gh run download` the same files and attach them to the GitHub release, as 0.6.10 has.

**When it goes wrong:**

- **A build job fails:** nothing is published and there's no tag yet. "Re-run failed jobs" for a flake; otherwise a fix on `main`, pushed to `release`.
- **The tag was pushed before the build finished:** `fetch` fails and nothing is published. Re-run it when the build is done.
- **The upload stops partway:** "Re-run failed jobs", which reuses the same files. The action's `skip-existing` is on only from the second attempt (`${{ github.run_attempt > 1 }}`), so a retry finishes the set. "Re-run all jobs" is refused by `fetch`, because PyPI already has files for the version: the build could have been run again in between, and the release would mix two builds.
- **A tag that isn't for PyPI** (v0.5.9 was tagged and never published): don't push its commit to `release`, and `fetch` refuses it.
- **GitHub is down, or the workflow is broken and the release can't wait:** `make wheels`, the Windows script, and `uv publish` with a PyPI token made for the occasion and revoked after.
- **A bad release:** yank it on PyPI and fix forward, as today.

## Not in this plan

- Tests, lint or benchmarks on GitHub, for branches or pull requests.
- New platforms (Intel macOS, musllinux, Windows on arm). The runners would make them cheap to build, but each needs a machine to test on.
- Reproducible builds. PGO profiles differ from run to run, so two builds of one commit aren't byte-identical.

## Log

- 2026-12-16, drafted. Prices and runner sizes from GitHub's docs, trusted publishing from PyPI's docs and the publish action's README, all read that day. 0.6.10's 13 Mac and Linux files took about 20 minutes to build on the Studio (from the times in `dist/`), the only timing there is; nothing has run on GitHub yet.
- 2026-12-16, the-rust-architect's review: approve after changes, five must-fixes and twelve should-fixes, all taken (the line endings as optional). Must-fix: uv isn't on the runner images; Windows needs the Pythons installed first too; the PyPI check must run on every attempt, or "Re-run all jobs" after a partial upload could mix two builds in one release; a skipped `check` would skip every build on a manual run; and no step created `collect` or `testpypi` before the rehearsal used them. Should-fix: a wider smoke test, readable build failures, `--locked`, what happens when a platform stays at home, how to compare two oxide wheels, and the retry, TestPyPI and tag details. Nothing has run on GitHub, so job times, the macOS wheel tag and the PGO quality on 3 or 4 cores are still unknown.
- 2026-12-16, Michael's interview: the GitHub release stays by hand; a release branch that builds plus a tag that publishes, instead of an approval click; a slow platform is decided on the numbers; the work waits for 0.6.11. The plan now has two workflows instead of one. The gains: the files tried are the files published, a failed build never leaves a tag behind, and a stray tag publishes nothing. The cost: `fetch` has to find the right build, and nothing stops a mistaken tag on a commit that did build. The architect reviewed the one-workflow version, so it looks at the two files in step 2, before they land.
- 2026-12-19, step 1 built, on `main`, and reviewed by the-rust-architect: ready, no must-fixes. `scripts/wheel_smoke.py` is the one smoke test for every wheel, run by `build_pgo.sh` and `build_pgo.ps1` in a fresh venv under `-I -W error`, with the wheel's file name as its argument. It checks the version and the GIL state against the name (the `t` is read from the ABI tag), the bundled SQLite and `.cargo/config.toml`'s flags, the mutexes (pthreads and installed on Unix, W32 and native on Windows), no exported bundled C symbol (`nm`, macOS and Linux), and round trips through tags, the queue, value files, a `FanoutCache` and compressed values, streamed and through `compress=9`, each shown non-seekable so compression really ran. Rustup's and maturin's output goes to logs under the work dir, printed whole on failure; maturin runs with `--locked`; both scripts copy a wheel into `dist/` only after it passes; `build_pgo.ps1` requires PowerShell 7.2 (older versions turn cargo's redirected stderr into an error under `Stop`); `.gitattributes` checks Python files out with LF. Tested: the smoke test passed on all eight released 0.6.11 macOS and Linux aarch64 wheels from PyPI (Linux inside the manylinux_2_28 image, which has `nm` from gcc-toolset-14), rejected a wheel built with `LIBSQLITE3_FLAGS` overridden, and `build_pgo.sh 3.14t` ran end to end (its test wheel was removed from `dist/`, since it had a released file's name). Not run: `build_pgo.ps1` (needs Windows) and `build_linux.sh` end to end. A Windows checkout made before the `.gitattributes` change keeps CRLF working files until they are checked out again.
- 2026-12-20, step 2 built, on `main`, and reviewed by the-rust-architect: ready, no must-fixes; the five should-fixes and four of the five nits taken. `.github/workflows/release-build.yml` (on a push to `release`: `check`, `sdist`, `linux` on `ubuntu-24.04` and `ubuntu-24.04-arm`, `macos` on `macos-26`, `windows` on `windows-2025`, `collect`) and `.github/workflows/release-publish.yml` (manual runs from `release` only, for now: `fetch` and `testpypi`). Both call scripts only; the shared checks are `scripts/release_files.py`: `version`, `changelog` (a dated entry for the version), `expected` (the 17 names, the same patterns as 0.6.11's files on PyPI), `collect` (exactly those files; writes `SHA256SUMS`) and `verify` (exactly those files, as the sums say), so step 6 can run `fetch`'s checks locally. Tested on 0.6.11's 17 files from PyPI: the `SHA256SUMS` it writes equals PyPI's digests, and a changed file, an extra file, a wrong version and a malformed sums line are each refused. From the review: `fetch` checks the run it found against every filter again (commit, event, branch, conclusion, workflow), in case `gh` ever drops one; the macOS job fails unless `python3.14` to `python3.15t` on `PATH` are uv's, since the training, smoke test and Django check use uv's Pythons whatever maturin found, so a wheel built against the image's Python would pass them all; `MACOSX_DEPLOYMENT_TARGET=11.0` moved from the workflow into `build_pgo.sh`, so a local build and a GitHub one agree; the `release` ruleset also restricts deletions (step 3). Both PGO scripts print their floating inputs (maturin, uv, rustc, the C compiler or Visual Studio). Actions pinned to the commit of each one's latest release that day: checkout v7.0.1, upload-artifact v7.0.2, download-artifact v8.0.2, setup-uv v10.4.2 (uv 0.14.0, no cache), gh-action-pypi-publish v1.14.3; twine 7.0.0 in `collect`. actionlint (with shellcheck), ruff and ty are clean. Not run: anything on GitHub (step 4 is the test) and the `.ps1` edit (no pwsh here). Then, at Michael's request, `build_sdist.sh` and `check.sh` build the sdist with `uv build --sdist` (through `pyproject.toml`'s maturin backend, in an isolated environment) instead of `uvx maturin sdist`; the two give the same file list, `PKG-INFO` and contents. `build_sdist.sh`'s `twine check --strict` is pinned to 7.0.0, as in `collect`, since uv has no metadata check of its own.
- 2026-12-20, step 3 done by Michael: environments `testpypi` (branch `release` only) and `pypi` (tags `v*` only), no reviewers or secrets; rulesets on `refs/heads/release` and `refs/tags/v*`, each restricting creation, updates, deletion and force pushes, with the repository admin role as the only bypass (all read back through the API); the pypi.org trusted publisher for environment `pypi`, early; and a pending publisher on test.pypi.org for environment `testpypi`. The first try at that failed with `invalid-publisher`, since the publisher was only on pypi.org; Michael was locked out of his old TestPyPI account (his 2FA app was discontinued) and made a new one, which is fine there: nothing on TestPyPI belonged to the old account.
- 2026-12-20, step 4, the rehearsal, at `19fc6bb9` (0.6.11), pushed from `main` to a new `release` branch. Build run 50681612961, every job green in 14 minutes: `check` 6 s, `sdist` 24 s, `linux` x86_64 11 min and aarch64 13.5 min, `macos` 12.8 min, `windows` 12.2 min, `collect` 12 s; well inside the 90-minute timeouts. Inputs from the logs: maturin 1.16.0, uv 0.14.0, rustc 1.100.1; Apple clang 21.0.0 (clang-2100.1.1.101, the runner's, against 2100.5.3.3 on the Studio), Visual Studio 18.13.0, GCC 14.2.1 in manylinux_2_28 (`aarch64@sha256:1f465d74…`, `x86_64@sha256:70ef1f19…`); the macOS Pythons were uv's. Every wheel passed `wheel_smoke.py` on its own runner and the Django check. The 17 names equal 0.6.11's on PyPI, the sums verify, each wheel is within 1% of the size of PyPI's (PGO profiles differ by run), and the four macOS wheels pass the smoke test again here. Publish run 50683228370: `fetch` found the build and verified it; `testpypi` failed on the first attempt (the publisher above), and "Re-run failed jobs" uploaded all 17 on the second, reusing `fetch`'s files, so the retry path is tested too. On TestPyPI: the 17 digests equal the build's `SHA256SUMS`, each file has an attestation naming this repository, `release-publish.yml` and environment `testpypi`, and the wheel installed from TestPyPI passes the smoke test on macOS (3.15t) and in manylinux_2_28 on aarch64 and x86_64 (3.14, x86_64 under Rosetta). Not yet: installing from TestPyPI on Windows. 0.6.11's names are now spent on TestPyPI, so later rehearsals only build.
