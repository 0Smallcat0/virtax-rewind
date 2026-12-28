#!/bin/bash
set -euo pipefail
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

case "$PROOF" in
a)
    guest="$RUNNER_TEMP/guest"
    worker/vmm/try/guest "$guest"
    rig=$(build_test virtax-vmm frozen)
    sha256sum target/debug/virtax-vmm "$rig" > results/build.txt
    sudo env VIRTAX_LOG=info VIRTAX_TRY_VMM="$PWD/target/debug/virtax-vmm" \
        VIRTAX_TRY_KERNEL="$guest/vmlinuz" VIRTAX_TRY_ROOT="$guest/root.ext4" \
        VIRTAX_TRY_CPUS=1 VIRTAX_TRY_MEMORY_MIB=512 \
        timeout 180 "$rig" --ignored --nocapture 2>&1 | tee results/a.log
    grep '^baseline_ns ' results/a.log
    ;;
*) exit 2 ;;
esac
