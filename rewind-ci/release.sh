#!/bin/bash
# Times a release by the size of the memory on the module of the release and on
# the one of this tree, then runs the module's own suite on this tree's.
set -euo pipefail
out="$RUNNER_TEMP/results"
since=$(date '+%Y-%m-%d %H:%M:%S')

# The test executable of one package's test target.
executable() {
    jq -ser --arg name "$1" '[.[] | select(.target.name == $name and .executable != null) | .executable] | if length == 1 then .[0] else error("ambiguous test executable") end'
}
# The module cargo built for the package's tests, from its build script.
module() {
    jq -ser '[.[] | select(.reason == "build-script-executed" and (.package_id | contains("worker/kernel"))) | .out_dir] | last' | sed 's|$|/module/virtax_host.ko|'
}
load() {
    for _ in $(seq 20); do
        ! grep -q '^virtax_host ' /proc/modules || sudo rmmod virtax_host || { sleep 1; continue; }
        break
    done
    sudo insmod "$1"
    echo "loaded $(sha256sum "$1")"
}
sweep() {
    sudo timeout 600 "$frozen" --ignored --nocapture --exact a_release_is_timed_by_size_and_by_pages_written >"$out/sweep-$1.log" 2>&1 || {
        grep -v '^sweep_ns' "$out/sweep-$1.log" | tail -30
        exit 1
    }
    { echo mib,dirty,round,release_ns; grep '^sweep_ns' "$out/sweep-$1.log" | cut -d' ' -f2- | tr ' ' ','; } >"$out/sweep-$1.csv"
    test "$(wc -l <"$out/sweep-$1.csv")" -eq 1601
}

frozen=$(cargo test --locked -p virtax-vmm --test frozen --no-run --message-format=json-render-diagnostics | executable frozen)
cargo test --locked -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/shipped.json"
VIRTAX_MODULE_TEST_HOOKS=1 CARGO_TARGET_DIR=target/module-hooks cargo test --locked -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/hooks.json"
shipped=$(module <"$RUNNER_TEMP/shipped.json")
hooks=$(module <"$RUNNER_TEMP/hooks.json")
suite=$(executable memory <"$RUNNER_TEMP/hooks.json")
test -f "$shipped" -a -f "$hooks"

sudo systemctl stop 'virtax*'
grep '^virtax_host ' /proc/modules
sweep installed
load "$shipped"
sweep tree
python3 - "$out" <<'PY'
import csv, statistics, sys
def read(which):
    times = {}
    for row in csv.DictReader(open(f"{sys.argv[1]}/sweep-{which}.csv")):
        times.setdefault((int(row["mib"]), int(row["dirty"])), []).append(int(row["release_ns"]))
    return times
before, after = read("installed"), read("tree")
print("table MiB dirty installed_median_us tree_median_us installed_p95_us tree_p95_us")
for key in before:
    p95 = lambda times: sorted(times)[189]
    print("table", *key, *(round(n / 1000, 1) for n in (statistics.median(before[key]), statistics.median(after[key]), p95(before[key]), p95(after[key]))))
PY
sudo timeout 300 "$frozen" --ignored --nocapture --exact release_returns_every_page_to_one_point >"$out/b-tree.log" 2>&1 || { tail -30 "$out/b-tree.log"; exit 1; }
tail -3 "$out/b-tree.log"

load "$hooks"
rc=0
sudo env VIRTAX_TRY_DIR="$RUNNER_TEMP" timeout 900 "$suite" --ignored --nocapture --test-threads 1 >"$out/suite.log" 2>&1 || rc=$?
grep -E '^test result|^    [a-z_]+::|FAILED' "$out/suite.log" || true
sudo journalctl -k --since "$since" --no-pager | grep -iE 'bug:|warn|oops|bad page|call trace|lockdep' | tee "$out/kernel.log" || true
test ! -s "$out/kernel.log"
exit "$rc"
