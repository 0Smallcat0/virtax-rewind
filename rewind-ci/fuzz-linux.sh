#!/bin/bash
# A file system of Linux under the fuzzer: an input is a disk, which the kernel
# mounts and reads. FILTER is "linux", then words of the form key=value:
#   of=squashfs   or iso9660, erofs, ufs, minix, cramfs, romfs, qnx4, qnx6, partitions
#   reset=rewind  or lazy, start; rewind+start runs one and then the other on
#                 the same runner, the second for no more inputs than the first
#   seed=1 seconds=600 executions=...
#   longer=...    the seconds of the campaigns after the first
#   at=current    mainline as of the commit below, and not 6.6
#   gather=128    ask for the pages written after so many inputs at most
#   exits=no      do not count and time the exits to KVM, which costs a little
#   say=1         write what the campaigns said as recordings too (at 6.6 only)
#   beside=4      so many campaigns at once, of this seed and those after it, in
#                 one way and with exits=no, for whose an exit is cannot be told
#   check=1       only run the samples and compare rewinds with starts
set -euo pipefail
source rewind-ci/fuzz/common.sh
current=ec4bfec84a86f7dc056c3d44d7bf27e394e2c2d7
release=6.6 checksum=d926a06c63dd8ac7df3f86ee1ffc2ce2a3b81a2d168484e76b5b389aba8e56d0
of=squashfs at=release reset=rewind seed=1 seconds=600 executions='' check='' longer='' gather='' say='' exits=yes beside=1
for word in ${FILTER#linux}; do
    [[ "$word" =~ ^(of|at|reset|seed|seconds|executions|check|longer|gather|say|exits|beside)=[a-z0-9+-]+$ ]] || { echo "not a word it knows: $word"; exit 1; }
    declare "$word"
done
[[ "$exits" == yes && "$beside" == 1 ]] || exits=''
source rewind-ci/fuzz/sealed.sh

[[ "$beside" == 1 || "$reset" != *+* ]] || { echo "one way at a time for several campaigns at once"; exit 1; }
[[ "$of" == squashfs || "$at" == current ]] || { echo "only squashfs has a list of fixes for 6.6"; exit 1; }
sudo apt-get install -y -q flex bison bc libelf-dev squashfs-tools xorriso erofs-utils attr makefs genromfs util-linux-extra >/dev/null
linux="$build/linux"
mkdir -p "$linux"/{release,current}
fetch() { curl -fsSL --retry 5 -o "$1" "$2"; }
fetch "$linux/release.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$release.tar.xz" &
# GitHub gives out no archive when too many ask.
curl -fsSL --retry 2 -o "$linux/current.tar.gz" "https://codeload.github.com/torvalds/linux/tar.gz/$current" || {
    git init -q "$linux/source"
    git -C "$linux/source" fetch -q --depth 1 https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git "$current" ||
        git -C "$linux/source" fetch -q --depth 1 https://github.com/torvalds/linux.git "$current"
    git -C "$linux/source" archive --format=tar.gz --prefix=linux/ -o "$linux/current.tar.gz" FETCH_HEAD
    rm -rf "$linux/source"
}
wait $!
echo "$checksum  $linux/release.tar.xz" | sha256sum -c -
tar -xJf "$linux/release.tar.xz" -C "$linux/release" --strip-components=1 &
tar -xzf "$linux/current.tar.gz" -C "$linux/current" --strip-components=1
wait $!
"$compiler" --version | head -1
export CC="$compiler" OF="$of"
declare -A guests
for name in $([[ "$of" != squashfs ]] || echo release) current; do
    guests[$name]="$build/linux-$name"
    bash rewind-ci/fuzz/linux/guest.sh "$linux" "$name" "${guests[$name]}"
    size "${guests[$name]}"
    cp "$linux/$name/.config" "$out/$name.config"
    nm -n "${guests[$name]}" >"$private/$name.symbols"
done
bash rewind-ci/fuzz/linux/samples.sh "$build/samples" "$of"
prepare

# The page at 2 MiB is where fuzz.c leaves its mail for the host.
machine=(--memory 128 --linux "memmap=4K\$0x200000 loglevel=4 kasan.fault=panic rcupdate.rcu_cpu_stall_suppress=1")
booted=(--guest "${guests[$at]}" "${machine[@]}")
samples "$build/samples" "${booted[@]}"
inputs=("${booted[@]}" --seeds "$build/samples" --same-length)
if [[ -n "$check" ]]; then
    compared "${inputs[@]}" --seed "$seed"
    seconds=60
fi
names=()
for way in ${reset//+/ }; do
    running=()
    for of_seed in $(seq "$seed" "$((seed + beside - 1))"); do
        name="linux-$at-$way-$of_seed"
        names+=("$name")
        campaign "$name" "${inputs[@]}" --seed "$of_seed" --reset "$way" &
        running+=("$!")
    done
    for one in "${running[@]}"; do wait "$one"; done
    seconds=${longer:-$seconds}
    executions=$(awk -F, 'NR == 2 { print $3 }' "$out/$name.csv")
done
awk 'NR == 1 || FNR == 2' "$out"/linux-*.csv >"$out/campaign.csv"
if [[ "$at" == release ]]; then
    { echo release; cut -d' ' -f1 rewind-ci/fuzz/linux/fixes.txt; echo current; } >"$build/commits"
    python3 -I rewind-ci/fuzz/attribute.py rewind-ci/fuzz/linux "$linux" "$build/commits" "$fuzzer" "$private" "$out" "${names[@]}" -- "${machine[@]}"
    [[ -z "$say" ]] || python3 -I rewind-ci/fuzz/cast.py "$private" "$out" "${names[@]}"
else
    for name in "${names[@]}"; do again "$name" "${booted[@]}"; done
fi
quiet
