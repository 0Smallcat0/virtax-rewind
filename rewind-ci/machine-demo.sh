#!/bin/bash
# Runs demo.sh as somebody outside the server would, and records it as it goes.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
sudo apt-get install -y -q asciinema >"$out/asciinema.log" 2>&1
asciinema --version
export CALL="sudo ip netns exec caller curl" PACE=${PACE:-1}
stty -a >/dev/null 2>&1 || true
# The two lines demo.sh prints under "Before the rewinds:" or "After the rewinds:".
processes() { tr -d '\r' <"$out/demo-$take.txt" | grep -A 2 -x "$1 the rewinds:" | tail -n 2; }
for take in $(seq "${ROUNDS:-1}"); do
    rc=0
    COLUMNS=96 LINES=22 script -qec "stty cols 96 rows 22; CAST='$out/demo-$take.cast' bash rewind-ci/demo.sh" "$out/demo-$take.txt" || rc=$?
    [ -s "$out/demo-$take.cast" ] || { echo "FAILED: take $take ended with $rc and recorded nothing"; exit 1; }
    python3 -I rewind-ci/demo-said.py "$out/demo-$take.cast" | tee "$out/demo-$take.said"
    before=$(processes Before || true) after=$(processes After || true)
    printf '%s\n' "before the rewinds:" "$before" "after the rewinds:" "$after"
    # One line for Postgres and one for the VMM.
    [ "$(grep -c ': pid [0-9]' <<<"$before")" = 2 ] || { echo "FAILED: take $take does not say both processes"; exit 1; }
    [ "$before" = "$after" ] || { echo "FAILED: take $take: another process runs after the rewinds"; exit 1; }
done
echo PROVED machine-demo
