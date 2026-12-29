#!/bin/bash
set -euo pipefail
out="$RUNNER_TEMP/results"
as --64 -o "$RUNNER_TEMP/counter.o" rewind-ci/counter.S
ld -m elf_x86_64 -nostdlib -Ttext=0x101000 -o "$RUNNER_TEMP/counter" "$RUNNER_TEMP/counter.o"
readelf -l "$RUNNER_TEMP/counter"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
ours
counter() {
    sudo env VIRTAX_TRY_KERNEL="$RUNNER_TEMP/counter" timeout "$1" "$rig" \
        --ignored --nocapture --exact vm::rewind::tests::rewind_counter
}
rig=$(vmm_tests)
counter 1100 >"$out/c.log" 2>&1 || { tail -25 "$out/c.log" | cut -c1-500; exit 1; }
tail -9 "$out/c.log"
grep '^rewind_ns ' "$out/c.log" | cut -d' ' -f2- | tr ' ' ',' > "$out/c.csv"
test "$(wc -l < "$out/c.csv")" -eq 10000

# Run each counterexample in a new test process. An unrelated failure is not evidence.
dir=worker/vmm/src/vm
mutate() {
    local name=$1 file=$2 edit=$3 expected=$4 rc=0
    sed -i "$edit" "$file"
    if [[ "$name" == no-release && -n "$MUTANT" ]]; then
        test "$(sha256sum "$file" | cut -d' ' -f1)" = "$MUTANT"
    fi
    rig=$(vmm_tests)
    counter 60 >"$out/$name.log" 2>&1 || rc=$?
    git restore -- "$file"
    if [[ "$name" == no-park ]]; then
        test "$rc" -ne 0 && test "$rc" -ne 124
    else
        test "$rc" -eq 101
    fi
    grep -E "$expected" "$out/$name.log"
    echo "KILLED $name"
}
mutate no-release "$dir/kept.rs" '/back.dropped += memory.release(from, size.0/d' 'module memory in round 1$'
mutate no-pci "$dir/rewind.rs" '/root.set_address(legacy.pci_address);/d' 'PCI in round 1$'
mutate no-park "$dir/rewind.rs" '/^        self\.park_for_rewind()?;/d' 'CPU not parked'
mutate no-registers "$dir/arch/x86_64/state.rs" '/vcpu.set_regs(\&read(\&saved.regs/,+1d' 'registers in round 1$'
mutate no-events "$dir/arch/x86_64/state.rs" '/vcpu.set_vcpu_events(\&events)/,+1d' 'events in round 1$|guest stalled'
mutate no-clock "$dir/arch/x86_64/state.rs" '/run_on(vm, vcpus, \&target)?;/d' 'TSC drift'
mutate no-mtrrs "$dir/rewind.rs" '/arch::rewind_cache_ranges(cpu, cache)?;/d' 'MTRRs in round 2$'
mutate no-refusal "$dir/rewind.rs" '/^        self\.runs_no_machine()$/s/$/.or(Ok(()))/' 'took a point of a machine set up to run others'
quiet_kernel "$since"
