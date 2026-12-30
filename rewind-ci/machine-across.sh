#!/bin/bash
# How long until a public port answers rightly again when a machine goes in
# place to a point of another machine, which began from the same point and has
# written other things since. Taking turns with that: the way back to a point
# of its own, and a new machine from the other's point, whose disks were copied
# before the clock runs. The more the two have written, the more is copied; the
# last row is as much disk as a machine takes in place. After every way the
# memory and the disk are read whole and compared.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-across.log") 2>&1
fail() { echo "FAILED: $*" >&2; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=30
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
coproc RIGHT { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/until-right.py"; }
right() { echo "$1 $2 $3" >&"${RIGHT[1]}"; read -r WHEN <&"${RIGHT[0]}"; [ "$WHEN" != none ]; }
inside() { timeout 120 vx machine exec "$1" -- sh -c "$2"; }
port_to() { vx port allocate "$RANGE" tcp --to "$1:eth0:8080" --json | id; }
address() { vx port get "$1" --json | jq -r '"\(.address) \(.port)"'; }

BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name first-boot --json | id)
DATA=$(vx disk create 512M --name first-data --json | id)
vx disk wait "$BOOT" >/dev/null
vx disk wait "$DATA" >/dev/null
A=$(vx machine create "$BOOT" --name web --cpus 2 --memory 1G --net "eth0=$NET" --block "data=$DATA" --json -- \
    sh -c 'mkdir -p /www && echo first >/www/index.html && exec httpd -f -p 8080 -h /www' | id)
vx machine wait "$A" running >/dev/null
AT=$(address "$(port_to "$A")")
# shellcheck disable=SC2086
right $AT first || fail "the machine does not answer"
D=$(inside "$A" 'for d in /sys/block/vd*; do [ "$(cat $d/size)" != 1048576 ] || echo "/dev/${d##*/}"; done')
[ "$(wc -w <<<"$D")" = 1 ] || fail "which disk is the second: $D"
FIRST=$(vx machine capture "$A" --name first --json | id)
vx point wait "$FIRST" >/dev/null

# copies POINT NAME: copies of its disks, in COPY_BOOT and COPY_DATA.
copies() {
    local said
    said=$(vx point get "$1" --json)
    COPY_BOOT=$(vx disk copy "$(jq -r '.disks[] | select(.name == "boot") | .disk' <<<"$said")" --name "$2-boot" --json | id)
    COPY_DATA=$(vx disk copy "$(jq -r '.disks[] | select(.name == "data") | .disk' <<<"$said")" --name "$2-data" --json | id)
    vx disk wait "$COPY_BOOT" >/dev/null
    vx disk wait "$COPY_DATA" >/dev/null
}
from_copies() {
    NEW=$(vx machine create "$COPY_BOOT" --point "$1" --name web --net "eth0=$NET" --block "data=$COPY_DATA" --wait --json | id)
}
copies "$FIRST" second
from_copies "$FIRST"
B=$NEW
copies "$FIRST" new
from_copies "$FIRST"
N=$NEW
NEW_PORT=$(port_to "$N")
NEW_AT=$(address "$NEW_PORT")
stands() { inside "$1" "sha256sum </dev/shm/held; dd if=$D bs=1M count=64 iflag=direct 2>/dev/null | sha256sum; cat /www/index.html"; }
declare -A POINT STANDS
# wrote MACHINE WORD MEMORY DISK: so many MiB of random bytes, and a point.
wrote() {
    inside "$1" "dd if=/dev/urandom of=/dev/shm/held bs=1M count=$3 conv=notrunc 2>/dev/null
        dd if=/dev/urandom of=$D bs=1M count=$4 oflag=direct 2>/dev/null
        echo $2 >/www/index.html; sync" || fail "the machine does not write"
    STANDS[$2]=$(stands "$1")
    POINT[$2]=$(vx machine capture "$1" --name "$2" --json | id)
    vx point wait "${POINT[$2]}" >/dev/null
}
echo "way,memory_mib,disk_mib,round,answers_ms,command_ms,held_still_us,disks_us,memory_us" >"$out/machine-across.csv"
# timed_row WAY AT WORD COMMAND...: from the command until the port says WORD.
timed_row() {
    local way=$1 at=$2 word=$3 from done
    shift 3
    echo '{}' >"$RUNNER_TEMP/said"
    echo "$at $word" >&"${RIGHT[1]}"
    from=$(date +%s%N)
    "$@"
    done=$(date +%s%N)
    read -r WHEN <&"${RIGHT[0]}"
    [ "$WHEN" != none ] || fail "$way: the port does not answer $word"
    [ "$(jq -r '.started // false' "$RUNNER_TEMP/said")" = false ] || fail "$way: it was started from the point"
    jq -r --arg row "$way,$MEMORY,$DISK,$round" --argjson a "$((WHEN - from))" --argjson c "$((done - from))" \
        '"\($row),\($a / 1e6),\($c / 1e6),\(.held_still_us // ""),\(.disks_us // ""),\(.memory_us // "")"' "$RUNNER_TEMP/said" >>"$out/machine-across.csv"
}
back() { vx machine rewind "$A" "${POINT[$1]}" --json >"$RUNNER_TEMP/said"; }
anew() {
    from_copies "${POINT[$1]}"
    vx port route "$NEW_PORT" --to "$NEW:eth0:8080" >/dev/null
}
is_at() { [ "$(stands "$1")" = "${STANDS[$2]}" ] || fail "$3: the memory or the disk is not that of $2"; }
while read -r MEMORY DISK; do
    own="own-$MEMORY-$DISK"
    other="other-$MEMORY-$DISK"
    wrote "$A" "$own" "$MEMORY" "$DISK"
    wrote "$B" "$other" "$MEMORY" "$DISK"
    for round in $(seq "$rounds"); do
        timed_row across "$AT" "$other" back "$other"
        is_at "$A" "$other" "in place"
        timed_row own "$AT" "$own" back "$own"
        is_at "$A" "$own" "back"
        inside "$N" 'echo wrong >/www/index.html'
        # shellcheck disable=SC2086
        right $NEW_AT wrong || fail "the change does not show"
        copies "${POINT[$other]}" new
        timed_row new "$NEW_AT" "$other" anew "$other"
        is_at "$NEW" "$other" "a new machine"
        vx machine stop "$N" --wait >/dev/null
        vx machine remove "$N" --disks all >/dev/null
        N=$NEW
    done
    echo "$MEMORY MiB of memory and $DISK MiB of disk: $rounds times each way, each time exactly the point"
done <<END
1 1
16 16
64 64
256 64
END
python3 -I - "$out/machine-across.csv" <<'END' | tee "$out/machine-across.txt"
import csv, statistics, sys
rows = list(csv.DictReader(open(sys.argv[1])))
sizes = list(dict.fromkeys((r["memory_mib"], r["disk_mib"]) for r in rows))
print("way, MiB of memory, MiB of disk, times, median ms, 95th percentile ms, longest ms")
for size in sizes:
    for way in ("across", "own", "new"):
        mine = [r for r in rows if (r["way"], r["memory_mib"], r["disk_mib"]) == (way, *size)]
        took = sorted(float(r["answers_ms"]) for r in mine)
        print(way, *size, len(took), f"{statistics.median(took):.1f}", f"{took[-(-95 * len(took) // 100) - 1]:.1f}", f"{took[-1]:.1f}")
        if way != "new":
            for part in ("command_ms", "held_still_us", "disks_us", "memory_us"):
                print("  its", part, f"median {statistics.median(float(r[part]) for r in mine):.1f}")
END
only_our_vmms
echo PROVED machine-across
