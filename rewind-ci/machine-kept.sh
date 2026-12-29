#!/bin/bash
# What a rewind notes of a disk lives through all the storage server does by
# itself afterwards. A machine with five points, 256 MiB of its own in each, is
# taken back to the last and then to the second. Then one place of its disk is
# written over and over, which makes the server write checkpoints of the live
# layer's log and clean the log; everything the machine does not write is still
# read by what the rewind noted. The server is killed and started again, the
# points that were passed over are removed, and the room of their layers has to
# come back. After each of these every block of the disks is compared, and at
# the end the machine still goes to every point it has, a machine from each is
# right, and forty more points make the memory of the old ones merge.
#
# A checkpoint of a layer comes once 64 MiB went to its log: the release's own
# number, so 1.5 GiB written are enough, and nothing is set for this proof but
# the server's log, which tells of its checkpoints at "debug".
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-kept.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
sudo apt-get install -y -q libssl-dev >"$out/apt.log" 2>&1
# shellcheck disable=SC2046
gcc -O2 -Wall -static rewind-ci/blocks.c -o "$RUNNER_TEMP/blocks" $(pkg-config --static --libs libcrypto)
sudo mkdir -p /etc/systemd/system/virtax-storage.service.d
printf '[Service]\nEnvironment=VIRTAX_LOG=debug\n' | sudo tee /etc/systemd/system/virtax-storage.service.d/log.conf
sudo systemctl daemon-reload
sudo systemctl restart virtax-storage
STARTED=$(date +%s)

NET=$(vx network create --name kept --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name kept-boot --json | id)
DATA=$(vx disk create 2G --name kept-data --json | id)
vx disk wait "$BOOT"
vx disk wait "$DATA"
M=$(vx machine create "$BOOT" --name kept --cpus 2 --memory 512M --net "eth0=$NET" --block "data=$DATA" --json -- sleep infinity | id)
vx machine wait "$M" running >/dev/null
inside() { timeout 300 vx machine exec "$M" -- sh -c "$1"; }
until_so 60 inside true
vx machine fs write "$M" /blocks --input "$RUNNER_TEMP/blocks" --mode 755
D=$(inside 'for d in /sys/block/vd*; do [ "$(cat $d/size)" != 4194304 ] || echo "/dev/${d##*/}"; done')
[ "$(wc -w <<<"$D")" = 1 ] || fail "which disk is the second: $D"
disks() {
    local all
    all=$(inside '/blocks /dev/vd?') || return 1
    grep -q ' sectors$' <<<"$all" || { echo "no disk was read" >&2; return 1; }
    echo "$all"
}
# put WHERE HOW_MUCH: random bytes on the second disk, both in MiB.
put() { inside "dd if=/dev/urandom of=$D bs=1M seek=$1 count=$2 conv=notrunc oflag=direct 2>/dev/null"; }
used() { vx cluster pool --json | jq '[.volumes[].used | tonumber] | add / 1048576 | floor'; }
checkpoints() {
    sudo journalctl -u virtax-storage --since "@$STARTED" --no-pager -o cat >"$RUNNER_TEMP/said"
    grep -c "a checkpoint of the layer's log is written" "$RUNNER_TEMP/said" || true
}
CHECK='cat /dev/shm/word; sha256sum </dev/shm/held; cat /proc/sys/kernel/random/boot_id'
declare -A POINT DISKS STANDS
taken() {
    STANDS[$1]=$(inside "$CHECK") || fail "point $1: the machine does not answer"
    at_rest || fail "point $1: no point to compare with"
    DISKS[$1]=$POINT_DISKS
    POINT[$1]=$(vx machine capture "$M" --name "kept-$1" --json | id)
    vx point wait "${POINT[$1]}" >/dev/null
}
is_at() {
    local stands
    stands=$(inside "$CHECK") || fail "$2: the machine does not answer"
    [ "$stands" = "${STANDS[$1]}" ] || { diff <(echo "${STANDS[$1]}") <(echo "$stands") || true; fail "$2: the memory is not that of point $1"; }
    POINT_DISKS=${DISKS[$1]}
    if [ "$1" = now ]; then
        disks_stand || fail "$2: the disks are not what they were"
        echo "$2: every block and the memory are what they were"
    else
        disks_stand || fail "$2: the disks are not those of point $1"
        echo "$2: every block and the memory are those of point $1"
    fi
}
go() {
    vx machine rewind "$M" "${POINT[$1]}" >/dev/null || fail "$2: no rewind to point $1"
    is_at "$1" "$2"
}
# The server is killed, or stopped and started; the machine's disks come back.
again() {
    if [ "$1" = killed ]; then
        sudo systemctl kill -s KILL virtax-storage
    else
        sudo systemctl restart virtax-storage
    fi
    sleep 3
    until_so 60 systemctl is-active --quiet virtax-storage virtax-worker
    until_so 60 inside "dd if=$D of=/dev/null bs=4096 count=1 iflag=direct 2>/dev/null"
}

for n in 1 2 3 4 5; do
    put $((n * 256 - 256)) 256
    put 1536 16
    inside "echo point-$n >/dev/shm/word; head -c 8388608 /dev/urandom >/dev/shm/held; echo $n >/word; sync"
    taken "$n"
done
echo "== to the last point, and to the second"
put 256 64
go 5 "to the last"
put 0 64
go 2 "to an earlier one"

echo "== the log of the live layer written over 24 times"
before=$(checkpoints) held=$(used)
for _ in $(seq 24); do put 1792 64; done
until_so 60 eval "[ \$(checkpoints) -ge $((before + 4)) ]" || fail "the server wrote only $(($(checkpoints) - before)) checkpoints"
cleaned() { [ $(($(used) - held)) -le 640 ]; }
until_so 120 cleaned || fail "the log is not cleaned: of 1536 MiB written over 64 MiB of the disk, $(($(used) - held)) MiB are held"
echo "$(($(checkpoints) - before)) checkpoints written; 1536 MiB written, and the pool holds $(($(used) - held)) MiB more"
now=$(disks)
# Only what was written is another than at the point: 1792 to 1856 MiB.
elsewhere() { awk -v disk="${D##*/}" '!($1 == disk && $2 >= 448 && $2 < 464)'; }
diff <(elsewhere <<<"${DISKS[2]}") <(elsewhere <<<"$now") || fail "the disks are not those of point 2 where nothing was written"
[ "$now" != "${DISKS[2]}" ] || fail "what was written is not there"
DISKS[now]=$now
STANDS[now]=$(inside "$CHECK")
for how in killed restarted; do
    again "$how"
    is_at now "with the storage server $how"
done

echo "== the points that were passed over are removed"
held=$(used)
echo "the pool holds $held MiB"
for n in 3 4 5; do vx point remove "${POINT[$n]}" >/dev/null; done
# 768 MiB of blocks are theirs alone; their memory is less than a third of that.
back() { [ $((held - $(used))) -ge 700 ]; }
until_so 180 back || fail "the room of the passed over layers does not come back: the pool holds $(used) MiB of $held"
echo "the pool holds $(used) MiB: $((held - $(used))) MiB came back"
is_at now "with the points gone"
again killed
is_at now "with the points gone and the storage server killed"

echo "== all points there are"
taken 6
go 1 "to the first"
go 6 "to one taken after all this"
go 2 "to the second"
# A new machine from point $1. It has the name of the first one: under another its
# init would write that name to its disk.
new_from() {
    local boot data new
    boot=$(vx disk copy "$(vx point get "${POINT[$1]}" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name "new-boot-$1" --json | id)
    data=$(vx disk copy "$(vx point get "${POINT[$1]}" --json | jq -r '.disks[] | select(.name == "data") | .disk')" --name "new-data-$1" --json | id)
    vx disk wait "$boot" >/dev/null
    vx disk wait "$data" >/dev/null
    new=$(vx machine create "$boot" --point "${POINT[$1]}" --name kept --net "eth0=$NET" --block "data=$data" --json | id)
    vx machine wait "$new" running >/dev/null
    M=$new is_at "$1" "a new machine"
    vx machine stop "$new" --wait >/dev/null
    vx machine remove "$new" --disks all >/dev/null
}
for n in 1 2 6; do new_from "$n"; done

echo "== forty more points: the memory of the old ones is merged"
for n in $(seq 40); do
    inside "echo $n >/dev/shm/word"
    vx point wait "$(vx machine capture "$M" --name "more-$n" --json | id)" >/dev/null
done
# It is started from a point whose memory is merged, and goes to others in place.
merged() { vx machine rewind "$M" "${POINT[1]}" --json >"$RUNNER_TEMP/said" && [ "$(jq -r .started "$RUNNER_TEMP/said")" = true ]; }
merged || { sleep 20; merged; } || { cat "$RUNNER_TEMP/said"; fail "the memory of the first point is not merged"; }
is_at 1 "started from the first point"
again killed
new_from 1
only_our_vmms
echo PROVED machine-kept
