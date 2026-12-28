#!/bin/bash
# lwIP under the fuzzer. FILTER is "lwip", then words of the form key=value:
#   at=release    lwIP 2.2.1, whose later mended bugs are to be found (as is)
#   at=current    lwIP as of the commit below
#   reset=rewind  or lazy, start; rewind+start runs one and then the other on
#                 the same runner, the second for no more inputs than the first
#   seed=1 seconds=600 executions=... before=1 (the point behind a handshake)
#   longer=...    the seconds of the campaigns after the first
#   check=1       only build, run the samples and compare rewinds with starts
#
# This log and the results are public, and a crash may be a bug nobody knows.
# What is public of a campaign is how much it ran and which bugs it found that
# a public commit has mended. All else is kept sealed: private.cms is written
# by every run, whatever it found.
set -euo pipefail
source rewind-ci/fuzz/common.sh
release=77dcd25a72509eb83f72b033d219b1d40cd8eb95
current=af676ca4fc19cdd4f2950a0ec3c8c2828ee7ef75
at=release reset=rewind seed=1 seconds=600 executions='' before='' check='' longer=''
for word in ${FILTER#lwip}; do
    [[ "$word" =~ ^(at|reset|seed|seconds|executions|before|check|longer)=[a-z0-9+-]+$ ]] || { echo "not a word it knows: $word"; exit 1; }
    declare "$word"
done
private="$RUNNER_TEMP/private"
mkdir -p "$private"
seal() {
    sudo chown -R "$USER" "$private"
    find "$private" -name '*.o' -prune -exec rm -rf {} +
    tar -cJ -C "$private" . | openssl cms -encrypt -binary -stream -aes256 -outform DER -out "$out/private.cms" rewind-ci/fuzz/lwip/private.pem
}
trap seal EXIT

git clone -q --no-checkout https://github.com/lwip-tcpip/lwip.git "$build/lwip"
"$compiler" --version | head -1
declare -A guests
for name in release current; do
    guests[$name]="$build/lwip-$name"
    bash rewind-ci/fuzz/lwip/guest.sh "$build/lwip" "${!name}" "${guests[$name]}"
    size "${guests[$name]}"
done
git -C "$build/lwip" archive "$release" test/fuzz/inputs | tar -x -C "$build"
python3 rewind-ci/fuzz/lwip/seeds.py "$build/samples" "$build/test/fuzz/inputs"
prepare

guest="${guests[$at]}"
run() {
    local name=$1 most=$2
    shift 2
    sudo timeout "$most" "$fuzzer" --out "$private/$name" "$@" >"$private/$name.log" 2>&1 || {
        echo "FAILED $name; the words are with the private results"
        return 1
    }
    sudo chown -R "$USER" "$private/$name"
}
# The samples are what lwIP has to take without harm.
kind=seeds point=()
[[ -z "$before" ]] || kind=after point=(--before "$build/samples/before")
run samples 300 --guest "$guest" --reset replay --seeds "$build/samples/$kind" "${point[@]}"
echo "samples: $(grep -c 'ended=done' "$private/samples.log") of $(find "$build/samples/$kind" -type f | wc -l) run to their end"
! grep -qv 'ended=done' "$private/samples.log" || { echo "FAILED samples"; exit 1; }

inputs=(--guest "$guest" --seeds "$build/samples/$kind" "${point[@]}" --words "$build/samples/words" --frames --seed "$seed")
if [[ -n "$check" ]]; then
    cargo test --locked "${fast[@]}" -p virtax-vmm --bin virtax-fuzz
    run compare 600 "${inputs[@]}" --reset compare --executions 2000 --seconds 500
    run compare-lazy 600 "${inputs[@]}" --reset compare-lazy --executions 2000 --seconds 500
    sed 's/^/lwip: /' "$private"/compare*.log
    seconds=60
fi
names=()
for way in ${reset//+/ }; do
    name="lwip-$at-$way-$seed${before:+-behind}"
    names+=("$name")
    run "$name" "$((seconds + 600))" "${inputs[@]}" --reset "$way" --seconds "$seconds" ${executions:+--executions "$executions"}
    # Only these numbers: whether it crashed or hung is not for this log.
    awk -v name="$name" '/^campaign/ {
        for (i = 2; i <= NF; i++) { split($i, a, "="); v[a[1]] = a[2] }
        n = split("seed executions seconds per_second edges of corpus back_us run_us clear_us pages copied", keys, " ")
        head = "name"; row = name
        for (i = 1; i <= n; i++) { head = head "," keys[i]; row = row "," v[keys[i]] }
        print head; print row
    }' "$private/$name.log" >"$out/$name.csv"
    cat "$out/$name.csv"
    seconds=${longer:-$seconds}
    executions=$(awk -F, 'NR == 2 { print $3 }' "$out/$name.csv")
done
awk 'NR == 1 || FNR == 2' "$out"/lwip-*.csv >"$out/campaign.csv"
if [[ "$at" == release ]]; then
    python3 -I rewind-ci/fuzz/lwip/attribute.py "$build/lwip" "$release" "$current" "$fuzzer" "$private" "$out" "${names[@]}"
fi
quiet
