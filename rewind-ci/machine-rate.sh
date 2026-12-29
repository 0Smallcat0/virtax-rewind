#!/bin/bash
# How long until a public port answers rightly again, from the first command:
# `vx machine rewind`, against the documented way back: a copy of the point's
# disk, a machine from the point, the port routed to it. That one twice, all of
# it within the clock (start), and with the copy made before the clock runs
# (ready). What is the point's disk is looked up before in both. All on one
# server, taking turns, each with a machine and a port of its own; what the
# machine wrote since the point is the same for all.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-rate.log") 2>&1
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=40
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
coproc RIGHT { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/until-right.py"; }
right() { echo "$1 $2 $3" >&"${RIGHT[1]}"; read -r WHEN <&"${RIGHT[0]}"; [ "$WHEN" != none ]; }

declare -A M POINT PORT AT DISK COPY
for way in rewind start ready; do
    BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name "$way-boot" --json | id)
    vx disk wait "$BOOT"
    M[$way]=$(vx machine create "$BOOT" --name "$way" --cpus 2 --memory 512M --net "eth0=$NET" --json -- \
        sh -c 'mkdir -p /www && echo first >/www/index.html && exec httpd -f -p 8080 -h /www' | id)
    vx machine wait "${M[$way]}" running
    PORT[$way]=$(vx port allocate "$RANGE" tcp --to "${M[$way]}:eth0:8080" --json | id)
    AT[$way]=$(vx port get "${PORT[$way]}" --json | jq -r '"\(.address) \(.port)"')
    # shellcheck disable=SC2086
    right ${AT[$way]} first
    POINT[$way]=$(vx machine capture "${M[$way]}" --name before --json | id)
    vx point wait "${POINT[$way]}"
    DISK[$way]=$(vx point get "${POINT[$way]}" --json | jq -r '.disks[] | select(.name == "boot") | .disk')
done

back_rewind() { vx machine rewind "${M[rewind]}" "${POINT[rewind]}" --json >"$RUNNER_TEMP/said"; }
copied() {
    COPY[$1]=$(vx disk copy "${DISK[$1]}" --name "$1-boot" --json | id)
    vx disk wait "${COPY[$1]}" >/dev/null
}
from_copy() {
    OLD=${M[$1]}
    M[$1]=$(vx machine create "${COPY[$1]}" --point "${POINT[$1]}" --name "$1" --net "eth0=$NET" --wait --json | id)
    vx port route "${PORT[$1]}" --to "${M[$1]}:eth0:8080" >/dev/null
    echo '{}' >"$RUNNER_TEMP/said"
}
back_start() { copied start; from_copy start; }
back_ready() { from_copy ready; }
echo "way,written_mib,round,answers_ms,command_ms,held_still_us,disks_us,memory_us" >"$out/machine-rate.csv"
once() {
    local way=$1 mib=$2 round=$3 from done
    vx machine exec "${M[$way]}" -- sh -c "echo wrong >/www/index.html; dd if=/dev/urandom of=/dev/shm/more bs=1M count=$mib 2>/dev/null; dd if=/dev/urandom of=/more bs=1M count=$mib 2>/dev/null; sync"
    # shellcheck disable=SC2086
    right ${AT[$way]} wrong || { echo "FAILED: the change does not show"; exit 1; }
    [ "$way" != ready ] || copied ready
    echo "${AT[$way]} first" >&"${RIGHT[1]}"
    from=$(date +%s%N)
    "back_$way"
    done=$(date +%s%N)
    read -r WHEN <&"${RIGHT[0]}"
    [ "$WHEN" != none ] || { echo "FAILED: $way does not answer again"; exit 1; }
    jq -r --arg row "$way,$mib,$round" --argjson a "$((WHEN - from))" --argjson c "$((done - from))" \
        '"\($row),\($a / 1e6),\($c / 1e6),\(.held_still_us // ""),\(.disks_us // ""),\(.memory_us // "")"' "$RUNNER_TEMP/said" >>"$out/machine-rate.csv"
    if [ "$way" != rewind ]; then
        vx machine stop "$OLD" --wait >/dev/null
        vx machine remove "$OLD" --disks all >/dev/null
    fi
}
for round in $(seq "$rounds"); do
    for mib in 1 64; do
        ways=(rewind start ready rewind start)
        for way in "${ways[@]:round % 3:3}"; do once "$way" "$mib" "$round"; done
    done
done
python3 -I - "$out/machine-rate.csv" <<'END' | tee "$out/machine-rate.txt"
import csv, statistics, sys
rows = list(csv.DictReader(open(sys.argv[1])))
print("way, MiB written to memory and to disk, times, median ms, 95th percentile ms, longest ms")
for mib in ("1", "64"):
    for way in ("rewind", "start", "ready"):
        took = sorted(float(r["answers_ms"]) for r in rows if (r["way"], r["written_mib"]) == (way, mib))
        print(way, mib, len(took), f"{statistics.median(took):.1f}", f"{took[max(0, -(-95 * len(took) // 100) - 1)]:.1f}", f"{took[-1]:.1f}")
    mine = [r for r in rows if (r["way"], r["written_mib"]) == ("rewind", mib)]
    for part in ("command_ms", "held_still_us", "disks_us", "memory_us"):
        print("  rewind's", part, f"median {statistics.median(float(r[part]) for r in mine):.1f}")
END
only_our_vmms
echo PROVED machine-rate
