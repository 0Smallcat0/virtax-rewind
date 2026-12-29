#!/bin/bash
# Runs the tests of the packages named in FILTER, as "-p virtax-storage"; words
# after "--" choose among them, "--ignored" those that need /dev/kvm. ROUNDS
# times over, each round's failures said.
set -euo pipefail
source rewind-ci/tools.sh
out="$RUNNER_TEMP/results"
# fsck.erofs, which tests of the VMM read an image with.
sudo apt-get install -y -q erofs-utils >"$out/apt.log" 2>&1
# The tests that need /dev/kvm are run as the runner's user too.
[ ! -e /dev/kvm ] || sudo chmod a+rw /dev/kvm
# Some tests ask cargo about the whole workspace without the network.
cargo fetch --locked >"$out/fetch.log" 2>&1
rc=0
for round in $(seq "${ROUNDS:-1}"); do
    log="$out/tests-$round.log"
    # FILTER is a list of words.
    # shellcheck disable=SC2086
    cargo test --locked --no-fail-fast ${FILTER:?which packages} >"$log" 2>&1 || rc=$?
    echo "round $round"
    grep -E '^error|^warning: unused|^test result|FAILED|panicked at' "$log" | cut -c1-300 | head -80 || true
done
exit "$rc"
