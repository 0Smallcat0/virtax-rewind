#!/bin/bash
# guest.sh TREE OUTPUT: builds the Linux of TREE with the fuzzer's side
# (fuzz.c) in it and counters on the edges of squashfs, and copies it to
# OUTPUT. A tree that was built before is only brought up to date.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tree=$1 output=$2
make=(make -s -C "$tree" CC="${CC:-clang}" KBUILD_BUILD_USER=fuzz KBUILD_BUILD_HOST=fuzz "KBUILD_BUILD_TIMESTAMP=@0")

if [[ ! -f "$tree/fs/fuzz.c" ]]; then
    cp "$here/fuzz.c" "$tree/fs/fuzz.c"
    # The name of the file system goes through make, the shell and the compiler.
    cat >>"$tree/fs/Makefile" <<'EOF'
obj-y += fuzz.o
KASAN_SANITIZE_fuzz.o := n
CFLAGS_fuzz.o := -DFUZZ_TYPE='"squashfs"'
EOF
    echo 'ccflags-y += -fsanitize-coverage=inline-8bit-counters,pc-table' >>"$tree/fs/squashfs/Makefile"
    # The counters and the places in one piece each, on pages of their own.
    script=$tree/include/asm-generic/vmlinux.lds.h
    pieces='	. = ALIGN(PAGE_SIZE); __start___sancov_cntrs = .; KEEP(*(__sancov_cntrs)) __stop___sancov_cntrs = .; . = ALIGN(PAGE_SIZE); __start___sancov_pcs = .; KEEP(*(__sancov_pcs)) __stop___sancov_pcs = .; \\'
    sed -i "/^#define DATA_DATA/a\\$pieces" "$script"
    test "$(grep -c __start___sancov_cntrs "$script")" = 1
    "${make[@]}" tinyconfig
    (cd "$tree" && scripts/kconfig/merge_config.sh -m -Q .config "$here/config") >/dev/null
    "${make[@]}" olddefconfig
    # As guest/linux/build does: what was asked for is what it is.
    missing=
    while IFS= read -r line; do
        name=${line#\# } name=${name%%[= ]*}
        case "$line" in
        CONFIG_*) grep -qxF "$line" "$tree/.config" ;;
        "# CONFIG_"*) ! grep -q "^$name=" "$tree/.config" ;;
        esac || { echo "asked for $line, got: $(grep -w "$name" "$tree/.config" || echo nothing)"; missing=1; }
    done <"$here/config"
    test -z "$missing"
fi
"${make[@]}" -j"$(nproc)" vmlinux
cp "$tree/vmlinux" "$output"
