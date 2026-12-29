#!/bin/bash
# Runs the tests of the packages named in FILTER that need no machine, as
# "-p virtax-storage"; words after "--" choose among them.
set -euo pipefail
source rewind-ci/tools.sh
out="$RUNNER_TEMP/results"
rc=0
# FILTER is a list of words.
# shellcheck disable=SC2086
cargo test --locked --no-fail-fast ${FILTER:?which packages} >"$out/tests.log" 2>&1 || rc=$?
grep -E '^error|^warning: unused|^test result|FAILED|panicked at' "$out/tests.log" | cut -c1-300 | head -80 || true
exit "$rc"
