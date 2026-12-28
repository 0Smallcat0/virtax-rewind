#!/bin/bash
# The fuzzer on the module of this tree. FILTER names the parts to run, all of
# them without it; ROUNDS is the number of seeds of the planted bug's campaigns.
set -euo pipefail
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
# guest NAME FLAGS SOURCES: the target's sources are built with counters on
# their edges, the kit without.
compiler=${CLANG:-clang}
common=(--target=x86_64-unknown-none-elf -std=gnu11 -O1 -g -ffreestanding -fno-pic -mno-red-zone
    -mgeneral-regs-only -fno-stack-protector -fno-omit-frame-pointer -fno-optimize-sibling-calls
    -fno-asynchronous-unwind-tables -Wall -Wextra -Irewind-ci/fuzz)
guest() {
    local name=$1 flags=$2 source objects=()
    shift 2
    mkdir -p "$build/$name.o"
    for source in rewind-ci/fuzz/start.S rewind-ci/fuzz/kit.c; do
        "$compiler" "${common[@]}" -c "$source" -o "$build/$name.o/$(basename "$source").o"
        objects+=("$build/$name.o/$(basename "$source").o")
    done
    for source in "$@"; do
        # shellcheck disable=SC2086 # FLAGS is words
        "$compiler" "${common[@]}" -fsanitize-coverage=inline-8bit-counters,pc-table $flags -c "$source" -o "$build/$name.o/$(basename "$source").o"
        objects+=("$build/$name.o/$(basename "$source").o")
    done
    ld -m elf_x86_64 -nostdlib -static --build-id=none -z max-page-size=4096 -z noexecstack \
        -T rewind-ci/fuzz/guest.ld -o "$build/$name" "${objects[@]}"
    readelf -lS "$build/$name" >"$out/$name.txt"
}
# fuzz NAME ARGUMENTS: one campaign; its files are kept under its name.
fuzz() {
    local name=$1
    shift
    sudo timeout 1500 "$fuzzer" --out "$out/$name" "$@" >"$out/$name.log" 2>&1 || {
        echo "FAILED $name"
        tail -20 "$out/$name.log" | cut -c1-600
        failed="$failed $name"
        return 0
    }
    sudo chown -R "$USER" "$out/$name"
    sed "s|^|$name |" "$out/$name.log" | cut -c1-600
}
failed=
wanted() { [[ -z "${FILTER:-}" || " $FILTER " == *" $1 "* ]]; }

"$compiler" --version | head -1
guest planted "" rewind-ci/fuzz/planted.c
guest ring -DRING rewind-ci/fuzz/planted.c

cargo test --locked "${fast[@]}" -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/tree.json"
fuzzer=$(cargo build --locked -p virtax-vmm --bin virtax-fuzz "${fast[@]}" --message-format=json-render-diagnostics |
    jq -ser '[.[] | select(.target.name == "virtax-fuzz" and .executable != null) | .executable] | if length == 1 then .[0] else error("ambiguous executable") end')
sudo systemctl stop 'virtax*'
load "$(module <"$RUNNER_TEMP/tree.json")"

if wanted first; then
    cargo test --locked "${fast[@]}" -p virtax-vmm --bin virtax-fuzz
    fuzz compare --guest "$build/planted" --reset compare --executions 1000
    fuzz compare-lazy --guest "$build/planted" --reset compare-lazy --executions 3000
    fuzz first-rewind --guest "$build/planted" --seconds 90 --until-crash
    fuzz first-lazy --guest "$build/planted" --reset lazy --seconds 60 --until-crash
    fuzz first-start --guest "$build/planted" --reset start --seconds 10
    for guest in planted ring; do
        fuzz "first-keep-$guest" --guest "$build/$guest" --reset keep --seconds 10
        fuzz "first-lazy-$guest" --guest "$build/$guest" --reset lazy --seconds 10
    done
fi

# The planted bug, each way with the same seeds. A rewind and a start give the
# same answers, so that a seed finds the bug at the same execution with both.
if wanted seeds; then
    rounds=$(seq "${ROUNDS:-1}")
    for guest in planted ring; do
        for seed in $rounds; do
            common_flags=(--guest "$build/$guest" --seed "$seed" --rows 1000)
            fuzz "$guest-rewind-$seed" "${common_flags[@]}" --reset rewind --seconds 90 --until-crash
            fuzz "$guest-lazy-$seed" "${common_flags[@]}" --reset lazy --seconds 90 --until-crash
            fuzz "$guest-start-$seed" "${common_flags[@]}" --reset start --seconds 10
            fuzz "$guest-keep-$seed" "${common_flags[@]}" --reset keep --seconds 10
            [[ "$guest" != planted ]] ||
                fuzz "$guest-blind-$seed" "${common_flags[@]}" --reset lazy --blind --seconds 10
        done
    done
    # One seed to its end by starts as well: the one that needs the fewest.
    seed=$(awk '/^campaign/ { for (i = 2; i <= NF; i++) { split($i, a, "="); v[a[1]] = a[2] }
        if (v["found_execution"] != "none") print v["found_execution"], v["seed"] }' "$out"/planted-rewind-*.log | sort -n | awk 'NR == 1 { print $2 }')
    if [[ -n "$seed" ]]; then
        fuzz "planted-start-end-$seed" --guest "$build/planted" --seed "$seed" --rows 1000 --reset start --seconds 1300 --until-crash
    fi
fi

# Every campaign of the run in one table.
awk '/^campaign/ {
    name = FILENAME; sub(".*/", "", name); sub("[.]log$", "", name)
    head = "name"; row = name
    for (i = 2; i <= NF; i++) { split($i, a, "="); head = head "," a[1]; row = row "," a[2] }
    if (!n++) print head
    print row
}' "$out"/*.log >"$out/campaigns.csv"
# Rewinds of both kinds and starts must agree on when a seed finds the bug.
awk -F, 'NR > 1 && $2 != "keep" && $3 == "false" && $8 != "none" {
    split($1, a, "-"); key = a[1] " seed " $4
    if (key in at && at[key] != $8) { print key ": found at " at[key] " and " $8; bad = 1 }
    at[key] = $8
} END { exit bad }' "$out/campaigns.csv" || failed="$failed agreement"

sudo journalctl -k --since "$since" --no-pager | grep -iE 'bug:|warn|oops|bad page|call trace|lockdep' | tee "$out/kernel.log" || true
test ! -s "$out/kernel.log"
test -z "$failed"
