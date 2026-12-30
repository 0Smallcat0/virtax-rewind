#!/bin/bash
# A machine goes to points that are not the last it came from: one of another
# machine that began from a point of it, in place and in the same VMM process,
# one of before it was hibernated, in place too, and one while it is paused,
# hibernated or stopped, or whose memory was merged with that of later ones,
# from which it is started. Each time every
# block of its disks, its memory and its programs are the point's, and it is
# still the machine it was, with its id, its address and its public port. After
# that it goes back in place again. A point of a machine it has nothing in
# common with is refused, and nothing changes. Then ROUNDS times any of the
# points, for any of the two machines, and at last with a program of the server
# killed on the way: the same command, given again, takes the machine there.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-tree.log") 2>&1
fail() { echo "FAILED: $*" >&2; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=30
sudo apt-get install -y -q libssl-dev >"$out/apt.log" 2>&1
# shellcheck disable=SC2046
gcc -O2 -Wall -static rewind-ci/blocks.c -o "$RUNNER_TEMP/blocks" $(pkg-config --static --libs libcrypto)
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name tree --json | id)
declare -A POINT STANDS DISKS SAID INSIDE PORT
inside() { timeout 180 vx machine exec "$M" -- sh -c "$1"; }
said() { vx machine get "$M" --json | jq -S .; }
# What the machine is to those who use it, seen from within.
its_own() { inside 'ip -o -4 addr show eth0; cat /sys/class/net/eth0/address'; }
disks() {
    local all
    all=$(inside '/blocks /dev/vd?') || return 1
    [ "$(grep -c ' sectors$' <<<"$all")" = 2 ] || { echo "not both disks were read" >&2; return 1; }
    echo "$all"
}
# A public port for the machine, and what it is now.
known() {
    until_so 60 inside true
    PORT[$M]=$(vx port get "$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)" --json | jq -r '"\(.address):\(.port)"')
    SAID[$M]=$(said)
    INSIDE[$M]=$(its_own)
}
# made NAME: a new machine of its own, from the image.
made() {
    local boot data
    boot=$(vx disk from-image docker.io/library/busybox:1.37 --name "$1-boot" --json | id)
    data=$(vx disk create 512M --name "$1-data" --json | id)
    vx disk wait "$boot" >/dev/null
    vx disk wait "$data" >/dev/null
    M=$(vx machine create "$boot" --name tree --cpus 2 --memory 512M --net "eth0=$NET" --block "data=$data" --json -- \
        httpd -f -p 8080 -h /dev/shm | id)
    vx machine wait "$M" running >/dev/null
    known
    vx machine fs write "$M" /blocks --input "$RUNNER_TEMP/blocks" --mode 755
    D=$(inside 'for d in /sys/block/vd*; do [ "$(cat $d/size)" != 1048576 ] || echo "/dev/${d##*/}"; done')
    [ "$(wc -w <<<"$D")" = 1 ] || fail "which disk is the second: $D"
    CHECK="cat /dev/shm/word /word; sha256sum </dev/shm/held; sha256sum </held; dd if=$D bs=1M iflag=direct 2>/dev/null | sha256sum
        cat /proc/sys/kernel/random/boot_id; pidof httpd; ps -o pid,args | grep '[s]leep 1000' | sort -n"
}
disk_of() { vx point get "${POINT[$1]}" --json | jq -r --arg name "$2" '.disks[] | select(.name == $name) | .disk'; }
# made_from POINT: a new machine from it. It has the name of the first one: under
# another its init would write that name to its disk.
made_from() {
    local boot data
    boot=$(vx disk copy "$(disk_of "$1" boot)" --name "from-$1-boot" --json | id)
    data=$(vx disk copy "$(disk_of "$1" data)" --name "from-$1-data" --json | id)
    vx disk wait "$boot" >/dev/null
    vx disk wait "$data" >/dev/null
    M=$(vx machine create "$boot" --point "${POINT[$1]}" --name tree --net "eth0=$NET" --block "data=$data" --json | id)
    vx machine wait "$M" running >/dev/null
    known
}
# Writes the word $1 to the memory and the first disk, and random bytes over a
# part of the memory and of both disks.
work() {
    inside "echo $1 >/dev/shm/word; echo $1 >/word
        dd if=/dev/urandom of=/dev/shm/held bs=1M count=16 conv=notrunc 2>/dev/null
        dd if=/dev/urandom of=/held bs=1M count=16 conv=notrunc 2>/dev/null
        dd if=/dev/urandom of=$D bs=1M seek=$((RANDOM % 496)) count=16 conv=notrunc oflag=direct 2>/dev/null
        sync" || fail "$1: the machine does not write"
}
# Keeps what the machine is now under the name $1.
seen() {
    STANDS[$1]=$(inside "$CHECK") || fail "$1: the machine does not answer"
    at_rest >/dev/null || fail "$1: nothing to compare with"
    DISKS[$1]=$POINT_DISKS
}
taken() {
    work "$1"
    inside "setsid sleep 1000$2 >/dev/null 2>&1 </dev/null &"
    seen "$1"
    POINT[$1]=$(vx machine capture "$M" --name "$1" --json | id)
    vx point wait "${POINT[$1]}" >/dev/null
}
page() { [ "$(outside curl -fsS -m 1 "http://${PORT[$M]}/word" 2>/dev/null)" = "$1" ]; }
# Whether the machine is as $1 was, and is still itself.
is_at() {
    local stands
    stands=$(inside "$CHECK") || fail "$2: the machine does not answer"
    [ "$stands" = "${STANDS[$1]}" ] || { diff <(echo "${STANDS[$1]}") <(echo "$stands") || true; fail "$2: the machine is not at $1"; }
    POINT_DISKS=${DISKS[$1]}
    disks_stand || fail "$2: the disks are not those of $1"
    said | diff <(echo "${SAID[$M]}") - || fail "$2: vx machine get says something else"
    its_own | diff <(echo "${INSIDE[$M]}") - || fail "$2: it has not its own address"
    until_so 30 page "$(head -n 1 <<<"$stands")" || fail "$2: its port does not answer"
}
echo "round,to,started,command_ms,did_not_run_us" >"$out/machine-tree.csv"
# go POINT STARTED WHEN: STARTED is true when the machine has to be started from
# the point, false when it goes in place, and any when it may be either.
go() {
    local from ms started vmms
    vmms=$(pgrep -x virtax-vmm | sort -n)
    from=$(now_ms)
    vx machine rewind "$M" "${POINT[$1]}" --json >"$RUNNER_TEMP/said" 2>"$RUNNER_TEMP/words" ||
        { cat "$RUNNER_TEMP/said" "$RUNNER_TEMP/words"; fail "$3: no rewind to $1"; }
    ms=$(($(now_ms) - from))
    started=$(jq -r .started "$RUNNER_TEMP/said")
    [ "$2" = any ] || [ "$started" = "$2" ] || {
        sudo journalctl -u virtax-control --no-pager -o cat --since -20s | grep 'does not stand on' || true
        sudo journalctl -u virtax-worker --no-pager -o cat --since -20s | grep 'to the point in place' || true
        fail "$3: started is $started"
    }
    [ "$started" = true ] || [ "$(pgrep -x virtax-vmm | sort -n)" = "$vmms" ] || fail "$3: in place, and a VMM process changed"
    is_at "$1" "$3"
    echo "${ROUND:-0},$1,$started,$ms,$(jq -r .held_still_us "$RUNNER_TEMP/said")" >>"$out/machine-tree.csv"
    [ -n "${ROUND:-}" ] || echo "$3: at $1 after $ms ms, started: $started; every block, the memory, the programs, the id, the address and the port"
}

# A machine is started from a point it does not stand on once the cluster has
# the rules for it: these programs are put in the place of the release's, and
# the cluster raises its rules when all of them have said so.
rules() { [ "$(vx cluster version --json | jq -r .rules)" -ge 14 ]; }
until_so 120 rules || { vx cluster version; fail "the cluster's rules are not raised"; }

made first
A=$M
taken a1 1
taken a2 2
made_from a1
B=$M
[ "$B" != "$A" ] || fail "no machine of its own"
is_at a1 "the second machine"
taken b1 3
work b-runs-on
seen b-now

echo "== in place to a point another machine of its tree took, and back"
M=$A
work over
go b1 false "the first machine"
M=$B is_at b-now "the second machine, meanwhile"
work over
go a2 false "back to its own later point"
taken a3 4
work over
go a3 false "to a point taken since"
work over
go a2 false "to the one before"
go a3 false "and to the later one"
M=$B
go a2 false "the second machine, to a later point of the first"
taken b2 5
work over
go b2 false "the second machine, in place"
M=$A
is_at a3 "the first machine, meanwhile"

echo "== hibernated, awake again, paused, stopped"
work over
vx machine hibernate "$M" --wait >/dev/null
go a1 true "hibernated"
taken a4 6
work over
vx machine hibernate "$M" --wait >/dev/null
vx machine wake "$M" --wait >/dev/null
work over
go a4 false "hibernated and awake again"
vx machine pause "$M" --wait >/dev/null
go a2 true "paused"
work over
vx machine stop "$M" --wait >/dev/null
go a3 true "stopped"
vx machine stop "$M" --wait >/dev/null
vx machine start "$M" --wait >/dev/null
until_so 60 inside true
go b1 true "stopped and started"

echo "== a point whose memory is merged with that of later ones"
for n in $(seq 40); do
    inside "echo $n >/dev/shm/word"
    vx point wait "$(vx machine capture "$M" --name "more-$n" --json | id)" >/dev/null
done
go b1 any "with 40 points taken since"
go a1 any "to the first point there is"

echo "== refused, and nothing changes"
made other
taken c1 7
M=$A
work kept
seen kept
VMMS=$(pgrep -x virtax-vmm | sort -n)
if SAYS=$(vx machine rewind "$M" "${POINT[c1]}" 2>&1); then fail "it was not refused: $SAYS"; fi
echo "$SAYS"
grep -q 'nothing in common' <<<"$SAYS" || fail "refused in other words"
is_at kept "after the refusal"
[ "$(pgrep -x virtax-vmm | sort -n)" = "$VMMS" ] || fail "a refusal changed a VMM process"

echo "== another disk in the place of the point's is not written over"
OWN=$(said | jq -r '[.. | objects | select(.name? == "data") | .disk // empty][0]')
[ -n "$OWN" ] || fail "which disk is data"
OTHER=$(vx disk create 512M --name another --json | id)
vx disk wait "$OTHER" >/dev/null
second() { [ "$(inside "cat /sys/block/${D##*/}/size 2>/dev/null || echo none")" = "$1" ]; }
swapped() {
    vx machine unplug "$M" data >/dev/null
    until_so 60 second none || fail "the disk does not go"
    vx machine plug "$M" block data "$1" >/dev/null
    until_so 60 second 1048576 || fail "the disk does not come"
}
swapped "$OTHER"
work other-disk
WAS=$(inside "dd if=$D bs=1M iflag=direct 2>/dev/null | sha256sum")
if SAYS=$(vx machine rewind "$M" "${POINT[a1]}" 2>&1); then fail "the other disk was written over: $SAYS"; fi
echo "$SAYS"
grep -q 'is another one than the point' <<<"$SAYS" || fail "refused in other words"
[ "$(inside "dd if=$D bs=1M iflag=direct 2>/dev/null | sha256sum")" = "$WAS" ] || fail "the other disk is not what it was"
swapped "$OWN"
SAID[$M]=$(said)
go a1 any "with its own disk again"

echo "== $rounds times any point, for any of the two"
all=(a1 a2 a3 a4 b1 b2)
SECONDS=0
for ROUND in $(seq "$rounds"); do
    M=$A
    [ $((RANDOM % 2)) = 0 ] || M=$B
    work over
    go "${all[RANDOM % ${#all[@]}]}" any "round $ROUND"
    [ $((ROUND % 10)) != 0 ] || echo "round $ROUND after $SECONDS s"
done
echo "$(awk -F, '$1 > 0 && $3 == "true"' "$out/machine-tree.csv" | wc -l) of $rounds were starts, the others in place: each time exactly the point"
unset ROUND

echo "== a program of the server is killed on the way"
M=$A
go a3 any "before that"
# The word in memory and that on the disk are written together: the machine never
# runs with the one of a point and the other of what was before.
whole() {
    local phase words
    phase=$(vx machine get "$M" --json | jq -r .phase) || return 1
    if [ "$phase" = stopped ]; then LEFT="stopped"; return 0; fi
    [ "$phase" = running ] || return 1
    words=$(timeout 10 vx machine exec "$M" -- sh -c 'echo 3 >/proc/sys/vm/drop_caches; cat /dev/shm/word /word' 2>/dev/null) || return 1
    [ "$(wc -l <<<"$words")" = 2 ] || return 1
    [ "$(sort -u <<<"$words" | wc -l)" = 1 ] || fail "it runs with the memory of one point and the disk of another: $(paste -sd ' ' <<<"$words")"
    LEFT="running, at $(head -n 1 <<<"$words")"
}
again() { vx machine rewind "$M" "${POINT[$1]}" >"$RUNNER_TEMP/words" 2>&1; }
to=b1
for n in $(seq 6); do
    for unit in worker storage control; do
        work "over-$n-$unit"
        at=$((RANDOM % (n % 2 ? 250 : 900)))
        vx machine rewind "$M" "${POINT[$to]}" >"$RUNNER_TEMP/first" 2>&1 &
        first=$!
        sleep "$(printf '0.%03d' "$at")"
        sudo systemctl kill --kill-whom=main -s KILL "virtax-$unit"
        if wait "$first"; then answer="it went"; else answer=$(tail -n 1 "$RUNNER_TEMP/first"); fi
        sleep 3
        sudo systemctl reset-failed "virtax-$unit" || true
        until_so 60 systemctl is-active --quiet virtax-worker virtax-storage virtax-control || fail "virtax-$unit does not come back"
        until_so 180 whole || { vx machine get "$M" || true; fail "the $unit killed after $at ms: neither stopped nor running"; }
        echo "the $unit killed after $at ms: $LEFT; the command said: $answer"
        until_so 180 again "$to" || { cat "$RUNNER_TEMP/words"; fail "the $unit killed after $at ms: the same command does not take it there"; }
        is_at "$to" "the $unit killed after $at ms, the command given again"
        if [ "$to" = b1 ]; then to=a3; else to=b1; fi
    done
done
M=$B
until_so 60 inside true || fail "the second machine does not answer"
only_our_vmms
echo PROVED machine-tree
