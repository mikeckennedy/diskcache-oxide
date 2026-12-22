#!/usr/bin/env bash
# Prints the id of the release-build run whose files a release of COMMIT publishes, or fails
# (plans/39-release-builds-on-github.md). Run by release-publish.yml's fetch job, and by hand to see
# what a tag on COMMIT would publish.
#
#   scripts/release_find_build.sh COMMIT [OWNER/REPO]     # default repo: $GITHUB_REPOSITORY, else this checkout's
#
# The run must be release-build.yml, started by a push to the `release` branch, on exactly COMMIT, and
# successful; the newest such run wins. Needs gh, authenticated (GH_TOKEN in the workflow), and jq.
set -euo pipefail

# An annotation on the run page under GitHub Actions, a plain line elsewhere.
fail() {
    local code=$1; shift
    if [[ -n ${GITHUB_ACTIONS:-} ]]; then echo "::error::release_find_build: $*" >&2; else echo "release_find_build: $*" >&2; fi
    exit "$code"
}

sha=${1:?usage: release_find_build.sh COMMIT [OWNER/REPO]}
repo=${2:-${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}}
[[ $sha =~ ^[0-9a-f]{40}$ ]] || fail 2 "want a full 40-character commit SHA, not '$sha'"

found=$(gh run list --repo "$repo" --workflow release-build.yml --branch release --event push --commit "$sha" \
          --status success --limit 1 --json databaseId,headSha,event,headBranch,conclusion,workflowName \
          --jq '.[0] // empty')
[[ -n "$found" ]] ||
    fail 1 "no successful release-build run for $sha on release in $repo; push the commit to release and let it finish"
# The filters again, on the run itself, in case a gh release ever drops or changes one.
want="$sha push release success release-build"
got=$(jq -r '[.headSha, .event, .headBranch, .conclusion, .workflowName] | join(" ")' <<<"$found")
[[ "$got" == "$want" ]] || fail 1 "the run found is \"$got\", wanted \"$want\""
jq -r .databaseId <<<"$found"
