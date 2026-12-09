#!/bin/bash

# Combines the blobs that `REPORT_NAME` runs left in qa/tests/reports/blob into
# the default report files, reports/junit/test-results.xml and
# reports/json/test-results.json. Usually run through
# `bun run test:merge-reports`, but works from any directory.
#
# Usage: merge-test-reports.sh [<expected report name>...]
#
# Each argument names a run that should have left a blob. A missing one is
# reported as a warning, since the merged report then covers fewer runs than it
# appears to; the merge still goes ahead with the blobs that exist.
#
# The blobs are deleted only once both merged files are written, so a merge
# that failed can be run again. The exit code is Vitest's: non-zero when a
# merged run has a failure, and also when the merge wrote no report.

set -uo pipefail

cd "$(dirname "$0")/../tests" || exit 1

blob_dir=reports/blob
junit=reports/junit/test-results.xml
json=reports/json/test-results.json
# The pinned Vitest, never one fetched from the registry: blobs are only
# readable by the version that wrote them.
vitest=node_modules/.bin/vitest

warn() {
    echo "WARNING: $1" >&2
    if [ "${GITHUB_ACTIONS:-}" = "true" ]; then
        echo "::warning title=Test reports incomplete::$1"
    fi
}

if [ ! -x "$vitest" ]; then
    echo "ERROR: $vitest not found; run 'bun install' in qa/tests first." >&2
    exit 1
fi

if ! compgen -G "$blob_dir/*.json" > /dev/null; then
    echo "ERROR: no blobs in $blob_dir; run the suites with REPORT_NAME=<name> first." >&2
    exit 1
fi

missing=()
for name in "$@"; do
    [ -s "$blob_dir/$name.json" ] || missing+=("$name")
done
if [ "${#missing[@]}" -gt 0 ]; then
    warn "no blob for: ${missing[*]}. Those runs were skipped or stopped before writing a report, so the merged report and the API coverage report do not include them."
fi

# Vitest reads every entry of the directory it merges and fails on one that is
# not a blob (a .DS_Store, a subdirectory), so it gets a directory holding the
# blobs and nothing else.
merge_dir=$(mktemp -d) || exit 1
trap 'rm -rf "$merge_dir"' EXIT
cp "$blob_dir"/*.json "$merge_dir"/ || exit 1

# Whatever is there is from an earlier run. Removing it first means a failed
# merge leaves no report rather than one that looks current.
rm -f "$junit" "$json"

# REPORT_NAME is cleared for the merge: with it set, vitest.config.ts points
# the junit and json reporters at that run's own directory, and the merge would
# overwrite that run's report instead of writing the default files. The paths
# come from the config; Vitest ignores --outputFile for a reporter that the
# config already gives options to.
REPORT_NAME='' "$vitest" run --merge-reports="$merge_dir" --reporter=junit --reporter=json
rc=$?

if [ -s "$junit" ] && [ -s "$json" ]; then
    rm -rf "$blob_dir"
    exit "$rc"
fi

echo "ERROR: the merge wrote no report; $blob_dir is kept so that it can be run again." >&2
[ "$rc" -ne 0 ] || rc=1
exit "$rc"
