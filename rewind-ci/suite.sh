#!/bin/bash
# The module's own suite on the module of v0.1.25 and on this tree's, one after
# the other on one runner. What counts is a test that fails here and
# passes there. FILTER runs a part of it, ROUNDS times.
set -euo pipefail
out="$RUNNER_TEMP/results"
since=$(date '+%Y-%m-%d %H:%M:%S')
source=worker/kernel/zig/release.zig
export VIRTAX_MODULE_TEST_HOOKS=1 CARGO_TARGET_DIR=target/module-hooks

build() {
    cargo test --locked -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/build.json"
    cp "$(jq -ser '[.[] | select(.reason == "build-script-executed" and (.package_id | contains("worker/kernel"))) | .out_dir] | last' "$RUNNER_TEMP/build.json")/module/virtax_host.ko" "$RUNNER_TEMP/$1.ko"
}
cp rewind-ci/release-v0.1.25.zig "$source"
build upstream
git restore -- "$source"
build tree
! cmp -s "$RUNNER_TEMP/upstream.ko" "$RUNNER_TEMP/tree.ko"
suite=$(jq -ser '[.[] | select(.target.name == "memory" and .executable != null) | .executable] | last' "$RUNNER_TEMP/build.json")

sudo systemctl stop 'virtax*'
# Some tests map the module's memory executable, which a runner's /dev forbids.
sudo mount -o remount,exec /dev
for round in $(seq "${ROUNDS:-1}"); do
    for which in upstream tree; do
        sudo rmmod virtax_host
        sudo insmod "$RUNNER_TEMP/$which.ko"
        log="$out/suite-$which-$round.log"
        # shellcheck disable=SC2086 # FILTER is words
        sudo env VIRTAX_TRY_DIR="$RUNNER_TEMP" timeout 1000 "$suite" --ignored --nocapture --test-threads 1 ${FILTER:-} >"$log" 2>&1 || true
        grep '^test result' "$log"
        sed -n '/^failures:$/,$p' "$log" | grep -E '^    [a-z_]+::' | sort -u >"$out/failed-$which-$round.txt" || true
    done
done
cat "$out"/failed-upstream-*.txt | sort -u >"$out/failed-upstream.txt"
cat "$out"/failed-tree-*.txt | sort -u >"$out/failed-tree.txt"
echo "only on this tree:"
comm -13 "$out/failed-upstream.txt" "$out/failed-tree.txt" | tee "$out/only-tree.txt"
sudo journalctl -k --since "$since" --no-pager | grep -iE 'bug:|warn|oops|bad page|call trace|lockdep' | tee "$out/kernel.log" || true
test ! -s "$out/only-tree.txt" -a ! -s "$out/kernel.log"
