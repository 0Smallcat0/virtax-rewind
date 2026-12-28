#!/bin/bash
# samples.sh DIRECTORY: valid squashfs images as mksquashfs makes them, one
# for each thing the format can hold. The inodes and directories of most are
# not compressed, so that a change to a byte is a change to a field.
set -euo pipefail
samples=$1
work=$(mktemp -d)
mkdir -p "$samples" "$work/tree/directory/deeper"
cd "$work"
# image NAME SOURCE OPTIONS
image() {
    local name=$1 source=$2
    shift 2
    mksquashfs "$source" "$samples/$name" -quiet -no-progress -nopad -all-root -all-time 0 -mkfs-time 0 "$@"
}
plain=(-noI -noF -noX)
echo "a small file" >tree/small
seq 1 1500 >tree/blocks
echo "another" >tree/directory/file
echo "deeper" >tree/directory/deeper/file
ln -s directory/file tree/link
image files tree "${plain[@]}" -b 4096
image no-fragments tree "${plain[@]}" -b 4096 -no-fragments
image no-exports tree "${plain[@]}" -no-exports
image compressed tree -b 4096
ln tree/small tree/directory/again
image linked tree "${plain[@]}" -b 4096
mkdir nodes
echo "a file" >nodes/file
image nodes nodes "${plain[@]}" -p "character c 600 0 0 1 3" -p "block b 600 0 0 7 0" -p "pipe i 600 0 0 f" -p "socket i 600 0 0 s"
mkdir attributes
echo "a file" >attributes/file
image attributes attributes "${plain[@]}" -p "file x user.first=value" -p "file x user.second=a longer value of the second" -p "/ x trusted.third=root"
mkdir sparse
truncate -s 40000 sparse/file
echo end >>sparse/file
image sparse sparse "${plain[@]}" -b 4096
mkdir empty
image empty empty "${plain[@]}"
mkdir names
for name in $(seq 100 160); do : >"names/$name"; done
image names names "${plain[@]}"
rm -rf "$work"
ls -l "$samples"
