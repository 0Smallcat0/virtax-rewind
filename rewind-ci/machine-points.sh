#!/bin/bash
# A shop with its database in one machine, and five points taken of it, each
# with rows, memory, files and running programs of its own. The machine is
# taken to a random one of them ROUNDS times, earlier or later than the one it
# came from, with work done in between; each time every block of its disks, its
# memory, its rows and its programs are those of that point, and its public
# port, its id and its VMM process are the ones it always had. After that a new
# machine from each point is right, and so are a point taken after a jump and a
# new machine from that one. At last the points it cannot go to any more: each
# is refused in a sentence, and nothing of the machine changes.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-points.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=200
sudo apt-get install -y -q libssl-dev >"$out/apt.log" 2>&1
# shellcheck disable=SC2046
gcc -O2 -Wall -static rewind-ci/blocks.c -o "$RUNNER_TEMP/blocks" $(pkg-config --static --libs libcrypto)
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name shop --json | id)
BOOT=$(vx disk from-image docker.io/library/postgres:19-alpine --name shop-boot --json | id)
vx disk wait "$BOOT"
START='cat >/shop.sh <<"END"
#!/bin/sh
while read -r line && [ "${#line}" -gt 1 ]; do :; done
if said=$(psql -U postgres -Atc "select count(*), sum(number) from orders" 2>&1); then
    printf "HTTP/1.0 200 OK\r\n\r\n%s\n" "$said"
else
    printf "HTTP/1.0 500 Broken\r\n\r\n%s\n" "$said"
fi
END
chmod +x /*.sh
docker-entrypoint.sh postgres -c autovacuum=off -c checkpoint_timeout=1d -c bgwriter_lru_maxpages=0 -c wal_level=minimal -c max_wal_senders=0 &
exec nc -lk -p 8080 -e /shop.sh'
M=$(vx machine create "$BOOT" --name shop --cpus 2 --memory 1G --net "eth0=$NET" \
    --env POSTGRES_PASSWORD=demo --json -- sh -c "$START" | id)
vx machine wait "$M" running >/dev/null
SHOP=$(vx port get "$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)" --json | jq -r '"\(.address) \(.port)"')
# Postgres writes nothing by itself with these settings, so a block that is not
# the point's was written by nobody in the machine.
inside() { timeout 180 vx machine exec "$M" -- sh -c "$1"; }
until_so 90 inside 'psql -h 127.0.0.1 -U postgres -c "create table orders (number int)"' >/dev/null 2>&1
vx machine fs write "$M" /blocks --input "$RUNNER_TEMP/blocks" --mode 755
# Every block of every disk, read by the program above.
disks() {
    local all
    all=$(inside '/blocks /dev/vd?') || return 1
    grep -q ' sectors$' <<<"$all" || { echo "no disk was read" >&2; return 1; }
    echo "$all"
}
# How many sectors the guest itself has written to its disks, by its own count,
# which is in its memory and so goes back with it.
wrote() { inside 'cat /sys/block/vd*/stat' | awk '{ n += $7 } END { print n }'; }
# Every call starts a psql in the machine: one every 50 ms.
coproc RIGHT { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/until-right.py" 50; }

CHECK='dd if=/load bs=1M iflag=direct 2>/dev/null | sha256sum; sha256sum </dev/shm/held; cat /dev/shm/word
cat /proc/sys/kernel/random/boot_id; pidof postgres | tr " " "\n" | sort -n | head -n 1
ps -o pid,args | grep "[s]leep 1000" | sort -n
psql -U postgres -Atc "select count(*), sum(number) from orders"'
rows() { echo "$(($1 * 1000))|$(($1 * 500500))"; }
declare -A POINT STANDS DISKS ROWS WROTE
# Writes what is of point $1 alone, over what is there, and takes the point.
point() {
    local n=$1 held=$2
    inside "psql -qU postgres -c 'insert into orders select generate_series(1, 1000)' && psql -qU postgres -c 'vacuum analyze' -c checkpoint
        head -c 33554432 /dev/urandom >/load; head -c 33554432 /dev/urandom >/dev/shm/held; echo point-$n >/dev/shm/word
        setsid sleep 1000$n >/dev/null 2>&1 </dev/null & sync"
    ROWS[$n]=$(rows "$held")
    STANDS[$n]=$(inside "$CHECK") || fail "point $n: the machine does not answer"
    [ "$(tail -n 1 <<<"${STANDS[$n]}")" = "${ROWS[$n]}" ] || fail "point $n has not its rows: ${STANDS[$n]}"
    inside 'psql -qU postgres -c checkpoint'
    at_rest || fail "point $n: no point to compare with"
    DISKS[$n]=$POINT_DISKS
    WROTE[$n]=$(wrote)
    echo "$POINT_DISKS" >"$out/disks-$n.txt"
    echo "${STANDS[$n]}" >"$out/stands-$n.txt"
    POINT[$n]=$(vx machine capture "$M" --name "point-$n" --json | id)
    vx point wait "${POINT[$n]}" >/dev/null
}
# Whether the machine is exactly at point $1; $2 says when.
is_at() {
    local stands
    stands=$(inside "$CHECK") || fail "$2: the machine does not answer"
    [ "$stands" = "${STANDS[$1]}" ] || { diff <(echo "${STANDS[$1]}") <(echo "$stands") || true; fail "$2: the machine is not at the point"; }
    POINT_DISKS=${DISKS[$1]}
    disks_stand || fail "$2: the disks are not the point's; the guest wrote $(($(wrote) - WROTE[$1])) sectors since then"
}
for n in 1 2 3 4 5; do point "$n" "$n"; done
for n in 2 3 4 5; do [ "${DISKS[$n]}" != "${DISKS[$((n - 1))]}" ] || fail "points $((n - 1)) and $n have the same disks"; done
said() { vx machine get "$M" --json | jq -S .; }
SAID=$(said)
VMMS=$(pgrep -x virtax-vmm | sort -n | head -n 1)

echo "== $rounds times to a random point"
echo "round,from,to,points_between,written_mib,answers_ms,held_still_us,disks_us,memory_us" >"$out/machine-points.csv"
at=5 earlier=0 later=0
SECONDS=0
for round in $(seq "$rounds"); do
    to=$((RANDOM % 5 + 1))
    sizes=(0 1 16 64)
    mib=${sizes[RANDOM % 4]}
    # Each of memory and disk is written so much, over what the points have too.
    inside "psql -qU postgres -c 'delete from orders where number > 3' || exit 1
        [ $mib = 0 ] || { dd if=/dev/urandom of=/load bs=1M count=$mib conv=notrunc oflag=direct 2>/dev/null; dd if=/dev/urandom of=/dev/shm/held bs=1M count=$mib conv=notrunc 2>/dev/null; }
        echo between >/dev/shm/word; killall sleep
        [ $((round % 10)) != 0 ] || { rm -rf /var/lib/postgresql/*; pkill -9 postgres; }" >/dev/null || fail "round $round: the machine does not write"
    echo "$SHOP ${ROWS[$to]}" >&"${RIGHT[1]}"
    from=$(date +%s%N)
    vx machine rewind "$M" "${POINT[$to]}" --json >"$RUNNER_TEMP/said" || fail "round $round, $at to $to: the rewind"
    read -r WHEN <&"${RIGHT[0]}"
    [ "$WHEN" != none ] || fail "round $round, $at to $to: the shop does not answer rightly"
    is_at "$to" "round $round, $at to $to"
    jq -r --arg row "$round,$at,$to,$((to > at ? to - at : at - to)),$mib" --argjson a "$((WHEN - from))" \
        '"\($row),\($a / 1e6),\(.held_still_us),\(.disks_us),\(.memory_us)"' "$RUNNER_TEMP/said" >>"$out/machine-points.csv"
    [ "$to" -ge "$at" ] || earlier=$((earlier + 1))
    [ "$to" -le "$at" ] || later=$((later + 1))
    at=$to
    [ $((round % 20)) != 0 ] || echo "round $round after $SECONDS s: at point $to, every block, the memory, the rows and the programs"
done
echo "$rounds jumps, $earlier to an earlier point and $later to a later one: each time exactly the point"
said | diff <(echo "$SAID") - || fail "vx machine get says something else"
[ "$(pgrep -x virtax-vmm | sort -n | head -n 1)" = "$VMMS" ] || fail "another VMM process runs"
python3 -I - "$out/machine-points.csv" <<'END' | tee "$out/machine-points.txt"
import csv, statistics, sys
rows = list(csv.DictReader(open(sys.argv[1])))
parts = ("answers_ms", "held_still_us", "disks_us", "memory_us")
for by in ("points_between", "written_mib"):
    print(by, "times", *(f"{part} median/95th" for part in parts), sep=", ")
    for value in sorted({int(r[by]) for r in rows}):
        mine = [r for r in rows if int(r[by]) == value]
        said = [value, len(mine)]
        for part in parts:
            took = sorted(float(r[part]) for r in mine)
            said.append(f"{statistics.median(took):.1f}/{took[-(-95 * len(took) // 100) - 1]:.1f}")
        print(*said, sep=", ")
END

# A new machine from point $1, compared with the point. It has the name of the
# first one: under another its init would write that name to its disk.
new_from() {
    local copy new
    copy=$(vx disk copy "$(vx point get "${POINT[$1]}" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name "new-$1" --json | id)
    vx disk wait "$copy" >/dev/null
    new=$(vx machine create "$copy" --point "${POINT[$1]}" --name shop --net "eth0=$NET" --json | id)
    vx machine wait "$new" running >/dev/null
    M=$new is_at "$1" "a new machine from point $1, $2"
    echo "a new machine from point $1, $2: every block, the memory, the rows and the programs are the point's"
    vx machine stop "$new" --wait >/dev/null
    vx machine remove "$new" --disks all >/dev/null
}
echo "== a new machine from each point"
for n in 1 2 3 4 5; do new_from "$n" "after the jumps"; done
go() {
    vx machine rewind "$M" "${POINT[$1]}" >/dev/null || fail "$2: no rewind to point $1"
    is_at "$1" "$2, at point $1"
}
# The guest writes a little by itself in the minutes this took, so it goes back
# before its disks are compared.
[ "$(inside "$CHECK")" = "${STANDS[$at]}" ] || fail "the first machine is not as it was left"
go "$at" "with the new machines gone"

echo "== a point taken after a jump"
go 2 "before the sixth is taken"
point 6 3
for to in 5 6 1 6; do go "$to" "with the sixth taken from the second"; done
new_from 6 "taken after a jump"

echo "== the points it cannot go to any more"
# The memory of many points is merged from below, and one whose memory is
# merged with that of later ones is none to go back to.
for n in $(seq 7 50); do
    inside "echo $n >/dev/shm/word; sync"
    POINT[$n]=$(vx machine capture "$M" --name "point-$n" --json | id)
    vx point wait "${POINT[$n]}" >/dev/null
done
refused() {
    local words=$1 point=$2 said
    if said=$(vx machine rewind "$M" "$point" 2>&1); then fail "it was not refused: $said"; fi
    grep -Eq "$words" <<<"$said" || fail "refused in other words than '$words': $said"
    echo "$(tail -n 1 <<<"$said")"
}
gone=0 went=0
inside 'echo runs on >/dev/shm/word'
for n in 1 2 3 4 5 6; do
    # The layers are merged one after the other for some time after a point.
    if vx machine rewind "$M" "${POINT[$n]}" >"$RUNNER_TEMP/said" 2>&1; then
        is_at "$n" "with 50 points taken, at point $n"
        went=$((went + 1))
        inside 'echo runs on >/dev/shm/word'
    else
        grep -q 'merged with' "$RUNNER_TEMP/said" || { cat "$RUNNER_TEMP/said"; fail "point $n is refused for another reason"; }
        [ "$(inside 'cat /dev/shm/word')" = "runs on" ] || fail "a refusal changed the machine"
        tail -n 1 "$RUNNER_TEMP/said"
        gone=$((gone + 1))
    fi
done
echo "of the first 6 of 50 points it goes to $went, and $gone are refused"
[ "$gone" -gt 0 ] || fail "no point was merged with later ones"
for n in 50 36 45; do
    vx machine rewind "$M" "${POINT[$n]}" >/dev/null || fail "no rewind to point $n of 50"
    [ "$(inside 'cat /dev/shm/word')" = "$n" ] || fail "the memory is not that of point $n"
done
new_from 1 "whose memory is merged for the machine"
vx point remove "${POINT[45]}" >/dev/null
refused 'no such point|is not known|not found' "${POINT[45]}"
vx machine hibernate "$M" --wait >/dev/null
vx machine wake "$M" --wait >/dev/null
[ "$(inside 'cat /dev/shm/word')" = 45 ] || fail "it did not wake as it was"
# The worker says so if the memory changed under it, and else the VMM, which is
# another one by now.
refused 'moved, hibernated or started again|since it last started, woke or moved' "${POINT[50]}"
[ "$(inside 'cat /dev/shm/word')" = 45 ] || fail "a refusal changed the machine"
only_our_vmms
echo PROVED machine-points
