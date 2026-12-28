#!/bin/bash
set -euo pipefail
out="$RUNNER_TEMP/results"
as --64 -o "$RUNNER_TEMP/counter.o" rewind-ci/counter.S
ld -m elf_x86_64 -nostdlib -Ttext=0x101000 -o "$RUNNER_TEMP/counter" "$RUNNER_TEMP/counter.o"
readelf -l "$RUNNER_TEMP/counter"
build() {
    cargo test --locked -p virtax-vmm --lib --no-run --message-format=json-render-diagnostics |
        jq -ser '[.[] | select(.target.name == "virtax_vmm" and .executable != null) | .executable] | if length == 1 then .[0] else error("ambiguous test executable") end'
}
counter() {
    sudo env VIRTAX_TRY_KERNEL="$RUNNER_TEMP/counter" timeout "$1" "$rig" \
        --ignored --nocapture --exact vm::rewind::tests::rewind_counter
}
rig=$(build)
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
    rig=$(build)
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
mutate no-release "$dir/rewind.rs" 's/times.pages = source.memory.release(0, self.size \/ PAGE)?;/times.pages = 0;/' 'module memory in round 1$'
mutate no-pci "$dir/rewind.rs" '/root.set_address(legacy.pci_address);/d' 'PCI in round 1$'
mutate no-park "$dir/rewind.rs" '/^        self\.park_for_rewind()?;/d' 'CPU not parked'
mutate no-registers "$dir/arch/x86_64/state.rs" '/vcpu.set_regs(\&read(\&saved.regs/,+1d' 'registers in round 1$'
mutate no-events "$dir/arch/x86_64/state.rs" '/vcpu.set_vcpu_events(\&events)/,+1d' 'events in round 1$|guest stalled'
mutate no-clock "$dir/arch/x86_64/state.rs" '/run_on(vm, vcpus, \&target)?;/d' 'TSC drift'
