#!/bin/bash
# How often a second a Linux guest is back at its point: put back in place, and
# started from the point as v0.1.25 does, by turns in one process on one runner.
# The vmm is built optimized here, both sides alike.
set -euo pipefail
export CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_TARGET_DIR=target/rate
out="$RUNNER_TEMP/results"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
source rewind-ci/guest.sh
ours
rig=$(vmm_tests)
sudo env VIRTAX_TRY_CPUS="${CPUS:-1}" VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
    VIRTAX_TRY_WORK="$guest/work.ext4" VIRTAX_TRY_ROUNDS=300 \
    timeout 900 "$rig" --ignored --nocapture --exact vm::rewind::linux_tests::rewinds_against_starts >"$out/rate.log" 2>&1 ||
    { grep -v '^rate_ns ' "$out/rate.log" | tail -40 | cut -c1-600; exit 1; }
{
    echo side,pages,part,back,wrote,read,pause,memory,devices,processors,resume,end,written,copied
    grep '^rate_ns ' "$out/rate.log" | cut -d' ' -f2- | tr ' ' ','
} >"$out/rate.csv"
python3 - "$out/rate.csv" <<'PY'
import csv, statistics, sys
rows = {}
for row in csv.DictReader(open(sys.argv[1])):
    rows.setdefault((int(row["pages"]), row["side"]), []).append(row)
def ms(times):
    times = sorted(times)
    return f"{statistics.median(times) / 1e6:.3f} {times[len(times) * 95 // 100] / 1e6:.3f} {times[-1] / 1e6:.3f}"
for (pages, side), part in sorted(rows.items()):
    of = lambda name: [int(row[name]) for row in part]
    # A machine started has to be ended as well before the next can be.
    whole = [w + e for w, e in zip(of("wrote"), of("end"))]
    print("table", pages, side, "n", len(part), "a second", round(len(part) * 1e9 / sum(whole)))
    for name in ("back", "wrote", "read", "end", "pause", "memory", "devices", "processors", "resume"):
        if any(of(name)):
            print("table", pages, side, name, "median p95 max ms", ms(of(name)))
    if any(of("written")):
        print("table", pages, side, "pages back, median", statistics.median(of("written")), "of them copied", statistics.median(of("copied")))
PY
quiet_kernel "$since"
