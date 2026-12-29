# Fetches the toolchains this tree is built with, those setup pins, and puts
# them on the path. Sourced by build.sh and tests.sh.
pinned() { sed -n "s/^$1=//p" setup | head -n 1; }
fetch() { curl -fsSL --retry 3 "$1" -o "$2" && echo "$3  $2" | sha256sum -c --quiet -; }
RUNNER_TEMP=${RUNNER_TEMP:-/tmp}
tools="$RUNNER_TEMP/tools"
mkdir -p "$tools/bin"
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
