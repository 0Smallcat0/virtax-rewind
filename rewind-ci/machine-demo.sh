#!/bin/bash
# Runs demo.sh as somebody outside the server would, and records it as it goes.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
sudo apt-get install -y -q asciinema >"$out/asciinema.log" 2>&1
asciinema --version
export CALL="sudo ip netns exec caller curl" PACE=${PACE:-0.6}
stty -a >/dev/null 2>&1 || true
for take in $(seq "${ROUNDS:-1}"); do
    rc=0
    COLUMNS=110 LINES=40 script -qec "stty cols 110 rows 40; asciinema rec --overwrite -c 'bash rewind-ci/demo.sh' '$out/demo-$take.cast'" "$out/demo-$take.txt" || rc=$?
    grep -aq "the command to the shop's right answer" "$out/demo-$take.txt" && grep -aq '1001 orders' "$out/demo-$take.txt" || { echo "FAILED: take $take ended with $rc"; exit 1; }
done
echo PROVED machine-demo
