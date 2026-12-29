#!/bin/bash
# The programs were built with the step MUTANT taken out (mutate.py): the proof
# that belongs to it must fail, and say what it is there to say.
set -euo pipefail
proof=$(python3 rewind-ci/mutate.py --proof "$MUTANT")
words=$(python3 rewind-ci/mutate.py --words "$MUTANT")
if bash "rewind-ci/$proof.sh"; then
    echo "$proof passes without the step $MUTANT"
    exit 1
fi
sleep 1
said=$(grep -a '^FAILED: ' "$RUNNER_TEMP/results/$proof.log" | tail -n 1)
echo "without the step $MUTANT, $proof says: $said"
grep -Eq "^$words" <<<"$said" || { echo "that is not /$words/"; exit 1; }
echo PROVED "mutant $MUTANT"
