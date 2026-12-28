#!/bin/bash
# A Linux guest that keeps its timer, disk and console busy goes back to one
# point again and again (guest.c, rewind_linux_test.rs). ROUNDS is how often
# with every page and field compared; a full proof is 2000.
set -euo pipefail
out="$RUNNER_TEMP/results"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
rounds=${ROUNDS:-2000}
[[ "$rounds" -gt 1 ]] || rounds=2000

guest="$RUNNER_TEMP/guest"
worker/vmm/try/guest "$guest" >"$out/guest.txt"
tree=$(mktemp -d)
tar -xzf "$guest/alpine.tar.gz" -C "$tree"
gcc -Wall -Werror -static -O2 -o "$tree/init" rewind-ci/guest.c
rm -f "$guest/root.ext4"
mkfs.ext4 -q -F -d "$tree" "$guest/root.ext4" 64M
mkfs.ext4 -q -F "$guest/work.ext4" 64M
ours

# linux SECONDS WHOLE SLOW PLAIN WIPED
linux() {
    sudo env VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
        VIRTAX_TRY_WORK="$guest/work.ext4" VIRTAX_TRY_OUT="$guest" VIRTAX_TRY_WIPED="$5" \
        VIRTAX_TRY_ROUNDS="$2" VIRTAX_TRY_SLOW="$3" VIRTAX_TRY_PLAIN="$4" \
        timeout "$1" "$rig" --ignored --nocapture --exact vm::rewind::linux_tests::rewind_linux
}
rig=$(vmm_tests)
rc=0
linux 2400 "$rounds" 100 500 100 >"$out/linux.log" 2>&1 || rc=$?
grep '^linux_ns ' "$out/linux.log" | cut -d' ' -f2- | tr ' ' ',' >"$out/linux.csv" || true
echo "rounds seen: $(wc -l <"$out/linux.csv")"
grep -v '^linux_ns ' "$out/linux.log" | cut -c1-600 | head -90
[[ "$rc" -eq 0 ]] || { echo "exit $rc"; grep -v '^linux_ns ' "$out/linux.log" | cut -c1-600 | tail -60; exit 1; }
test "$(wc -l <"$out/linux.csv")" -eq $((rounds + 700))
# The guest's disk after the last compared rewind, against that of the point.
sudo chown "$USER" "$guest"/*.img
sha256sum "$guest"/point.img "$guest"/back.img | tee "$out/disk.txt"
cmp "$guest/point.img" "$guest/back.img"
if cmp -s "$guest/point.img" "$guest/work.ext4"; then echo "the guest wrote nothing before the point"; exit 1; fi
# It was mounted at the point, so its journal is replayed as after a power cut;
# nothing is left to repair then.
e2fsck -fy "$guest/back.img" | tee -a "$out/disk.txt" || [[ "${PIPESTATUS[0]}" -eq 1 ]]
e2fsck -fn "$guest/back.img" | tee -a "$out/disk.txt"
python3 - "$out/linux.csv" <<'PY'
import csv, statistics, sys
names = "round phase fresh pages pause memory devices processors resume goes_on lag".split()
rows = [dict(zip(names, row)) for row in csv.reader(open(sys.argv[1]))]
for phase in ("whole", "wiped", "slow", "plain"):
    part = [row for row in rows if row["phase"] == phase]
    if not part:
        continue
    for name in names[3:10] + ["total"]:
        five = ("pause", "memory", "devices", "processors", "resume")
        of = lambda row: sum(int(row[n]) for n in five) if name == "total" else int(row[name])
        times = sorted(map(of, part))
        print("summary", phase, name, "n", len(times), "median", statistics.median(times), "p95", times[len(times) * 95 // 100], "max", times[-1])
PY
quiet_kernel "$since"
[[ "$rounds" -ge 2000 ]] || exit 0

# Each mutation takes one thing out; the test must then fail, and say so.
dir=worker/vmm/src/vm
mutate() {
    local name=$1 file=$2 edit=$3 whole=$4 slow=$5 expected=$6 rc=0
    sed -i "$edit" "$file"
    if git diff --quiet -- "$file"; then echo "$name changes nothing"; exit 1; fi
    rig=$(vmm_tests)
    linux 120 "$whole" "$slow" 0 0 >"$out/$name.log" 2>&1 || rc=$?
    git restore -- "$file"
    grep -v '^linux_ns ' "$out/$name.log" | grep -m2 -E "$expected" | cut -c1-300 || rc=0
    if [[ "$rc" -eq 101 ]]; then echo "KILLED $name"; else echo "SURVIVED $name"; survived=1; fi
}
survived=0
mutate no-release "$dir/rewind.rs" 's/times.pages = source.memory.release(0, self.size \/ PAGE)?;/times.pages = 0;/' 20 0 'pages differ in round 1:'
mutate no-devices "$dir/rewind.rs" '/root.rewind(&state.devices)?;/d' 20 0 'transport of .* in round'
# The disk's threads are joined only after the memory went back.
mutate late-join "$dir/rewind.rs" 's/^        self\.park_for_rewind()?;/        self.pause();/; s/^\( *times.pages = source.memory.release.*\)$/\1 self.park_for_rewind()?;/' 0 40 'pages differ in round'
mutate no-wall-clock "$dir/arch/x86_64/state.rs" 's/&& !WALL_CLOCK.contains(&msr.index)//' 20 0 'pages differ in round 1:'
mutate no-disk "$dir/virtio/mod.rs" '/^        self.backend.rewind()?;/d' 20 0 'the disk differs in round 1:'
exit "$survived"
