#!/bin/bash
# Builds this tree's programs and host module, to stand in for an installed
# release's (ours.sh), into $1. The toolchains are those setup pins.
# LTO=fat builds them as release/build does; without it they are optimized
# but linked faster.
set -euo pipefail
into=$1
pinned() { sed -n "s/^$1=//p" setup | head -n 1; }
fetch() { curl -fsSL --retry 3 "$1" -o "$2" && echo "$3  $2" | sha256sum -c --quiet -; }
tools="$RUNNER_TEMP/tools"
mkdir -p "$tools/bin" "$into"
channel() { sed -n 's/^channel = "\(.*\)"/\1/p' "$1"; }

zig=zig-x86_64-linux-$(pinned zig_version)
bpf=$(pinned bpf_linker_version)
bun=$(pinned bun_version)
go=$(pinned go_version)
sum() { sed -n "s/^    $1=//p" setup | head -n 1; }
waiting=()
{ fetch "https://ziglang.org/download/$(pinned zig_version)/$zig.tar.xz" "$tools/zig.tar.xz" "$(sum zig_sha256)" && tar -xJf "$tools/zig.tar.xz" -C "$tools"; } & waiting+=($!)
{ fetch "https://go.dev/dl/go$go.linux-amd64.tar.gz" "$tools/go.tar.gz" "$(sum go_sha256)" && tar -xzf "$tools/go.tar.gz" -C "$tools"; } & waiting+=($!)
{ fetch "https://github.com/aya-rs/bpf-linker/releases/download/v$bpf/bpf-linker-x86_64-unknown-linux-musl.tar.zst" "$tools/bpf.tar.zst" "$(sum bpf_linker_sha256)" && tar --zstd -xf "$tools/bpf.tar.zst" -C "$tools/bin"; } & waiting+=($!)
{ fetch "https://github.com/oven-sh/bun/releases/download/bun-v$bun/bun-linux-x64.zip" "$tools/bun.zip" "$(sum bun_sha256)" && unzip -qoj "$tools/bun.zip" '*/bun' -d "$tools/bin"; } & waiting+=($!)
for one in "${waiting[@]}"; do wait "$one"; done
rustup toolchain install "$(channel rust-toolchain.toml)" --profile minimal
rustup toolchain install "$(channel worker/ebpf/rust-toolchain.toml)" --profile minimal --component rust-src
export PATH="$tools/$zig:$tools/go/bin:$tools/bin:$PATH"
export VIRTAX_KERNEL_HEADERS=/lib/modules/$(uname -r)/build
(cd worker/images && GOTOOLCHAIN=local GOPRIVATE='github.com/boxd-sh/*' go mod download)

if [ "${LTO:-}" != fat ]; then
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
fi
programs=(virtax-control virtax-worker virtax-vmm virtax-ingress vx)
SECONDS=0
VIRTAX_RELEASE=0.1.25 VIRTAX_COMMIT=$(git rev-parse HEAD) cargo build --release --locked \
    -p virtax-control -p virtax-worker -p virtax-vmm -p virtax-ingress -p virtax-cli
echo "programs built in $SECONDS s"
cargo build --release --locked -p virtax-host-module --message-format=json-render-diagnostics >"$RUNNER_TEMP/module.json"
source rewind-ci/module.sh
install -m 0644 "$(module <"$RUNNER_TEMP/module.json")" "$into/virtax_host.ko"
for program in "${programs[@]}"; do
    install -m 0755 "target/release/$program" "$into/$program"
done
strip --strip-debug "${programs[@]/#/$into/}"
uname -r >"$into/kernel"
git rev-parse HEAD >"$into/commit"
(cd "$into" && sha256sum "${programs[@]}" virtax_host.ko | tee sums)
