#!/bin/bash
set -euo pipefail
if [ "$PROOF" = tests ]; then exec bash rewind-ci/tests.sh; fi
if [ "$PROOF" = sdk ]; then exec bash rewind-ci/sdk.sh; fi
# Same toolchains and Zig checksum as setup, without the unrelated Go modules.
export RUSTUP_TOOLCHAIN=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal
archive=zig-x86_64-linux-0.17.1
curl -fsSL --retry 3 "https://ziglang.org/download/0.17.1/$archive.tar.xz" -o "$RUNNER_TEMP/zig.tar.xz"
echo "3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a  $RUNNER_TEMP/zig.tar.xz" | sha256sum -c -
tar -xJf "$RUNNER_TEMP/zig.tar.xz" -C "$RUNNER_TEMP"
export PATH="$RUNNER_TEMP/$archive:$PATH"
export VIRTAX_KERNEL_HEADERS=/lib/modules/$(uname -r)/build
test -f "$VIRTAX_KERNEL_HEADERS/include/config/auto.conf"
cargo --version
zig version

build_test() {
    cargo test --locked -p "$1" --test "$2" --no-run --message-format=json-render-diagnostics |
        jq -ser --arg name "$2" '[.[] | select(.target.name == $name and .executable != null) | .executable] | if length == 1 then .[0] else error("missing or ambiguous test binary") end'
}

out="$RUNNER_TEMP/results"
case "$PROOF" in
a)
    guest="$RUNNER_TEMP/guest"
    worker/vmm/try/guest "$guest"
    rig=$(build_test virtax-vmm frozen)
    sha256sum target/debug/virtax-vmm "$rig" > "$out/build.txt"
    sudo env VIRTAX_LOG=info VIRTAX_TRY_VMM="$PWD/target/debug/virtax-vmm" \
        VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
        VIRTAX_TRY_CPUS=1 VIRTAX_TRY_MEMORY_MIB=512 \
        timeout 180 "$rig" --ignored --nocapture --exact a_second_vmm_carries_on_over_the_frozen_layer 2>&1 | tee "$out/a.log"
    grep '^baseline_ns ' "$out/a.log"
    ;;
b)
    rig=$(build_test virtax-vmm frozen)
    test_name=release_returns_every_page_to_one_point
    sudo timeout 480 "$rig" --ignored --nocapture --exact "$test_name" >"$out/b.log" 2>&1 || {
        tail -30 "$out/b.log"
        exit 1
    }
    grep '^point_ns ' "$out/b.log"
    grep '^memory_ns ' "$out/b.log" | cut -d' ' -f2- | tr ' ' ',' > "$out/b.csv"
    test "$(wc -l < "$out/b.csv")" -eq 1000
    tail -4 "$out/b.log"
    python3 - "$out/b.csv" <<'PY'
import csv, statistics, sys
rows = [list(map(int, row)) for row in csv.reader(open(sys.argv[1]))]
assert [row[0] for row in rows] == list(range(1, 1001))
for i, name in enumerate(['write_readback', 'release', 'verify'], 1):
    times = sorted(row[i] for row in rows)
    print('summary_ns', name, 'n', len(times), 'median', statistics.median(times), 'p95', times[949])
PY
    # Require a real failing assertion, never a failed build, timeout or missing test.
    file=worker/vmm/tests/frozen.rs
    sed -i 's/let released = live.release(0, PAGES).unwrap();/let released = DIRTY;/' "$file"
    if [[ -n "$MUTANT" ]]; then
        test "$(sha256sum "$file" | cut -d' ' -f1)" = "$MUTANT"
    fi
    rig=$(build_test virtax-vmm frozen)
    rc=0
    sudo timeout 60 "$rig" --ignored --nocapture --exact "$test_name" >"$out/no-release.log" 2>&1 || rc=$?
    test "$rc" -eq 101
    grep 'control hash at round 1$' "$out/no-release.log"
    echo 'KILLED no-release'
    ;;
c)
    bash rewind-ci/counter.sh
    ;;
d)
    bash rewind-ci/release.sh
    ;;
linux)
    bash rewind-ci/linux.sh
    ;;
jumps)
    bash rewind-ci/jumps.sh
    ;;
rate)
    bash rewind-ci/rate.sh
    ;;
build)
    # Compiles every test of the vmm and runs those that need no machine.
    source rewind-ci/module.sh
    rig=$(vmm_tests)
    timeout 600 "$rig" vm:: >"$out/build.log" 2>&1 || { grep -A40 '^failures:' "$out/build.log" | cut -c1-400; exit 1; }
    tail -3 "$out/build.log"
    gcc -Wall -Werror -static -O2 -o "$RUNNER_TEMP/init" rewind-ci/guest.c
    ;;
suite)
    bash rewind-ci/suite.sh
    ;;
film-takes)
    bash film/takes.sh
    ;;
film)
    bash film/render.sh
    ;;
fuzz)
    if [[ "${FILTER:-}" == lwip* ]]; then
        bash rewind-ci/fuzz-lwip.sh
    elif [[ "${FILTER:-}" == linux* ]]; then
        bash rewind-ci/fuzz-linux.sh
    else
        bash rewind-ci/fuzz.sh
    fi
    ;;
*) exit 2 ;;
esac
