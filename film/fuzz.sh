#!/bin/bash
# Records the fuzzer until it finds one bug of Linux 6.6 that is public and
# mended, by rewinding and then by starting, with one seed on one runner.
# A seed is taken when its first crash is that bug: the seeds of FILTER are
# tried in turn. What else crashed stays sealed, as in the fuzzer's own proof.
set -euo pipefail
fix=be383effaee3d89034f0828038f95065b518772e
seeds=${FILTER:-2 1 3 4 5 6 7 8}
# The setup of the fuzzer's proof, up to its first campaign.
FILTER="linux seconds=90"
source <(sed '/^if \[\[ -n "\$check"/,$d' rewind-ci/fuzz-linux.sh)

# watched NAME SEED SECONDS WAY TITLE: one campaign on a terminal of its own.
watched() {
    cat >"$private/$1.sh" <<END
exec sudo "$fuzzer" --out "$private/$1" $(printf '%q ' "${booted[@]}") \\
    --seeds "$build/samples" --same-length --seed $2 --seconds $3 --reset $4 \\
    --until-crash --show "$5" >"$private/$1.log"
END
    cat >"$private/$1.py" <<END
terminals = {"$4": ("bash $private/$1.sh; echo ended", 30, 12)}
steps = [("$4", "start"), ("$4", "wait", "ended", $3 + 120)]
END
    python3 film/record.py "$private/$1.py" "$private/fuzz" || return 1
    sudo chown -R "$USER" "$private"
}
names=()
for seed in $seeds; do
    watched "rewind-$seed" "$seed" 90 rewind "rewind in place"
    names+=("rewind-$seed")
done
{ echo release; cut -d' ' -f1 rewind-ci/fuzz/linux/fixes.txt; echo current; } >"$build/commits"
found() {
    rm -rf "$private/inputs"
    python3 -I rewind-ci/fuzz/attribute.py rewind-ci/fuzz/linux "$linux" "$build/commits" "$fuzzer" "$private" "$out" "$@" -- "${machine[@]}"
}
found "${names[@]}"
cp "$out/bugs.csv" "$out/seeds.csv"
for seed in $seeds none; do
    # Starting has to come as far in the time there is.
    awk -F, -v name="rewind-$seed" -v fix="$fix" '$1 == name && $2 < 20000 && index($0, fix) { found = 1 } END { exit !found }' "$out/seeds.csv" && break
done
[[ "$seed" != none ]] || { echo "no seed finds it first"; exit 1; }
echo "seed $seed"
# Both again, one after the other, so that nothing lies between them.
rm -rf "$private/rewind-$seed" "$private"/fuzz-*
watched "rewind-$seed" "$seed" 90 rewind "rewind in place"
watched "start-$seed" "$seed" 1500 start "a machine started"
found "rewind-$seed" "start-$seed"
cat "$out/bugs.csv"
[[ $(grep -c "$fix" "$out/bugs.csv") -eq 2 ]] || { echo "not the same bug both ways"; exit 1; }
cp "$private"/fuzz-*.cast "$out/"
quiet
