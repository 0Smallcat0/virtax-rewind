#!/bin/bash
# After a rewind the machine is a machine like any other. ROUNDS times: two
# points are taken, work is done over them, and the machine goes back to one of
# the two. It is then captured, a new machine is made from that point, and the
# machine itself is hibernated and woken. Each time the memory, a program that
# has run all along and every block of the second disk are compared, on the
# machine and on the new one. Every ten rounds begin with a new machine: as in
# v0.1.25, what a removed point's disks hold takes its room in the pool for as
# long as the machine's own disk has it below, and the pool here is small.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-after.log") 2>&1
fail() { echo "FAILED: $*" >&2; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=50
sudo apt-get install -y -q libssl-dev >"$out/apt.log" 2>&1
# shellcheck disable=SC2046
gcc -O2 -Wall -static rewind-ci/blocks.c -o "$RUNNER_TEMP/blocks" $(pkg-config --static --libs libcrypto)
NET=$(vx network create --name after --json | id)
inside() { timeout 180 vx machine exec "$M" -- sh -c "$1"; }
M=""
fresh() {
    if [ -n "$M" ]; then
        vx machine stop "$M" --wait >/dev/null
        vx machine remove "$M" --disks all >/dev/null
    fi
    BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name "after-boot-$1" --json | id)
    DATA=$(vx disk create 512M --name "after-data-$1" --json | id)
    vx disk wait "$BOOT"
    vx disk wait "$DATA"
    M=$(vx machine create "$BOOT" --name after --cpus 2 --memory 512M --net "eth0=$NET" --block "data=$DATA" --json -- sleep infinity | id)
    vx machine wait "$M" running >/dev/null
    until_so 60 inside true
    vx machine fs write "$M" /blocks --input "$RUNNER_TEMP/blocks" --mode 755
    D=$(inside 'for d in /sys/block/vd*; do [ "$(cat $d/size)" != 1048576 ] || echo "/dev/${d##*/}"; done')
    [ "$(wc -w <<<"$D")" = 1 ] || fail "which disk is the second: $D"
    CHECK="cat /dev/shm/word /word; sha256sum </dev/shm/held; sha256sum </held; pidof sleep; cat /proc/sys/kernel/random/boot_id; /blocks $D"
}
stands() { inside "$CHECK" || fail "$1: the machine does not answer"; }
# Writes the word $1 and random bytes over 16 MiB each of the memory, the first
# disk's file system and a random place of the second disk.
work() {
    inside "echo $1 >/dev/shm/word; echo $1 >/word
        dd if=/dev/urandom of=/dev/shm/held bs=1M count=16 conv=notrunc 2>/dev/null
        dd if=/dev/urandom of=/held bs=1M count=16 conv=notrunc 2>/dev/null
        dd if=/dev/urandom of=$D bs=1M seek=$((RANDOM % 496)) count=16 conv=notrunc oflag=direct 2>/dev/null
        sync" || fail "$1: the machine does not write"
}
same() { [ "$1" = "$2" ] || { diff <(echo "$1") <(echo "$2") | head -n 20 || true; fail "$3"; }; }
captured() {
    local point
    point=$(vx machine capture "$M" --name "$1" --json | id)
    vx point wait "$point" >/dev/null
    echo "$point"
}
disk_of() { vx point get "$1" --json | jq -r --arg name "$2" '.disks[] | select(.name == $name) | .disk'; }
echo "round,to,rewind_ms,capture_ms,new_machine_ms,hibernate_and_wake_ms" >"$out/machine-after.csv"
SECONDS=0
for round in $(seq "$rounds"); do
    if [ $((round % 10)) = 1 ]; then fresh "$round"; fi
    declare -a point=() was=()
    for n in 0 1; do
        work "round-$round-$n"
        was[n]=$(stands "round $round, before point $n")
        point[n]=$(captured "p-$round-$n")
    done
    work "round-$round-over"
    to=$((RANDOM % 2))
    t0=$(now_ms)
    vx machine rewind "$M" "${point[$to]}" >/dev/null || fail "round $round: no rewind"
    t1=$(now_ms)
    same "${was[$to]}" "$(stands "round $round, after the rewind")" "round $round: the machine is not at the point"
    t2=$(now_ms)
    after=$(captured "after-$round") || fail "round $round: no point is taken after the rewind"
    t3=$(now_ms)
    boot=$(vx disk copy "$(disk_of "$after" boot)" --name "new-boot-$round" --json | id)
    data=$(vx disk copy "$(disk_of "$after" data)" --name "new-data-$round" --json | id)
    vx disk wait "$boot" >/dev/null
    vx disk wait "$data" >/dev/null
    new=$(vx machine create "$boot" --point "$after" --name after --net "eth0=$NET" --block "data=$data" --json | id)
    vx machine wait "$new" running >/dev/null || fail "round $round: the new machine does not run"
    t4=$(now_ms)
    same "${was[$to]}" "$(M=$new stands "round $round, the new machine")" "round $round: the new machine is not at the point"
    vx machine stop "$new" --wait >/dev/null
    vx machine remove "$new" --disks all >/dev/null
    t5=$(now_ms)
    vx machine hibernate "$M" --wait >/dev/null || fail "round $round: it does not hibernate"
    vx machine wake "$M" --wait >/dev/null || fail "round $round: it does not wake"
    t6=$(now_ms)
    same "${was[$to]}" "$(stands "round $round, awake")" "round $round: it did not wake as it was"
    echo "$round,$to,$((t1 - t0)),$((t3 - t2)),$((t4 - t3)),$((t6 - t5))" >>"$out/machine-after.csv"
    for gone in "${point[@]}" "$after"; do vx point remove "$gone" >/dev/null; done
    [ $((round % 5)) != 0 ] || echo "round $round after $SECONDS s: back, captured, a new machine, hibernated and woken: each as it was"
done
only_our_vmms
echo PROVED machine-after
