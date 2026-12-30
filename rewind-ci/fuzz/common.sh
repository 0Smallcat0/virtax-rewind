# What the proofs of the fuzzer share: the guests' compiler, the fuzzer's own
# build, the module of this tree and the look at the kernel's log.
out="$RUNNER_TEMP/results"
since=$(date '+%Y-%m-%d %H:%M:%S')
build="$RUNNER_TEMP/fuzz"
mkdir -p "$build"
export CARGO_PROFILE_DEV_DEBUG=0
fast=()
for package in virtax-vmm virtax-host-module virtax-machine kvm-ioctls kvm-bindings vm-memory vmm-sys-util; do
    fast+=(--config "profile.dev.package.$package.opt-level=3")
done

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
# Builds the fuzzer, and says where it is.
built() {
    cargo build --locked -p virtax-vmm --bin virtax-fuzz "${fast[@]}" --message-format=json-render-diagnostics |
        jq -ser '[.[] | select(.target.name == "virtax-fuzz" and .executable != null) | .executable] | if length == 1 then .[0] else error("ambiguous executable") end'
}
# Builds the fuzzer and the module, and loads the module.
fuzzer=
prepare() {
    cargo test --locked "${fast[@]}" -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/tree.json"
    fuzzer=$(built)
    sudo systemctl stop 'virtax*'
    load "$(module <"$RUNNER_TEMP/tree.json")"
}
# Fails when the kernel complained since the start.
quiet() {
    sudo journalctl -k --since "$since" --no-pager >"$RUNNER_TEMP/kernel.txt"
    grep -iE 'bug:|warn|oops|bad page|call trace|lockdep' "$RUNNER_TEMP/kernel.txt" | tee "$out/kernel.log" || true
    test ! -s "$out/kernel.log"
}

compiler=${CLANG:-clang}
common=(--target=x86_64-unknown-none-elf -std=gnu11 -O1 -g -ffreestanding -fno-pic -mno-red-zone
    -mgeneral-regs-only -fno-stack-protector -fno-omit-frame-pointer -fno-optimize-sibling-calls
    -fno-asynchronous-unwind-tables -Wall -Wextra -Irewind-ci/fuzz)
# On the target's sources only, not on the kit.
counted=(-fsanitize-coverage=inline-8bit-counters,pc-table)
# link OUTPUT OBJECTS
link() {
    ld -m elf_x86_64 -nostdlib -static --build-id=none -z max-page-size=4096 -z noexecstack \
        -T rewind-ci/fuzz/guest.ld -o "$@"
}
