#!/bin/bash
# Writes held back on purpose. The host's disk is made slow for the storage
# server, or the storage server is stopped, while the guest writes past its
# cache; the rewind is asked for with those writes under way. Then the disk is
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
disks() { inside 'for d in /sys/block/vd*; do d=${d##*/}; echo "$d $(cat /sys/block/$d/size) $(dd if=/dev/$d bs=1M iflag=direct 2>/dev/null | sha256sum)"; done'; }
inside 'mkdir -p /m && mount -t tmpfs -o size=100m none /m && head -c 67108864 /dev/urandom >/m/held && head -c 268435456 /dev/urandom >/load; sync'
last=""
for _ in $(seq 20); do
    inside sync
    POINT_DISKS=$(disks)
    [ "$POINT_DISKS" != "$last" ] || break
    last=$POINT_DISKS
    sleep 6
done
[ "$POINT_DISKS" = "$last" ] || fail "the disks never came to rest"
echo "$POINT_DISKS"
MEMORY=$(inside 'sha256sum </m/held')
POINT=$(vx machine capture "$M" --name before --json | id)
vx point wait "$POINT"

STORAGE=$(systemctl show -p MainPID --value virtax-storage)
IFS=, read -r -a on <<<"$(findmnt -no SOURCE,MAJ:MIN -T /var/lib | awk '{print $1 "," $2}')"
WHOLE=/dev/$(lsblk -no PKNAME "${on[0]}" | head -n 1)
echo "the storage server is $STORAGE, on ${on[0]} of $WHOLE"
slow() { sudo systemctl set-property --runtime virtax-storage.service "IOWriteBandwidthMax=${1:+$WHOLE $1}"; }
# Direct writes from several programs at once over a file the point has, and
# reads into memory the point has: late ones of either would show.
WORK='for n in 0 1 2 3; do
    setsid sh -c "while :; do dd if=/dev/urandom of=/load bs=1M seek=$((n * 64)) count=64 conv=notrunc oflag=direct; done" >/dev/null 2>&1 </dev/null &
    setsid sh -c "while :; do dd if=/load of=/m/held bs=1M skip=$((n * 64)) count=64 conv=notrunc iflag=direct; done" >/dev/null 2>&1 </dev/null &
done; usleep 300000'
under_way() { inside 'cat /sys/block/vd*/inflight' | awk '{s += $1 + $2} END {print s + 0}'; }
stands() {
    [ "$(inside 'sha256sum </m/held')" = "$MEMORY" ] || fail "$1: the memory is not the point's"
    disks | diff <(echo "$POINT_DISKS") - || fail "$1: the disks are not the point's"
}
for how in slow stopped; do
    for round in $(seq "$rounds"); do
        inside "$WORK"
        if [ "$how" = slow ]; then
            slow 4M
            sleep 1
            held=$(under_way)
        else
            held=$(under_way)
            sudo kill -STOP "$STORAGE"
            sleep 0.2
        fi
        [ "$held" -gt 0 ] || fail "$how $round: nothing was under way"
        from=$(now_ms)
        vx machine rewind "$M" "$POINT" >"$RUNNER_TEMP/said" 2>&1 &
        asked=$!
        sleep 1.5
        if [ "$how" = slow ]; then slow; else sudo kill -CONT "$STORAGE"; fi
        if ! wait "$asked"; then cat "$RUNNER_TEMP/said"; fail "$how $round: the rewind"; fi
        took=$(($(now_ms) - from))
        stands "$how $round"
        sleep 1
        stands "$how $round, a second later"
        echo "$how $round: $held requests under way, back after $took ms, every block and the memory are the point's"
    done
done
only_our_vmms
echo PROVED machine-held
