#!/bin/bash
# The squashfs of Linux 6.6 under the fuzzer: an input is a disk, which the
# kernel mounts and reads. FILTER is "linux", then words of the form key=value:
#   reset=rewind  or lazy, start; rewind+start runs one and then the other on
#                 the same runner, the second for no more inputs than the first
#   seed=1 seconds=600 executions=...
#   longer=...    the seconds of the campaigns after the first
#   check=1       only run the samples and compare rewinds with starts
set -euo pipefail
source rewind-ci/fuzz/common.sh
release=6.6 checksum=d926a06c63dd8ac7df3f86ee1ffc2ce2a3b81a2d168484e76b5b389aba8e56d0
reset=rewind seed=1 seconds=600 executions='' check='' longer=''
for word in ${FILTER#linux}; do
    [[ "$word" =~ ^(reset|seed|seconds|executions|check|longer)=[a-z0-9+-]+$ ]] || { echo "not a word it knows: $word"; exit 1; }
    declare "$word"
done
source rewind-ci/fuzz/sealed.sh

sudo apt-get install -y -q flex bison bc libelf-dev squashfs-tools >/dev/null
curl -fsSL --retry 5 -o "$build/linux.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$release.tar.xz"
echo "$checksum  $build/linux.tar.xz" | sha256sum -c -
tar -xJf "$build/linux.tar.xz" -C "$build"
guest="$build/linux"
"$compiler" --version | head -1
CC="$compiler" bash rewind-ci/fuzz/linux/guest.sh "$build/linux-$release" "$guest"
size "$guest"
cp "$build/linux-$release/.config" "$out/linux.config"
nm -n "$guest" >"$out/linux.symbols"
bash rewind-ci/fuzz/linux/samples.sh "$build/samples"
prepare

# The kernel is linked at its physical address plus this.
mail=$(printf '%x' $((0x$(nm "$guest" | awk '$3 == "fuzz_mail" { print $1 }') - 0xffffffff80000000)))
linux=(--guest "$guest" --memory 128 --mail "$mail"
    --linux "loglevel=4 kasan.fault=panic rcupdate.rcu_cpu_stall_suppress=1")
samples "$build/samples" "${linux[@]}"
inputs=("${linux[@]}" --seeds "$build/samples" --same-length --seed "$seed")
if [[ -n "$check" ]]; then
    compared "${inputs[@]}"
    seconds=60
fi
for way in ${reset//+/ }; do
    name="linux-$way-$seed"
    campaign "$name" "${inputs[@]}" --reset "$way"
    seconds=${longer:-$seconds}
    executions=$(awk -F, 'NR == 2 { print $3 }' "$out/$name.csv")
done
awk 'NR == 1 || FNR == 2' "$out"/linux-*.csv >"$out/campaign.csv"
quiet
