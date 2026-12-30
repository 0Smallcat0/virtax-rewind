#!/bin/bash
# Reads and writes held back on purpose. The host's disk is made slow for the
# storage server, for its reads alone or for both, or the storage server is
# stopped, while the guest reads and writes past its cache; the rewind is asked
# for with those under way. With the reads alone slow the disk itself could go
# back at once: only the wait keeps a read from landing late. Then the disk is
# let go again, and time is given for anything late to arrive: every block of
# the disks and the memory must be the point's.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'sudo systemctl kill -s CONT virtax-storage || true; node_logs "$out"' EXIT
exec > >(tee "$out/machine-held.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=10
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
vx disk wait "$BOOT"
M=$(vx machine create "$BOOT" --name web-1 --cpus 2 --memory 512M --net "eth0=$NET" --json -- sleep 1000000 | id)
vx machine wait "$M" running
inside() { timeout 180 vx machine exec "$M" -- sh -c "$1"; }
inside 'for file in /load /reads; do head -c 268435456 /dev/urandom >$file; done; sync
    echo 3 >/proc/sys/vm/drop_caches; head -c 209715200 /dev/urandom >/dev/shm/held' ||
    fail "no memory to compare with"
MEMORY=$(inside 'sha256sum </dev/shm/held; sha256sum </load')
at_rest || fail "no point to compare with"
POINT=$(vx machine capture "$M" --name before --json | id)
vx point wait "$POINT"

STORAGE=$(systemctl show -p MainPID --value virtax-storage)
POOL=/var/lib/virtax/pool.img
LIMITS=/sys/fs/cgroup$(systemctl show -p ControlGroup --value virtax-storage)/io.max
echo "the storage server is $STORAGE, its pool on $(findmnt -no SOURCE,MAJ:MIN -T "$POOL")"
# slow [READ [WRITTEN]]: the bytes it may read and write in a second of the disk
# its pool is on. One left out has no limit.
slow() {
    sudo systemctl set-property --runtime virtax-storage.service \
        "IOReadBandwidthMax=${1:+$POOL $1}" "IOWriteBandwidthMax=${2:+$POOL $2}"
    [ -z "${1:-}" ] || grep "rbps=$1 wbps=${2:-max}" "$LIMITS" ||
        fail "the disk is not slow: $(cat "$LIMITS")"
}
# Direct writes from several programs at once over a file the point has, and
# direct reads into memory that held bytes at the point and is let go first: a
# late one of either would show.
WORK='rm /dev/shm/held; for n in 0 1 2 3; do
    setsid sh -c "while :; do dd if=/dev/urandom of=/load bs=1M seek=$((n * 64)) count=64 conv=notrunc oflag=direct; done" >/dev/null 2>&1 </dev/null &
    setsid sh -c "while :; do dd if=/reads of=/dev/null bs=4M skip=$((n * 16)) count=16 iflag=direct; done" >/dev/null 2>&1 </dev/null &
done; usleep 300000'
count() { awk '{r += $1; w += $2} END {print r + 0, w + 0}' "$@"; }
under_way() {
    read -r reads writes < <(inside 'cat /sys/block/vd*/inflight' | count)
    [ "${reads:-0}" -ge 2 ] && { [ "$how" = reads ] || [ "${writes:-0}" -ge 2 ]; }
}
# Under way and hardly moving: what the host still has in its cache is read as
# fast as ever, with the disk as slow as it is.
sectors_read() { inside 'cat /sys/block/vd*/stat' | awk '{n += $3} END {print n + 0}'; }
held_up() {
    local before after
    under_way && before=$(sectors_read) && sleep 0.5 && after=$(sectors_read) && under_way &&
        [ $((after - before)) -lt 1024 ]
}
stands() {
    now=$(inside 'sha256sum </dev/shm/held; sha256sum </load') || fail "$1: the machine does not answer"
    [ "$now" = "$MEMORY" ] || fail "$1: the memory is not the point's"
    disks_stand || fail "$1: the disks are not the point's"
}
for how in reads slow stopped; do
    for round in $(seq "$rounds"); do
        inside "$WORK"
        if [ "$how" != stopped ]; then
            if [ "$how" = reads ]; then slow 250000; else slow 250000 250000; fi
            # What the host has in its cache needs no disk. It is emptied once
            # the disk is slow: before that, a fast disk fills it again at once.
            echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
            # The storage server takes writes into its own memory until its
            # room for them is full. From then on they wait for the disk.
            until_so 90 held_up || fail "$how $round: held up are only ${reads:-0} reads, ${writes:-0} writes"
        else
            # Asked for before the server is stopped, counted after: what is
            # under way then can not come to its end.
            inside 'echo ready; usleep 700000; cat /sys/block/vd*/inflight' >"$RUNNER_TEMP/inflight" &
            counts=$!
            until_so 10 grep -q ready "$RUNNER_TEMP/inflight"
            sudo kill -STOP "$STORAGE"
            wait "$counts" || fail "$how $round: the guest does not count"
            read -r reads writes < <(tail -n +2 "$RUNNER_TEMP/inflight" | count)
        fi
        [ $((reads + writes)) -gt 0 ] || fail "$how $round: nothing was under way"
        from=$(now_ms)
        vx machine rewind "$M" "$POINT" >"$RUNNER_TEMP/said" 2>&1 &
        asked=$!
        sleep 1.5
        waits=no
        ! kill -0 "$asked" 2>/dev/null || waits=yes
        if [ "$how" != stopped ]; then slow; else sudo kill -CONT "$STORAGE"; fi
        if ! wait "$asked"; then cat "$RUNNER_TEMP/said"; fail "$how $round: the rewind"; fi
        took=$(($(now_ms) - from))
        stands "$how $round"
        sleep 1
        stands "$how $round, a second later"
        [ "$waits" = yes ] || fail "$how $round: the rewind did not wait for what was under way"
        echo "$how $round: $reads reads and $writes writes under way, back after $took ms, every block and the memory are the point's"
    done
done
only_our_vmms
echo PROVED machine-held
