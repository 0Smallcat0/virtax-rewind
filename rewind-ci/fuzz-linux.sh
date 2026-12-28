#!/bin/bash
# The squashfs of Linux 6.6 under the fuzzer: an input is a disk, which the
# kernel mounts and reads. FILTER is "linux", then words of the form key=value:
#   reset=rewind  or lazy, start; rewind+start runs one and then the other on
#                 the same runner, the second for no more inputs than the first
#   seed=1 seconds=600 executions=...
#   longer=...    the seconds of the campaigns after the first
#   at=current    mainline as of the commit below, and not 6.6
#   check=1       only run the samples and compare rewinds with starts
set -euo pipefail
source rewind-ci/fuzz/common.sh
current=ec4bfec84a86f7dc056c3d44d7bf27e394e2c2d7
release=6.6 checksum=d926a06c63dd8ac7df3f86ee1ffc2ce2a3b81a2d168484e76b5b389aba8e56d0
at=release reset=rewind seed=1 seconds=600 executions='' check='' longer=''
for word in ${FILTER#linux}; do
    [[ "$word" =~ ^(at|reset|seed|seconds|executions|check|longer)=[a-z0-9+-]+$ ]] || { echo "not a word it knows: $word"; exit 1; }
    declare "$word"
done
source rewind-ci/fuzz/sealed.sh

sudo apt-get install -y -q flex bison bc libelf-dev squashfs-tools >/dev/null
linux="$build/linux"
mkdir -p "$linux"/{release,current,fixes}
fetch() { curl -fsSL --retry 5 -o "$1" "$2"; }
fetch "$linux/release.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$release.tar.xz" &
fetch "$linux/current.tar.gz" "https://codeload.github.com/torvalds/linux/tar.gz/$current"
wait $!
echo "$checksum  $linux/release.tar.xz" | sha256sum -c -
tar -xJf "$linux/release.tar.xz" -C "$linux/release" --strip-components=1 &
tar -xzf "$linux/current.tar.gz" -C "$linux/current" --strip-components=1
wait $!
while read -r fix _; do
    fetch "$linux/fixes/$fix.patch" "https://github.com/gregkh/linux/commit/$fix.patch"
done <rewind-ci/fuzz/linux/fixes.txt
"$compiler" --version | head -1
export CC="$compiler"
declare -A guests
for name in release current; do
    guests[$name]="$build/linux-$name"
    bash rewind-ci/fuzz/linux/guest.sh "$linux" "$name" "${guests[$name]}"
    size "${guests[$name]}"
    cp "$linux/$name/.config" "$out/$name.config"
    nm -n "${guests[$name]}" >"$private/$name.symbols"
done
bash rewind-ci/fuzz/linux/samples.sh "$build/samples"
prepare

# The page at 2 MiB is where fuzz.c leaves its mail for the host.
machine=(--memory 128 --linux "memmap=4K\$0x200000 loglevel=4 kasan.fault=panic rcupdate.rcu_cpu_stall_suppress=1")
linux=(--guest "${guests[$at]}" "${machine[@]}")
samples "$build/samples" "${linux[@]}"
inputs=("${linux[@]}" --seeds "$build/samples" --same-length --seed "$seed")
if [[ -n "$check" ]]; then
    compared "${inputs[@]}"
    seconds=60
fi
names=()
for way in ${reset//+/ }; do
    name="linux-$at-$way-$seed"
    names+=("$name")
    campaign "$name" "${inputs[@]}" --reset "$way"
    seconds=${longer:-$seconds}
    executions=$(awk -F, 'NR == 2 { print $3 }' "$out/$name.csv")
done
awk 'NR == 1 || FNR == 2' "$out"/linux-*.csv >"$out/campaign.csv"
if [[ "$at" == release ]]; then
    { echo release; cut -d' ' -f1 rewind-ci/fuzz/linux/fixes.txt; echo current; } >"$build/commits"
    python3 -I rewind-ci/fuzz/attribute.py rewind-ci/fuzz/linux "$linux" "$build/commits" "$fuzzer" "$private" "$out" "${names[@]}" -- "${machine[@]}"
fi
quiet
