#!/bin/bash
# samples.sh DIRECTORY [KIND]: valid images as the tools of each file system
# make them, one for each thing the format can hold. Where a part can be left
# not compressed it mostly is, so that a change to a byte is one to a field.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
samples=$1 of=${2:-squashfs}
work=$(mktemp -d)
mkdir -p "$samples" "$work/tree/directory/deeper"
cd "$work"
echo "a small file" >tree/small
seq 1 5000 >tree/blocks
echo "another" >tree/directory/file
echo "deeper" >tree/directory/deeper/file
ln -s directory/file tree/link

case "$of" in
squashfs)
    # image NAME SOURCE OPTIONS
    image() {
        local name=$1 source=$2
        shift 2
        mksquashfs "$source" "$samples/$name" -quiet -no-progress -nopad -all-root -all-time 0 -mkfs-time 0 "$@"
    }
    plain=(-noI -noF -noX -b 16384)
    image files tree "${plain[@]}"
    image no-fragments tree "${plain[@]}" -no-fragments
    image no-exports tree "${plain[@]}" -no-exports
    image compressed tree -b 4096
    ln tree/small tree/directory/again
    image linked tree "${plain[@]}"
    mkdir nodes
    echo "a file" >nodes/file
    image nodes nodes "${plain[@]}" -p "character c 600 0 0 1 3" -p "block b 600 0 0 7 0" -p "pipe i 600 0 0 f" -p "socket i 600 0 0 s"
    mkdir attributes
    echo "a file" >attributes/file
    image attributes attributes "${plain[@]}" -p "file x user.first=value" -p "file x user.second=a longer value of the second" -p "/ x trusted.third=root"
    mkdir sparse
    truncate -s 40000 sparse/file
    echo end >>sparse/file
    image sparse sparse "${plain[@]}"
    mkdir empty
    image empty empty "${plain[@]}"
    mkdir names
    for name in $(seq 100 160); do : >"names/$name"; done
    image names names "${plain[@]}"
    ;;
iso9660)
    # The first 32 KiB belong to no file system, and an input is what follows.
    image() {
        local name=$1 source=$2
        shift 2
        xorriso -as mkisofs -quiet -no-pad "$@" -o whole "$source"
        tail -c +32769 whole >"$samples/$name"
        test "$(stat -c %s "$samples/$name")" -le 65536
    }
    truncate -s 6000 tree/blocks
    image plain tree
    image rock tree -R
    image joliet tree -J
    image both tree -R -J -iso-level 3
    # Rock Ridge moves a directory that lies too deep and points to it.
    mkdir -p deep/1/2/3/4/5/6/7/8
    echo "deep" >deep/1/2/3/4/5/6/7/8/file
    image deep deep -R
    ln -s ../../a/very/long/target/of/a/link/../with/dots tree/far
    mkfifo tree/pipe
    image links tree -R
    mkdir long
    for name in $(seq 100 120); do : >"long/a-name-that-does-not-fit-into-one-record-of-the-directory-$name"; done
    image long long -R
    # Files that were deflated in blocks beforehand, as mkzftree does it.
    mkdir squeezed
    python3 - tree/blocks squeezed/blocks <<'PY'
import struct, sys, zlib
data, size = open(sys.argv[1], "rb").read(), 1 << 15
blocks = [zlib.compress(data[at : at + size], 9) for at in range(0, len(data), size)]
at = [16 + 4 * (len(blocks) + 1)]
for block in blocks:
    at.append(at[-1] + len(block))
with open(sys.argv[2], "wb") as file:
    file.write(bytes.fromhex("37e45396c9dbd607") + struct.pack("<IBBH", len(data), 4, 15, 0))
    file.write(struct.pack(f"<{len(at)}I", *at) + b"".join(blocks))
PY
    image squeezed squeezed -R -z
    grep -q ZF "$samples/squeezed"
    ;;
erofs)
    image() {
        local name=$1 source=$2
        shift 2
        mkfs.erofs --quiet -T0 -U 00000000-0000-0000-0000-000000000000 --all-root "$@" "$samples/$name" "$source"
        # Without the checksum of the superblock, as a flag says, which is the
        # lowest of the word at 1032.
        python3 - "$samples/$name" <<'PY'
import sys
with open(sys.argv[1], "r+b") as image:
    image.seek(1032)
    flags = image.read(1)[0]
    image.seek(1032)
    image.write(bytes([flags & ~1]))
PY
        test "$(stat -c %s "$samples/$name")" -le 65536
    }
    image files tree
    image extended tree -E force-inode-extended
    image compact tree -E force-inode-compact
    image lz4 tree -zlz4
    image packed tree -zlz4 -E ztailpacking,fragments
    image deflate tree -zdeflate
    image lzma tree -zlzma
    image chunks tree --chunksize=4096
    image indexes tree --chunksize=4096 -E force-chunk-indexes
    image full tree -zlz4 -E legacy-compress
    image large tree -zlz4 -C16384
    cat tree/blocks tree/blocks >tree/twice
    image twice tree -zlz4 -E dedupe,all-fragments
    rm tree/twice
    # What came with later kernels, if the tools of this machine know it.
    later() {
        image "$@" 2>/dev/null || { rm -f "$samples/$1"; echo "mkfs.erofs does not make: $*"; }
    }
    later wide tree -E 48bit
    later extents tree -zlz4 -E 48bit
    later zstd tree -zzstd -E 48bit
    later zstd-large tree -zzstd -C16384
    later no-dots tree -E dot-omitted
    later box tree -zlz4 -m4096
    later box-zstd tree -zlz4 -m4096:zstd -E 48bit
    ln tree/small tree/directory/again
    mkfifo tree/pipe
    image nodes tree
    mkdir names
    for name in $(seq 100 160); do : >"names/$name"; done
    image names names
    mkdir attributes
    echo "a file" >attributes/file
    setfattr -n user.first -v value attributes/file
    setfattr -n user.second -v "a longer value of the second" attributes/file
    cp -a attributes/file attributes/other
    image attributes attributes -x 2
    image shared attributes -x 1
    later filter attributes -x 1 -E xattr-name-filter
    ;;
ufs)
    # The old format, whose superblock is in the first 64 KiB, in both orders of
    # the bytes. Little room is left for files: they are few and small.
    image() {
        local name=$1 source=$2
        shift 2
        makefs -t ffs -s 65536 "$@" "$samples/$name" "$source" >/dev/null
    }
    small=version=1,bsize=4096,fsize=512,minfree=0,optimization=space,density=2048
    whole=version=1,bsize=4096,fsize=4096,minfree=0,density=8192
    truncate -s 5000 tree/blocks
    image files tree -B little -o "$small"
    image big tree -B big -o "$small"
    mkdir few
    echo "a small file" >few/small
    image whole-blocks few -B little -o "$whole"
    ln tree/small tree/directory/again
    ln -s "$(printf 'a/long/target/%.0s' 1 2 3 4 5 6 7 8)" tree/far
    mkfifo tree/pipe
    image nodes tree -B little -o "$small"
    mkdir names
    for name in $(seq 100 120); do ln -s to "names/a-longer-name-$name"; done
    image names names -B little -o "$small"
    ;;
minix)
    for kind in 1-14 1-30 2-14 2-30 3-60; do
        python3 "$here/minix.py" "$samples/version-$kind" "${kind%-*}" "${kind#*-}"
    done
    ;;
qnx4)
    for kind in plain extents; do
        python3 "$here/qnx4.py" "$samples/$kind" "$kind"
    done
    ;;
qnx6)
    for kind in 512-little-0 512-big-0 1024-little-1 2048-big-0; do
        # shellcheck disable=SC2086 # KIND is three words
        python3 "$here/qnx6.py" "$samples/$kind" ${kind//-/ }
    done
    ;;
cramfs)
    image() {
        local name=$1 source=$2
        shift 2
        mkfs.cramfs "$@" "$source" "$samples/$name" >/dev/null
    }
    image files tree
    image named tree -n fuzz -e 7
    truncate -s 40000 tree/sparse
    echo end >>tree/sparse
    image holes tree -z
    mkfifo tree/pipe
    image padded tree -p
    mkdir names
    for name in $(seq 100 160); do : >"names/$name"; done
    image names names
    ;;
romfs)
    image() { genromfs -f "$samples/$1" -d "$2" -V fuzz "${@:3}"; }
    truncate -s 6000 tree/blocks
    image files tree
    image aligned tree -a 1024
    ln tree/small tree/directory/again
    mkfifo tree/pipe
    image nodes tree
    mkdir names
    for name in $(seq 100 160); do : >"names/a-longer-name-$name"; done
    image names names
    ;;
partitions)
    python3 "$here/partitions.py" "$samples"
    ;;
esac
rm -rf "$work"
! find "$samples" -type f -size +64k | grep . || exit 1
ls -l "$samples"
