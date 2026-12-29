#!/bin/bash
# The tests FILTER chooses, on v0.1.25 (this checkout) and on the branch across,
# one after the other on one runner, ROUNDS times: how often each fails.
set -euo pipefail
source rewind-ci/tools.sh
out="$RUNNER_TEMP/results"
git fetch -q --depth 1 origin across
git worktree add -q ../ours FETCH_HEAD
cargo fetch --locked >"$out/fetch.log" 2>&1
build() { cargo test --locked -p virtax-storage --test engine --no-run --message-format=json 2>"$out/build-$1.log" | jq -r 'select(.executable != null and .target.name == "engine") | .executable' | tail -1; }
before=$(build before)
ours=$(cd ../ours && build ours)
here=$PWD
for round in $(seq "${ROUNDS:-1}"); do
    for which in before ours; do
        if [ $which = before ]; then bin=$before; dir=$here/worker/storage; else bin=$ours; dir=$here/../ours/worker/storage; fi
        (cd "$dir" && timeout 300 "$bin" a_freeze_that_cannot_make_its_new_layer an_open_whose_forgetting_is_not_made_safe >"$out/$which-$round.log" 2>&1) || true
    done
done
for which in before ours; do
    for t in a_freeze_that an_open_whose; do
        echo "$which $t failed $(grep -lE "^---- .*$t.* stdout" "$out"/$which-*.log | wc -l) passed $(grep -lE "^test .*$t.* ok$" "$out"/$which-*.log | wc -l)"
    done
done | tee "$out/both.txt"
