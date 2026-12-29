#!/bin/bash
# An hour (or ROUNDS minutes) of rewinds. The shop of machine-load has three
# points here and goes to a random one of them all the time, from the middle of
# its work and with callers outside giving and taking bytes; now and then a
# fourth is taken where it is, and the one before it removed. Beside it another
# machine of the same server is captured, and a machine is started from each of
# its points, compared and removed; after ten points it makes way for a new one,
# for as in v0.1.25 the disks of a removed point keep their room in the pool
# while the machine's own disk has them below. Each rewind is compared with its
# point: the blocks and the memory the work writes, the rows, the programs;
# every five minutes every block of the disks. What the module, the kernel and the
# programs hold is read after three minutes of the same, and again at the end.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'touch "$RUNNER_TEMP/enough"; node_logs "$out"' EXIT
exec > >(tee "$out/machine-soak.log") 2>&1
fail() { echo "FAILED: $*" >&2; exit 1; }
minutes=${ROUNDS:-1}
[ "$minutes" -gt 1 ] || minutes=60
source rewind-ci/shop.sh
CHECK='dd if=/load bs=1M iflag=direct 2>/dev/null | sha256sum; sha256sum </dev/shm/held
cat /proc/sys/kernel/random/boot_id; pidof postgres | tr " " "\n" | sort -n | head -n 1
psql -U postgres -Atc "select count(*), sum(number) from orders" -c "select count(*) from pgbench_history"
if pidof pgbench dd; then echo "work of after the point runs"; fi'
declare -A POINT STANDS DISKS ROWS
for n in 1 2 3; do
    inside "[ $n = 1 ] || psql -qU postgres -c 'insert into orders select generate_series(1, 1000)' -c 'vacuum analyze' -c checkpoint
        head -c 67108864 /dev/urandom >/dev/shm/held; head -c 67108864 /dev/urandom >/load; sync"
    ROWS[$n]="$((n * 1000))|$((n * 500500))"
    STANDS[$n]=$(inside "$CHECK") || fail "point $n: the machine does not answer"
    # What the first call from outside and the first check leave behind.
    inside '/gives.sh | head -c 1 >/dev/null; /takes.sh </dev/null; psql -qU postgres -c checkpoint'
    at_rest || fail "point $n: no point to compare with"
    DISKS[$n]=$POINT_DISKS
    POINT[$n]=$(vx machine capture "$M" --name "soak-$n" --json | id)
    vx point wait "${POINT[$n]}" >/dev/null
done
VMM=$(pgrep -x virtax-vmm | sort -n | head -n 1)
# shellcheck disable=SC2086
coproc NETLOAD { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/net-load.py" $GIVES "${TAKES##* }" 8; }
moved() { echo >&"${NETLOAD[1]}"; read -r TAKEN GIVEN CALLS <&"${NETLOAD[0]}"; }

# The machine beside it.
SIDE=""
side_made() {
    local boot
    if [ -n "$SIDE" ]; then
        vx machine stop "$SIDE" --wait >/dev/null
        vx machine remove "$SIDE" --disks all >/dev/null
    fi
    boot=$(vx disk from-image docker.io/library/busybox:1.37 --name "side-boot-$1" --json | id)
    vx disk wait "$boot" >/dev/null
    SIDE=$(vx machine create "$boot" --name side --cpus 1 --memory 256M --net "eth0=$NET" --json -- sleep infinity | id)
    vx machine wait "$SIDE" running >/dev/null
    until_so 60 timeout 60 vx machine exec "$SIDE" -- true
}
side() {
    local round=0 point copy new was
    local look='sha256sum </dev/shm/held; sha256sum </held; pidof sleep'
    while [ ! -e "$RUNNER_TEMP/enough" ]; do
        round=$((round + 1))
        if [ $((round % 10)) = 1 ]; then side_made "$1-$round"; fi
        timeout 60 vx machine exec "$SIDE" -- sh -c 'head -c 16777216 /dev/urandom >/dev/shm/held; head -c 16777216 /dev/urandom >/held; sync'
        was=$(timeout 60 vx machine exec "$SIDE" -- sh -c "$look")
        point=$(vx machine capture "$SIDE" --name "side-$1-$round" --json | id)
        vx point wait "$point" >/dev/null
        copy=$(vx disk copy "$(vx point get "$point" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name "side-$1-$round" --json | id)
        vx disk wait "$copy" >/dev/null
        new=$(vx machine create "$copy" --point "$point" --name "side-$1-$round" --net "eth0=$NET" --json | id)
        vx machine wait "$new" running >/dev/null
        [ "$(timeout 60 vx machine exec "$new" -- sh -c "$look")" = "$was" ]
        vx machine stop "$new" --wait >/dev/null
        vx machine remove "$new" --disks all >/dev/null
        vx point remove "$point" >/dev/null
        echo "$round" >"$RUNNER_TEMP/side"
    done
    # The next phase begins without it.
    vx machine stop "$SIDE" --wait >/dev/null
    vx machine remove "$SIDE" --disks all >/dev/null
}
echo "phase,round,to,answers_ms,held_still_us,disks_us,memory_us" >"$out/machine-soak.csv"
rounds=0
NEXT=0
rss() {
    [ "$SECONDS" -ge "$NEXT" ] || return 0
    NEXT=$((SECONDS + 60))
    echo "held at $SECONDS s, round $round, $(cat "$RUNNER_TEMP/side") beside: storage $(awk '/^RssAnon:/ { print $2 }' "/proc/$(systemctl show -p MainPID --value virtax-storage)/status"), worker $(awk '/^RssAnon:/ { print $2 }' "/proc/$(systemctl show -p MainPID --value virtax-worker)/status") KiB"
}
# soak PHASE SECONDS
soak() {
    local end=$((SECONDS + $2)) full=$((SECONDS + 300)) round=0 to from stands old side_pid last=1
    local taken given
    rm -f "$RUNNER_TEMP/enough"
    echo 0 >"$RUNNER_TEMP/side"
    if [ "${MUTANT:-}" = rewinds ]; then while [ ! -e "$RUNNER_TEMP/enough" ]; do sleep 1; done & else side "$1" & fi
    side_pid=$!
    moved
    taken=$TAKEN given=$GIVEN
    while [ "$SECONDS" -lt "$end" ]; do
        round=$((round + 1))
        kill -0 "$side_pid" 2>/dev/null || fail "$1, round $round: the machine beside it, or a machine from its point, is not right"
        to=$((RANDOM % (${POINT[4]:+1} + 3) + 1))
        [ "${MUTANT:-}" = beside ] && [ "$round" -gt 1 ] ||
        inside "psql -qU postgres -c 'insert into orders values (0)' || exit 1
            setsid /work.sh >/dev/null 2>&1 </dev/null &
            usleep $((RANDOM % 400 + 20))000" >/dev/null || fail "$1, round $round: the work did not start"
        [ "${MUTANT:-}" = beside ] || echo "$SHOP ${ROWS[$to]}" >&"${RIGHT[1]}"
        from=$(date +%s%N)
        # Only the machine beside it, to see what of the growth is whose.
        if [ "${MUTANT:-}" = beside ]; then
            sleep 2
            rss
            continue
        fi
        rss
        vx machine rewind "$M" "${POINT[$to]}" --json >"$RUNNER_TEMP/said" || fail "$1, round $round, $last to $to: the rewind"
        read -r WHEN <&"${RIGHT[0]}"
        [ "$WHEN" != none ] || fail "$1, round $round, $last to $to: the shop does not answer rightly"
        stands=$(inside "$CHECK") || fail "$1, round $round, $last to $to: the machine does not answer"
        [ "$stands" = "${STANDS[$to]}" ] || { diff <(echo "${STANDS[$to]}") <(echo "$stands") || true; fail "$1, round $round, $last to $to: the machine is not at the point"; }
        jq -r --arg row "$1,$round,$to" --argjson a "$((WHEN - from))" \
            '"\($row),\($a / 1e6),\(.held_still_us),\(.disks_us),\(.memory_us)"' "$RUNNER_TEMP/said" >>"$out/machine-soak.csv"
        if [ "$SECONDS" -ge "$full" ]; then
            POINT_DISKS=${DISKS[$to]}
            disks_stand || fail "$1, round $round, $last to $to: the disks are not the point's"
            echo "round $round at $SECONDS s: every block is the point's; $(cat "$RUNNER_TEMP/side") machines from points beside it; the pool holds $(vx cluster pool --json | jq '[.volumes[].used | tonumber] | add / 1048576 | floor') MiB"
            full=$((SECONDS + 300))
        fi
        if [ $((round % 25)) = 0 ]; then
            old=${POINT[4]:-}
            ROWS[4]=${ROWS[$to]} STANDS[4]=${STANDS[$to]} DISKS[4]=${DISKS[$to]}
            POINT[4]=$(vx machine capture "$M" --name "soak-$1-$round" --json | id)
            vx point wait "${POINT[4]}" >/dev/null || fail "$1, round $round: no point is taken"
            [ -z "$old" ] || vx point remove "$old" >/dev/null || fail "$1, round $round: the point before is not removed"
        fi
        last=$to
    done
    touch "$RUNNER_TEMP/enough"
    wait "$side_pid" || fail "$1: the machine beside it, or a machine from its point, is not right"
    moved
    rounds=$round
    echo "$1: $round rewinds, $(cat "$RUNNER_TEMP/side") points beside it with a machine from each, $(((TAKEN - taken) >> 20)) MiB taken from the machine and $(((GIVEN - given) >> 20)) MiB given to it"
}
# What is held, with the machine at its first point and nothing else going on.
held() {
    [ -z "${POINT[4]:-}" ] || vx point remove "${POINT[4]}" >/dev/null
    unset 'POINT[4]'
    vx machine rewind "$M" "${POINT[1]}" >/dev/null || fail "$1: no rewind to the first point"
    sleep 30
    sync
    echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
    sleep 5
    {
        sudo awk '/\[virtax_host\]/ { kib += $2 / 1024 } END { printf "module_kib %d\n", kib }' /proc/vmallocinfo
        awk '$1 ~ /^(MemAvailable|SUnreclaim|PageTables|Percpu|VmallocUsed):$/ { sub(":", "", $1); print $1 "_kib", $2 }' /proc/meminfo
        local name pid
        for name in vmm storage worker; do
            if [ "$name" = vmm ]; then pid=$VMM; else pid=$(systemctl show -p MainPID --value "virtax-$name"); fi
            echo "${name}_rss_kib $(awk '/^RssAnon:/ { print $2 }' "/proc/$pid/status")"
            echo "${name}_files $(sudo ls "/proc/$pid/fd" | wc -l)"
        done
    } | tee "$out/held-$1.txt"
    sudo grep '\[virtax_host\]' /proc/vmallocinfo | awk '{ n[$3]++; b[$3] += $2 } END { for (w in n) print b[w], n[w], w }' | sort -rn >"$out/vmalloc-$1.txt" || true
}
soak warm 180
held before
soak hour $((minutes * 60))
held after
echo "== before and after $minutes minutes and $rounds rewinds"
join <(sort "$out/held-before.txt") <(sort "$out/held-after.txt") | tee "$out/machine-soak.txt"
[ "${MUTANT:-}" = beside ] || python3 -I - "$out/machine-soak.csv" <<'END' | tee -a "$out/machine-soak.txt"
import csv, statistics, sys
rows = [r for r in csv.DictReader(open(sys.argv[1])) if r["phase"] == "hour"]
tenth = max(1, len(rows) // 10)
for part in ("answers_ms", "held_still_us", "disks_us", "memory_us"):
    def said(some):
        took = sorted(float(r[part]) for r in some)
        return f"median {statistics.median(took):.1f}, 95th percentile {took[-(-95 * len(took) // 100) - 1]:.1f}"
    print(f"{part}: all {len(rows)}: {said(rows)}; the first tenth: {said(rows[:tenth])}; the last tenth: {said(rows[-tenth:])}")
END
# The two readings are of one state: what grew is what the rewinds left.
grew() { awk -v what="$1" -v most="$2" '$1 == what { exit !($3 - $2 > most) }' "$out/machine-soak.txt"; }
! grew module_kib 4096 || fail "the module holds more than before"
! grew SUnreclaim_kib 131072 || fail "the kernel holds more than before"
! grew vmm_rss_kib 65536 || fail "the VMM holds more than before"
for name in vmm storage worker; do ! grew "${name}_files" 16 || fail "$name has more files open than before"; done
[ "$(pgrep -x virtax-vmm | sort -n | head -n 1)" = "$VMM" ] || fail "another VMM process runs"
only_our_vmms
echo PROVED machine-soak
