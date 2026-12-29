#!/bin/bash
# The fuzzer on the module of this tree. FILTER names the parts to run, all of
# them without it; ROUNDS is the number of seeds of the planted bug's campaigns.
set -euo pipefail
source rewind-ci/fuzz/common.sh

# guest NAME FLAGS SOURCES: the target's sources are built with counters on
# their edges, the kit without.
guest() {
    local name=$1 flags=$2 source objects=()
    shift 2
    mkdir -p "$build/$name.o"
    for source in rewind-ci/fuzz/start.S rewind-ci/fuzz/kit.c; do
        "$compiler" "${common[@]}" -c "$source" -o "$build/$name.o/$(basename "$source").o"
        objects+=("$build/$name.o/$(basename "$source").o")
    done
    for source in "$@"; do
        # shellcheck disable=SC2086 # FLAGS is words
        "$compiler" "${common[@]}" "${counted[@]}" $flags -c "$source" -o "$build/$name.o/$(basename "$source").o"
        objects+=("$build/$name.o/$(basename "$source").o")
    done
    link "$build/$name" "${objects[@]}"
    readelf -lS "$build/$name" >"$out/$name.txt"
}
# fuzz NAME ARGUMENTS: one campaign; its files are kept under its name.
fuzz() {
    local name=$1
    shift
    sudo timeout 1500 "$fuzzer" --out "$out/$name" "$@" >"$out/$name.log" 2>&1 || {
        echo "FAILED $name"
        tail -20 "$out/$name.log" | cut -c1-600
        failed="$failed $name"
        return 0
    }
    sudo chown -R "$USER" "$out/$name"
    sed "s|^|$name |" "$out/$name.log" | cut -c1-600
}
failed=
wanted() { [[ -z "${FILTER:-}" || " $FILTER " == *" $1 "* ]]; }

"$compiler" --version | head -1
guest planted "" rewind-ci/fuzz/planted.c
guest ring -DRING rewind-ci/fuzz/planted.c

prepare

if wanted first; then
    cargo test --locked "${fast[@]}" -p virtax-vmm --bin virtax-fuzz
    fuzz compare --guest "$build/planted" --reset compare --executions 1000
    fuzz compare-lazy --guest "$build/planted" --reset compare-lazy --executions 3000
    grep -q '^compared .* without_rewind=[1-9]' "$out/compare-lazy.log" || failed="$failed kept"
    fuzz first-rewind --guest "$build/planted" --seconds 90 --until-crash
    fuzz first-exits --guest "$build/planted" --seconds 10 --exits
    grep -q '^exits why=' "$out/first-exits.log" || failed="$failed exits"
    fuzz first-lazy --guest "$build/planted" --reset lazy --seconds 60 --until-crash
    fuzz first-start --guest "$build/planted" --reset start --seconds 10
    for guest in planted ring; do
        fuzz "first-keep-$guest" --guest "$build/$guest" --reset keep --seconds 10
        fuzz "first-lazy-$guest" --guest "$build/$guest" --reset lazy --seconds 10
    done
    # Without the count of the pages there, those written and not yet kept stay
    # as they are; the comparison has to see that.
    kept=worker/vmm/src/vm/kept.rs
    sed -i 's/held == Some(self.pages.len() as u64)/held.is_some()/' "$kept"
    if git diff --quiet -- "$kept"; then
        echo "no-count changes nothing"
        failed="$failed no-count"
    else
        sound=$fuzzer
        fuzzer=$(built)
        if sudo timeout 600 "$fuzzer" --out "$out/no-count" --guest "$build/planted" --reset compare --executions 100 >"$out/no-count.log" 2>&1 ||
            ! grep -m1 -E '^execution [0-9]+: ' "$out/no-count.log"; then
            tail -5 "$out/no-count.log" | cut -c1-600
            echo "SURVIVED no-count"
            failed="$failed no-count"
        else
            echo "KILLED no-count"
            sudo chown -R "$USER" "$out/no-count"
        fi
        git restore -- "$kept"
        fuzzer=$sound
        [[ "$(built)" == "$sound" ]]
    fi
fi

# The planted bug, each way with the same seeds. A rewind and a start give the
# same answers, so that a seed finds the bug at the same execution with both.
if wanted seeds; then
    rounds=$(seq "${ROUNDS:-1}")
    for guest in planted ring; do
        for seed in $rounds; do
            common_flags=(--guest "$build/$guest" --seed "$seed" --rows 1000)
            fuzz "$guest-rewind-$seed" "${common_flags[@]}" --reset rewind --seconds 90 --until-crash
            fuzz "$guest-lazy-$seed" "${common_flags[@]}" --reset lazy --seconds 90 --until-crash
            fuzz "$guest-start-$seed" "${common_flags[@]}" --reset start --seconds 10
            fuzz "$guest-keep-$seed" "${common_flags[@]}" --reset keep --seconds 10
            [[ "$guest" != planted ]] ||
                fuzz "$guest-blind-$seed" "${common_flags[@]}" --reset lazy --blind --seconds 10
        done
    done
    # One seed to its end by starts as well: the one that needs the fewest.
    seed=$(awk '/^campaign/ { for (i = 2; i <= NF; i++) { split($i, a, "="); v[a[1]] = a[2] }
        if (v["found_execution"] != "none") print v["found_execution"], v["seed"] }' "$out"/planted-rewind-*.log | sort -n | awk 'NR == 1 { print $2 }')
    if [[ -n "$seed" ]]; then
        fuzz "planted-start-end-$seed" --guest "$build/planted" --seed "$seed" --rows 1000 --reset start --seconds 1300 --until-crash
    else
        failed="$failed planted"
    fi
fi

# Every campaign of the run in one table.
awk '/^campaign/ {
    name = FILENAME; sub(".*/", "", name); sub("[.]log$", "", name)
    head = "name"; row = name
    for (i = 2; i <= NF; i++) { split($i, a, "="); head = head "," a[1]; row = row "," a[2] }
    if (!n++) print head
    print row
}' "$out"/*.log >"$out/campaigns.csv"
# A campaign that ran until it finds the bug has to find it, and rewinds of both
# kinds and starts must agree on when a seed does.
awk -F, 'NR > 1 && $1 ~ /^(first-(rewind|lazy)|(planted|ring)-(rewind|lazy|start-end)-[0-9]+)$/ && $8 == "none" {
    print $1 ": found nothing"; bad = 1
} END { exit bad }' "$out/campaigns.csv" || failed="$failed found"
awk -F, 'NR > 1 && $2 != "keep" && $3 == "false" && $8 != "none" {
    split($1, a, "-"); key = a[1] " seed " $4
    if (key in at && at[key] != $8) { print key ": found at " at[key] " and " $8; bad = 1 }
    at[key] = $8
} END { exit bad }' "$out/campaigns.csv" || failed="$failed agreement"

quiet
test -z "$failed"
