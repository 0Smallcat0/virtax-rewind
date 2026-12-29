#!/bin/bash
# A Linux guest that keeps its timer, disk and console busy goes back to one
# point again and again (guest.c, rewind_linux_test.rs). ROUNDS is how often
# with every page and field compared; a full proof is 2000. CPUS is how many
# processors the guest has.
set -euo pipefail
out="$RUNNER_TEMP/results"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
rounds=${ROUNDS:-2000}
[[ "$rounds" -gt 1 ]] || rounds=2000
plain=${PLAIN:-500}

source rewind-ci/guest.sh
ours

# linux SECONDS WHOLE SLOW PLAIN WIPED
linux() {
    sudo env ${VIRTAX_TRY_TRACE:+VIRTAX_TRY_TRACE=1} VIRTAX_TRY_ALONE="${VIRTAX_TRY_ALONE:-500}" VIRTAX_TRY_CPUS="${CPUS:-1}" VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
        VIRTAX_TRY_WORK="$guest/work.ext4" VIRTAX_TRY_OUT="$guest" VIRTAX_TRY_WIPED="$5" \
        VIRTAX_TRY_ROUNDS="$2" VIRTAX_TRY_SLOW="$3" VIRTAX_TRY_PLAIN="$4" \
        timeout "$1" "$rig" --ignored --nocapture --exact vm::rewind::linux_tests::rewind_linux
}
rig=$(vmm_tests)
rc=0
# A short run is there to look into slow rounds: the kernel's trace is armed
# before it, and the test keeps the part before each of the first slow ones.
if [[ "$rounds" -lt 100 ]]; then
    sudo bash -c 'cd /sys/kernel/tracing && echo 4096 >buffer_size_kb && for event in kvm/kvm_entry kvm/kvm_exit kvm/kvm_page_fault sched/sched_switch workqueue/workqueue_queue_work workqueue/workqueue_execute_start workqueue/workqueue_execute_end ipi/ipi_send_cpumask ipi/ipi_send_cpu; do echo 1 >events/$event/enable; done; echo "stacktrace if COMM ~ \"kworker*\"" >events/ipi/ipi_send_cpumask/trigger'
    export VIRTAX_TRY_TRACE=1
fi
VIRTAX_TRY_ALONE=$((plain * 2)) linux 2400 "$rounds" 100 "$plain" 100 >"$out/linux.log" 2>&1 || rc=$?
grep '^linux_ns ' "$out/linux.log" | cut -d' ' -f2- | tr ' ' ',' >"$out/linux.csv" || true
sudo journalctl -k --since "$since" --no-pager -o short-monotonic --no-hostname >"$out/host-kernel.txt"
echo "the host's kernel said $(wc -l <"$out/host-kernel.txt") lines"
told=$(grep -c 'Unhandled WRMSR' "$out/host-kernel.txt" || true)
sudo find "$guest" -name 'trace-*.txt' -exec cp {} "$out/" \;
echo "rounds seen: $(wc -l <"$out/linux.csv")"
grep -vE '^[a-z]*_ns ' "$out/linux.log" | cut -c1-600 | head -90
[[ "$rc" -eq 0 ]] || { echo "exit $rc"; grep -vE '^[a-z]*_ns ' "$out/linux.log" | cut -c1-600 | tail -60; exit 1; }
test "$(wc -l <"$out/linux.csv")" -eq $((rounds + 200 + plain))
# No rewind may have KVM write to the host's log: the host is slow while its
# console is drawn anew. Linux itself makes it say one line as it starts.
[[ "$told" -le 5 ]] || { echo "the host's log has $told lines about registers"; exit 1; }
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
names = "round phase fresh pages pause memory devices processors resume goes_on lag since".split()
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
grep '^talk_ns ' "$out/linux.log" | cut -d' ' -f2- | tr ' ' ',' >"$out/vsock.csv"
python3 - "$out/vsock.csv" <<'PY'
import csv, sys
rows = list(csv.reader(open(sys.argv[1])))
for column, name in (2, "answered"), (3, "the rest"):
    times = sorted(int(row[column]) for row in rows)
    print("summary vsock", name, "n", len(times), "median", times[len(times) // 2], "p95", times[len(times) * 95 // 100], "max", times[-1])
PY
python3 - "$out/linux.log" <<'PY'
import sys
times = sorted(int(line.split()[2]) for line in open(sys.argv[1], errors="replace") if line.startswith("alone_ns "))
print("summary alone goes_on n", len(times), "median", times[len(times) // 2], "p95", times[len(times) * 95 // 100], "max", times[-1])
PY
quiet_kernel "$since"
grep -s . /sys/module/kvm_intel/parameters/enable_apicv /sys/module/kvm_amd/parameters/avic | tee -a "$out/host.txt" || true
[[ "$rounds" -ge 2000 || "${CPUS:-1}" -gt 1 ]] || exit 0

# Each mutation takes one thing out; the test must then fail, and say so.
dir=worker/vmm/src/vm
mutate() {
    local name=$1 file=$2 edit=$3 whole=$4 slow=$5 expected=$6 rc=0
    sed -i "$edit" "$file"
    if git diff --quiet -- "$file"; then echo "$name changes nothing"; exit 1; fi
    rig=$(vmm_tests)
    linux 120 "$whole" "$slow" 0 0 >"$out/$name.log" 2>&1 || rc=$?
    git restore -- "$file"
    grep -vE '^[a-z]*_ns ' "$out/$name.log" | grep -m2 -E "$expected" | cut -c1-300 || rc=0
    if [[ "$rc" -eq 101 ]]; then echo "KILLED $name"; else echo "SURVIVED $name"; survived=1; fi
}
survived=0
if [[ "${CPUS:-1}" -gt 1 ]]; then
    mutate first-only "$dir/rewind.rs" 's/cpus.iter().zip(&state.processors) {/cpus.iter().zip(\&state.processors).take(1) {/' 20 0 'processor 1: '
    exit "$survived"
fi
mutate no-release "$dir/kept.rs" '/back.dropped += memory.release(from, size.0/d' 20 0 'pages differ in round 1:'
mutate no-copy "$dir/kept.rs" '/now.copy_from_slice(point);/d' 20 0 'pages differ in round'
mutate no-count "$dir/kept.rs" 's/held == Some(self.pages.len() as u64)/held.is_some()/' 20 0 'pages differ in round'
mutate no-devices "$dir/rewind.rs" '/root.rewind(&state.devices)?;/d' 20 0 'transport of .* in round'
# The disk's threads are joined only after the memory went back.
mutate late-join "$dir/rewind.rs" 's/^        self\.park_for_rewind()?;/        self.pause();/; s/^\( *times.pages = back.dropped.*\)$/\1 self.park_for_rewind()?;/' 0 40 'pages differ in round'
mutate no-wall-clock "$dir/arch/x86_64/state.rs" 's/&& !WALL_CLOCK.contains(&msr.index)//' 20 0 'pages differ in round 1:'
# Only a processor held in an interrupt handler shows this one, and only where
# KVM runs the local APIC itself: with APICv or AVIC it takes no note of the
# interrupts in service (`highest_isr_cache` stays -1) and needs no second time.
if grep -qs Y /sys/module/kvm_intel/parameters/enable_apicv /sys/module/kvm_amd/parameters/avic; then
    echo "NOT TRIED one-lapic: the processor runs the local APIC here"
else
    mutate one-lapic "$dir/arch/x86_64/state.rs" '/^pub fn rewind_processor/,/^}/{/vcpu.set_lapic/,+1d}' 300 0 'lapic\[0xa0\]'
fi
mutate no-disk "$dir/virtio/block.rs" '/^        self.alone()?.rewind()?;/d' 20 0 'the disk differs in round 1:'
# The host's side of the connections stays as it is while the guest's goes back.
mutate no-connections "$dir/virtio/vsock/mod.rs" '/.go_back(&point.connections);/d' 20 0 'over vsock in round 1:'
exit "$survived"
