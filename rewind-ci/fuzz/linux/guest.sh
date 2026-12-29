#!/bin/bash
# guest.sh DIRECTORY COMMIT OUTPUT [FIX]: a Linux with the fuzzer's side
# (fuzz.c) in it and counters on the edges of a file system, or of the readers
# of partition tables: squashfs or what OF says (one of of/*.config). COMMIT is
# release, or one of fixes.txt: the release with the fixes of squashfs up to
# that one, as the stable branch has them, or current. With FIX, only that one
# is added.
# DIRECTORY has the trees release and current.
# A tree that was built before is only brought up to date.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
directory=$1 commit=$2 output=$3 fix=${4:-} of=${OF:-squashfs}
# One of its sources, the function there that frees its inodes, what it is
# mounted with, and how many bytes at the start of a disk are none of its
# business: an input begins after them.
source=fs/$of/super.c frees=${of}_free_inode options= skipped=0
case "$of" in
squashfs | erofs | romfs) ;;
iso9660) source=fs/isofs/inode.c frees=isofs_free_inode skipped=32768 ;;
ufs) frees=ufs_free_in_core_inode options=ufstype=44bsd ;;
minix) source=fs/minix/inode.c frees=minix_free_in_core_inode ;;
cramfs) source=fs/cramfs/inode.c frees= ;;
qnx4 | qnx6) source=fs/$of/inode.c ;;
partitions) source=block/partitions/core.c frees= ;;
*) exit 2 ;;
esac
tree=$directory/release
[[ "$commit" != current ]] || tree=$directory/current
log=$output.log
: >"$log"
trap 'test $? = 0 || grep -E "error|asked for|undefined|\*\*\*" "$log" | head -40' EXIT
# The compilers of today warn of much in a kernel of 2023.
make=(make -s -C "$tree" CC="${CC:-clang}" KCFLAGS=-w KBUILD_BUILD_USER=fuzz KBUILD_BUILD_HOST=fuzz "KBUILD_BUILD_TIMESTAMP=@0")

if [[ ! -f "$tree/fs/fuzz.c" ]]; then
    cp "$here/fuzz.c" "$tree/fs/fuzz.c"
    # The name of the file system goes through make, the shell and the compiler.
    cat >>"$tree/fs/Makefile" <<'EOF'
obj-y += fuzz.o
KASAN_SANITIZE_fuzz.o := n
EOF
    echo "CFLAGS_fuzz.o := -DFUZZ_TYPE='\"$of\"' -DFUZZ_OPTIONS='\"$options\"' -DFUZZ_SKIPPED=$skipped$([[ "$of" != partitions ]] || echo ' -DFUZZ_PARTITIONS')" >>"$tree/fs/Makefile"
    echo 'ccflags-y += -fsanitize-coverage=inline-8bit-counters,pc-table' >>"$tree/$(dirname "$source")/Makefile"
    # An inode is freed when the clock says so, not when the input does.
    if [[ -n "$frees" ]]; then
        sed -i "/;\$/!s/^static void $frees(/__attribute__((no_sanitize(\"coverage\"))) &/" "$tree/$source"
        test "$(grep -c 'no_sanitize("coverage")' "$tree/$source")" = 1
    fi
    if [[ "$of" = erofs ]]; then
        # And so is what it knew of a piece that was compressed.
        sed -i 's/^static void z_erofs_rcu_callback(/__attribute__((no_sanitize("coverage"))) &/' "$tree/fs/erofs/zdata.c"
        test "$(grep -c 'no_sanitize("coverage")' "$tree/fs/erofs/zdata.c")" = 1
    fi
    if [[ "$of" = partitions ]]; then
        # A sum that is wrong ends the reading of a table, and one that is right
        # can be had for any table: they all are, for the fuzzer.
        sums=$tree/block/partitions
        sed -i 's/^\tif (crc != .*{$/\tif (0) {/' "$sums/efi.c"
        sed -i 's/^\tif *(csum) {$/\tif (0) {/' "$sums/sun.c" "$sums/sgi.c"
        sed -i 's/^\treturn sum;$/\treturn 0;/' "$sums/amiga.c"
        test "$(cat "$sums"/{efi,sun,sgi}.c | grep -c '^	if (0) {$')" = 4
        test "$(grep -c '^	return 0;$' "$sums/amiga.c")" = 1
    fi
    if [[ "$of" = qnx6 ]]; then
        # The same for the sums of the two superblocks.
        sed -i 's/^\tif (fs32_to_cpu(sbi, sb[12]->sb_checksum) !=$/\tif (0 \&\& fs32_to_cpu(sbi, sb1->sb_checksum) !=/' "$tree/$source"
        test "$(grep -c '^	if (0 && fs32_to_cpu' "$tree/$source")" = 2
    fi
    # Clang gives each function with counters a section of its own, and what is
    # outside of the kernel's text is no place a stack trace goes through.
    sed -i 's/^#define TEXT_MAIN .text$/#define TEXT_MAIN .text .text.[0-9a-zA-Z_]*/' "$tree/include/asm-generic/vmlinux.lds.h"
    # The counters and the places in one piece each, on pages of their own.
    script=$tree/include/asm-generic/vmlinux.lds.h
    pieces='	. = ALIGN(PAGE_SIZE); __start___sancov_cntrs = .; KEEP(*(__sancov_cntrs)) __stop___sancov_cntrs = .; . = ALIGN(PAGE_SIZE); __start___sancov_pcs = .; KEEP(*(__sancov_pcs)) __stop___sancov_pcs = .; \\'
    sed -i "/^#define DATA_DATA/a\\$pieces" "$script"
    test "$(grep -c __start___sancov_cntrs "$script")" = 1
    "${make[@]}" tinyconfig >>"$log" 2>&1
    (cd "$tree" && scripts/kconfig/merge_config.sh -m -Q .config "$here/config" "$here/of/$of.config") >>"$log" 2>&1
    "${make[@]}" olddefconfig >>"$log" 2>&1
    # As guest/linux/build does: what was asked for is what it is.
    missing=
    while IFS= read -r line; do
        name=${line#\# } name=${name%%[= ]*}
        case "$line" in
        CONFIG_*) grep -qxF "$line" "$tree/.config" ;;
        "# CONFIG_"*) ! grep -q "^$name=" "$tree/.config" ;;
        esac || { echo "asked for $line, got: $(grep -w "$name" "$tree/.config" || echo nothing)"; missing=1; }
    done < <(cat "$here/config" "$here/of/$of.config")
    test -z "$missing"
fi
# The fixes it had for the guest before go, those for this one come.
touch "$tree/applied"
while read -r one; do
    patch -s -F3 -R -p1 -d "$tree" <"$here/fixes/$one.patch" >>"$log"
done < <(tac "$tree/applied")
: >"$tree/applied"
apply() {
    # All of it or nothing. The lines around a change may be others in 6.6; of
    # the first in fixes.txt they are 6.6's here.
    patch -s -F3 --dry-run -p1 -d "$tree" <"$here/fixes/$1.patch" >>"$log" || return 1
    patch -s -F3 -p1 -d "$tree" <"$here/fixes/$1.patch"
    echo "$1" >>"$tree/applied"
}
if [[ "$commit" != release && "$commit" != current ]]; then
    grep -q "^$commit " "$here/fixes.txt"
    while read -r one _; do
        apply "$one"
        [[ "$one" != "$commit" ]] || break
    done <"$here/fixes.txt"
fi
[[ -z "$fix" ]] || apply "$fix"
"${make[@]}" -j"$(nproc)" vmlinux >>"$log" 2>&1
cp "$tree/vmlinux" "$output"
