#!/bin/bash
# A rewind right after one that took back much data. A small web server writes
# MIB of data to its disk, goes back to its point, and at once goes back a second
# time. The disk's first record leaves the storage server a log full of data that
# nothing reads any more; the second rewind must not wait until that is tidied
# up. In between, every other round writes and syncs one block in the machine
# right after the first rewind: its writes must not wait for it either. After
# each round the machine has to be the point's: its files and what its program
# holds in memory. Every part of the time held still is kept.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-again.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=60
MIB=${MIB:-400}
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
vx disk wait "$BOOT"
# Its program writes a file five times a second, as a server's log would be.
M=$(vx machine create "$BOOT" --name web-1 --net "eth0=$NET" --json -- sh -c \
    'mkdir -p /www && echo first >/www/index.html && echo first >/token
    (n=0; while :; do echo "$(cat /dev/shm/held 2>/dev/null) $n" >/ticks; n=$((n + 1)); sleep 0.2; done) &
    exec httpd -f -p 8080 -h /www' | id)
vx machine wait "$M" running
inside() { timeout 120 vx machine exec "$M" -- sh -c "$1"; }
inside 'echo first >/dev/shm/held; head -c 8388608 /dev/urandom >/kept; sync; sha256sum /kept >/dev/shm/sum'
POINT=$(vx machine capture "$M" --name before --json | id)
vx point wait "$POINT"
echo "round,order,held_us,disks_us,memory_us,command_ms,sync_ms" >"$out/machine-again.csv"
back() {
    local from said ms
    from=$(now_ms)
    said=$(vx machine rewind "$M" "$POINT" --json) || fail "round $1: the $2 rewind: $said"
    ms=$(($(now_ms) - from))
    [ "$(jq -r .started <<<"$said")" = false ] || fail "round $1: the $2 rewind was not in place"
    ROW="$1,$2,$(jq -r '[.held_still_us, .disks_us, .memory_us] | join(",")' <<<"$said"),$ms"
}
for round in $(seq "$rounds"); do
    inside "echo later >/token; echo later >/dev/shm/held
        dd if=/dev/urandom of=/junk bs=1M count=$MIB 2>/dev/null && sync" || fail "round $round: nothing is written"
    back "$round" first
    if [ $((round % 2)) = 0 ]; then
        from=$(now_ms)
        inside 'dd if=/dev/zero of=/small bs=4k count=1 conv=fsync 2>/dev/null' || fail "round $round: no write after the rewind"
        echo "$ROW,$(($(now_ms) - from))" >>"$out/machine-again.csv"
    else
        echo "$ROW," >>"$out/machine-again.csv"
        back "$round" second
        echo "$ROW," >>"$out/machine-again.csv"
        back "$round" third
        echo "$ROW," >>"$out/machine-again.csv"
    fi
    inside '[ ! -e /junk ] && [ "$(cat /token) $(cat /dev/shm/held)" = "first first" ] &&
        echo 3 >/proc/sys/vm/drop_caches && sha256sum -c /dev/shm/sum >/dev/null' ||
        fail "round $round: the machine is not the point's"
    # On a slow disk the next round comes before all of this one's data is there.
    sleep 3
done
only_our_vmms
python3 -I - "$out/machine-again.csv" "$MIB" <<'END' | tee "$out/machine-again.txt"
import csv, math, sys
rows = list(csv.DictReader(open(sys.argv[1])))
def said(values):
    values = sorted(values)
    at = lambda share: values[max(0, math.ceil(share * len(values)) - 1)]
    middle = (values[(len(values) - 1) // 2] + values[len(values) // 2]) / 2
    return f"median {middle:.1f}, 95th percentile {at(0.95):.1f}, longest {values[-1]:.1f}"
for order in ("first", "second", "third"):
    of = [row for row in rows if row["order"] == order]
    for part, words in (("held_us", "held still"), ("disks_us", "of that, the disk"), ("memory_us", "of that, the memory")):
        print(f"{order} rewind after {sys.argv[2]} MiB, {len(of)} times: {words}, ms: {said([int(row[part]) / 1000 for row in of])}")
syncs = [int(row["sync_ms"]) for row in rows if row["sync_ms"]]
print(f"one block written and synced right after the first, {len(syncs)} times, with the exec, ms: {said(syncs)}")
END
echo PROVED machine-again
