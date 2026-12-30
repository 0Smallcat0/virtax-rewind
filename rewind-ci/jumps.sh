#!/bin/bash
# One Linux guest goes to any of five points, an earlier or a later one than it
# came from, with every page, sector and register compared each time
# (jumps_between_points in rewind_linux_test.rs). ROUNDS is how many jumps; a
# full proof is 2000. CPUS is how many processors the guest has.
set -euo pipefail
out="$RUNNER_TEMP/results"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
rounds=${ROUNDS:-2000}
[[ "$rounds" -gt 1 ]] || rounds=2000
source rewind-ci/guest.sh
ours

# jumps SECONDS JUMPS
jumps() {
    sudo env VIRTAX_TRY_CPUS="${CPUS:-1}" VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
        VIRTAX_TRY_WORK="$guest/work.ext4" VIRTAX_TRY_OUT="$guest" VIRTAX_TRY_ROUNDS="$2" \
        timeout "$1" "$rig" --ignored --nocapture --exact vm::rewind::linux_tests::jumps_between_points
}
rig=$(vmm_tests)
rc=0
jumps 2400 "$rounds" >"$out/jumps.log" 2>&1 || rc=$?
{
    echo jump,from,to,pages,pause,memory,devices,processors,resume,goes_on
    grep '^jump_ns ' "$out/jumps.log" | cut -d' ' -f2- | tr ' ' ','
} >"$out/jumps.csv"
echo "jumps seen: $(($(wc -l <"$out/jumps.csv") - 1))"
grep -v '^jump_ns ' "$out/jumps.log" | cut -c1-600 | tail -60
[[ "$rc" -eq 0 ]] || { echo "exit $rc"; exit 1; }
test "$(wc -l <"$out/jumps.csv")" -eq $((rounds + 1))
quiet_kernel "$since"
python3 - "$out/jumps.csv" <<'PY'
import csv, statistics, sys
rows = [{k: int(v) for k, v in row.items()} for row in csv.DictReader(open(sys.argv[1]))]
parts = ("pause", "memory", "devices", "processors", "resume")
for far in range(-4, 5):
    part = [row for row in rows if row["to"] - row["from"] == far]
    if part:
        times = sorted(sum(row[name] for name in parts) / 1e6 for row in part)
        memory = statistics.median(row["memory"] for row in part) / 1e6
        print(f"summary {far:+d} points: n {len(part)}, pages {statistics.median(row['pages'] for row in part):.0f}, ms median {statistics.median(times):.3f} p95 {times[len(times) * 95 // 100]:.3f}, of it memory {memory:.3f}")
PY
[[ "$rounds" -ge 2000 && "${CPUS:-1}" -eq 1 ]] || exit 0

# Each mutation takes one thing out; the test must then fail, and say so.
dir=worker/vmm/src/vm
survived=0
mutate() {
    local name=$1 file=$2 edit=$3 expected=$4 rc=0
    sed -i "$edit" "$file"
    if git diff --quiet -- "$file"; then echo "$name changes nothing"; exit 1; fi
    rig=$(vmm_tests)
    jumps 180 200 >"$out/$name.log" 2>&1 || rc=$?
    git restore -- "$file"
    grep -v '^jump_ns ' "$out/$name.log" | grep -m2 -E "$expected" | cut -c1-300 || rc=0
    if [[ "$rc" -eq 101 ]]; then echo "KILLED $name"; else echo "SURVIVED $name"; survived=1; fi
}
# The memory goes to the last point, whichever is asked for.
mutate last-memory "$dir/rewind.rs" 's/let earlier = (to + 1 < self.points.len()).then_some(layer);/let earlier = None;/' 'pages differ in jump'
# So do the disks.
mutate last-disk "$dir/virtio/layers.rs" '/^        since.over = Some(point);/d' 'the disk differs in jump'
# The pages kept for the point before stay for the next one.
mutate old-pages "$dir/rewind.rs" '/^        self.kept.forget();/d' 'pages differ in jump'
exit "$survived"
