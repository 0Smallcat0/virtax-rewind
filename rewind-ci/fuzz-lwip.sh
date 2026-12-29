#!/bin/bash
# lwIP under the fuzzer. FILTER is "lwip", then words of the form key=value:
#   at=release    lwIP 2.2.1, whose later mended bugs are to be found (as is)
#   at=current    lwIP as of the commit below
#   reset=rewind  or lazy, start; rewind+start runs one and then the other on
#                 the same runner, the second for no more inputs than the first
#   seed=1 seconds=600 executions=... before=1 (the point behind a handshake)
#   longer=...    the seconds of the campaigns after the first
#   gather=128    ask for the pages written after so many inputs at most
#   exits=no      do not count and time the exits to KVM, which costs a little
#   check=1       only build, run the samples and compare rewinds with starts
set -euo pipefail
source rewind-ci/fuzz/common.sh
release=77dcd25a72509eb83f72b033d219b1d40cd8eb95
current=af676ca4fc19cdd4f2950a0ec3c8c2828ee7ef75
at=release reset=rewind seed=1 seconds=600 executions='' before='' check='' longer='' gather='' say='' exits=yes
for word in ${FILTER#lwip}; do
    [[ "$word" =~ ^(at|reset|seed|seconds|executions|before|check|longer|gather|exits)=[a-z0-9+-]+$ ]] || { echo "not a word it knows: $word"; exit 1; }
    declare "$word"
done
[[ "$exits" == yes ]] || exits=''
source rewind-ci/fuzz/sealed.sh

git clone -q --no-checkout https://github.com/lwip-tcpip/lwip.git "$build/lwip"
"$compiler" --version | head -1
declare -A guests
for name in release current; do
    guests[$name]="$build/lwip-$name"
    bash rewind-ci/fuzz/lwip/guest.sh "$build/lwip" "${!name}" "${guests[$name]}"
    size "${guests[$name]}"
    nm -n "${guests[$name]}" >"$private/$name.symbols"
done
git -C "$build/lwip" archive "$release" test/fuzz/inputs | tar -x -C "$build"
python3 rewind-ci/fuzz/lwip/seeds.py "$build/samples" "$build/test/fuzz/inputs"
prepare

guest="${guests[$at]}"
kind=seeds point=()
[[ -z "$before" ]] || kind=after point=(--before "$build/samples/before")
samples "$build/samples/$kind" --guest "$guest" "${point[@]}"

inputs=(--guest "$guest" --seeds "$build/samples/$kind" "${point[@]}" --words "$build/samples/words" --frames --seed "$seed")
if [[ -n "$check" ]]; then
    compared "${inputs[@]}"
    seconds=60
fi
names=()
for way in ${reset//+/ }; do
    name="lwip-$at-$way-$seed${before:+-behind}"
    names+=("$name")
    campaign "$name" "${inputs[@]}" --reset "$way"
    seconds=${longer:-$seconds}
    executions=$(awk -F, 'NR == 2 { print $3 }' "$out/$name.csv")
done
awk 'NR == 1 || FNR == 2' "$out"/lwip-*.csv >"$out/campaign.csv"
if [[ "$at" == release ]]; then
    { echo "$release"; git -C "$build/lwip" rev-list --reverse --first-parent "$release..$current" -- src; } >"$build/commits"
    python3 -I rewind-ci/fuzz/attribute.py rewind-ci/fuzz/lwip "$build/lwip" "$build/commits" "$fuzzer" "$private" "$out" "${names[@]}"
else
    for name in "${names[@]}"; do again "$name" --guest "$guest" "${point[@]}"; done
fi
quiet
