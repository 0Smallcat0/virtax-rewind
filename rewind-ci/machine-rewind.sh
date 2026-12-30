#!/bin/bash
# One machine, made with the documented commands, goes back to its point with
# one command: every block of its disks, its memory and its running programs
# are the point's, and its id, address, public port and VMM process stay. With
# a second point taken, it goes to the first of them, and then to the second.
# What cannot go back is refused, and the machine runs on as it was.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-rewind.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
vx disk wait "$BOOT"
M=$(vx machine create "$BOOT" --name web-1 --cpus 2 --memory 512M --net "eth0=$NET" --json -- \
    sh -c 'mkdir -p /www && echo first >/www/index.html && exec httpd -f -p 8080 -h /www' | id)
vx machine wait "$M" running
PORT=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
AT=$(vx port get "$PORT" --json | jq -r '"\(.address):\(.port)"')
inside() { timeout 120 vx machine exec "$M" -- sh -c "$1"; }
answers() { [ "$(outside curl -fsS -m 2 "http://$AT/" 2>/dev/null)" = "$1" ]; }
until_so 30 answers first
# Every command in the machine has mounts of its own: /dev/shm is memory they all
# share.
memory() { inside 'sha256sum </dev/shm/held; cat /dev/shm/word'; }
said() { vx machine get "$M" --json | jq -S .; }
vmm_of() { pgrep -af virtax-vmm; }
count() { inside 'cat /dev/shm/n'; }
# How often the machine was given new random numbers, as its kernel logged it.
given() { inside 'dmesg | grep -c "random bytes given" || true'; }

inside 'head -c 150000000 /dev/urandom >/dev/shm/held && echo point >/dev/shm/word'
inside 'setsid sh -c "n=0; while :; do n=\$((n+1)); echo \$n >/dev/shm/n.new; mv /dev/shm/n.new /dev/shm/n; usleep 100000; done" >/dev/null 2>&1 </dev/null &'
sleep 1
memory >"$out/memory-point.txt"
inside 'ip addr show eth0; cat /proc/sys/kernel/random/boot_id; pidof httpd' >"$out/inside-point.txt"
cat "$out/inside-point.txt"
at_rest || fail "no point to compare with"
echo "$POINT_DISKS" >"$out/disks-point.txt"
FROM=$(count)
GIVEN=$(given)
POINT=$(vx machine capture "$M" --name before --json | id)
vx point wait "$POINT"
TO=$(count)
said >"$out/machine-point.json"
vmm_of >"$out/vmm-point.txt"
cat "$out/vmm-point.txt"

echo "== wrecked, then taken back"
inside 'head -c 150000000 /dev/urandom >/dev/shm/held; echo after >/dev/shm/word; echo second >/www/index.html; dd if=/dev/urandom of=/more bs=1M count=64 2>/dev/null; sync'
answers second || fail "the change does not show"
! disks_stand >"$out/disks-changed.txt" && [ -s "$out/disks-changed.txt" ] || fail "the disks did not change"
BEFORE=$(count)
inside 'rm -rf /www /etc /bin' || true
! answers second || fail "the machine is not wrecked"
timed rewind vx machine rewind "$M" "$POINT"
AFTER=$(count) || fail "the machine does not answer"
until_so 10 answers first || fail "the port does not answer"
echo "the counter: $FROM to $TO at the point, $BEFORE before the rewind, $AFTER after it"
[ "$AFTER" -ge "$FROM" ] && [ "$AFTER" -lt "$BEFORE" ] || fail "the running program is not the point's"
memory | diff "$out/memory-point.txt" - || fail "the memory is not the point's"
inside 'ip addr show eth0; cat /proc/sys/kernel/random/boot_id; pidof httpd' | diff "$out/inside-point.txt" - || fail "the inside is not the point's"
disks_stand || fail "the disks are not the point's"
said | diff "$out/machine-point.json" - || fail "vx machine get says something else"
vmm_of | diff "$out/vmm-point.txt" - || fail "another VMM process runs"
echo "disks, memory, programs, id, address, port and VMM process are the point's"

echo "== again and again"
for round in $(seq 20); do
    inside "echo $round >/www/index.html; echo $round >/dev/shm/word; sync"
    answers "$round" || fail "round $round: the change does not show"
    from=$(now_ms)
    vx machine rewind "$M" "$POINT" >/dev/null
    until_so 10 answers first
    echo "round_ms $round $(($(now_ms) - from))"
done
memory | diff "$out/memory-point.txt" - || fail "the memory is not the point's after 21 rewinds"
disks_stand || fail "the disks are not the point's after 21 rewinds"

echo "== the clock, and what a new start would have"
inside 'date +%s' | { read -r at; d=$(($(date +%s) - at)); echo "the guest's clock is $d s behind"; [ "${d#-}" -le 2 ]; } || fail "the clock is not right"

again=$(given)
echo "new random numbers: $GIVEN times at the point, $again times after the last rewind to it"
[ "$again" = $((GIVEN + 1)) ] || fail "the machine is not given new random numbers"

echo "== refused, and nothing changed"
refused() {
    local words=$1 point=$2 said
    if said=$(vx machine rewind "$M" "$point" 2>&1); then fail "it was not refused: $said"; fi
    echo "$said"
    grep -Eq "$words" <<<"$said" || fail "refused in other words than: $words"
}
COPY=$(vx disk copy "$(vx point get "$POINT" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name web-2-boot --json | id)
vx disk wait "$COPY"
M2=$(vx machine create "$COPY" --point "$POINT" --name web-2 --net "eth0=$NET" --json | id)
vx machine wait "$M2" running

echo "== a machine made from a point goes back to its own"
FIRST=$M M=$M2
FIRST_AT=$AT FIRST_DISKS=$POINT_DISKS
PORT=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
AT=$(vx port get "$PORT" --json | jq -r '"\(.address):\(.port)"')
until_so 30 answers first || fail "the port of the machine made from a point does not answer"
inside 'echo own >/www/index.html; echo own >/dev/shm/word; head -c 50000000 /dev/urandom >/dev/shm/held; sync'
memory >"$out/memory-made.txt"
# The first read of the new page is a write as well: the time it was read.
answers own || fail "the new page does not show"
# The kernel first looks whether another has the new address of its net.
until_so 30 inside 'ip addr show eth0 | grep -q inet6 && ! ip addr show eth0 | grep -q tentative' || fail "the net of the machine made from a point does not settle"
inside 'ip addr show eth0; cat /proc/sys/kernel/random/boot_id; pidof httpd' >"$out/inside-made.txt"
at_rest || fail "no point of the machine made from a point to compare with"
OTHER=$(vx machine capture "$M" --name other --json | id)
vx point wait "$OTHER"
said >"$out/machine-made.json"
vmm_of >"$out/vmm-made.txt"
for round in $(seq 5); do
    inside "echo $round >/www/index.html; echo $round >/dev/shm/word; head -c 50000000 /dev/urandom >/dev/shm/held; head -c 32000000 /dev/urandom >/blob; sync"
    answers "$round" || fail "made from a point, round $round: the change does not show"
    vx machine rewind "$M" "$OTHER" || fail "the machine made from a point does not go back to its own"
    until_so 10 answers own || fail "made from a point, round $round: the port does not answer"
    memory | diff "$out/memory-made.txt" - || fail "made from a point, round $round: the memory is not the point's"
done
inside 'ip addr show eth0; cat /proc/sys/kernel/random/boot_id; pidof httpd' | diff "$out/inside-made.txt" - || fail "made from a point: the inside is not the point's"
disks_stand || fail "made from a point: the disks are not the point's"
said | diff "$out/machine-made.json" - || fail "made from a point: vx machine get says something else"
vmm_of | diff "$out/vmm-made.txt" - || fail "made from a point: another VMM process runs"
echo "5 times its own point, in the same VMM process"
M=$FIRST AT=$FIRST_AT POINT_DISKS=$FIRST_DISKS

inside 'echo kept >/www/index.html; echo kept >/dev/shm/word'
LATER=$(vx machine capture "$M" --name later --json | id)
vx point wait "$LATER"
inside 'sha256sum </dev/shm/held' >"$out/memory-later.txt"
inside 'echo later >/www/index.html; echo later >/dev/shm/word; head -c 150000000 /dev/urandom >/dev/shm/held; sync'

echo "== to the earlier of two points, and to the later one again"
vx machine rewind "$M" "$POINT" || fail "no rewind to the earlier point"
until_so 10 answers first || fail "at the earlier point: the port does not answer"
at=$(memory) || fail "at the earlier point: the machine does not answer"
diff "$out/memory-point.txt" - <<<"$at" || fail "at the earlier point: the memory is not its own"
disks_stand || fail "the disks are not the earlier point's"
inside 'echo between >/www/index.html; echo between >/dev/shm/word; head -c 50000000 /dev/urandom >/dev/shm/held; sync'
vx machine rewind "$M" "$LATER" || fail "no rewind to the later point"
until_so 10 answers kept || fail "at the later point: the port does not answer"
at=$(memory) || fail "at the later point: the machine does not answer"
{ cat "$out/memory-later.txt"; echo kept; } | diff - <(echo "$at") || fail "at the later point: the memory is not its own"
vmm_of | grep -F "$(head -n 1 "$out/vmm-point.txt")" >/dev/null || fail "another VMM process runs"

echo "== the running machine's disk is copied, and the machine goes back at once"
# The worker is stopped for a moment, so that it hears of the copy and of the
# rewind at the same time: it must not take back what the copy is to read.
trap 'sudo systemctl kill -s CONT virtax-worker || true; node_logs "$out"' EXIT
copies=() hashes=()
for round in $(seq 10); do
    inside 'head -c 32000000 /dev/urandom >/blob; sync'
    hashes+=("$(inside 'sha256sum </blob')")
    sudo systemctl kill -s STOP virtax-worker
    copies+=("$(timeout 20 vx disk copy "$BOOT" --name "copy-$round" --json | id)")
    vx machine rewind "$M" "$LATER" >"$RUNNER_TEMP/said" 2>&1 &
    asked=$!
    sleep 0.5
    sudo systemctl kill -s CONT virtax-worker
    wait "$asked" || { cat "$RUNNER_TEMP/said"; fail "no rewind after a copy"; }
    ! inside 'ls /blob' >/dev/null 2>&1 || fail "the disks are not the later point's"
done
for round in $(seq 10); do
    vx disk wait "${copies[round - 1]}"
    C=$(vx machine create "${copies[round - 1]}" --name "copied-$round" --cpus 1 --memory 256M --net "eth0=$NET" --json -- sleep infinity | id)
    vx machine wait "$C" running || fail "the copy $round is not the disk as it was copied: no machine runs from it"
    got=$(timeout 120 vx machine exec "$C" -- sh -c 'sha256sum </blob') || got="no such file"
    [ "$got" = "${hashes[round - 1]}" ] || fail "the copy $round is not the disk as it was copied: $got"
    vx machine stop "$C" --wait
done
echo "each of 10 copies is the disk as it was copied"
until_so 10 answers kept || fail "after the copies: the port does not answer"
inside 'echo later >/www/index.html'
DATA=$(vx disk create 64M --name data --json | id)
vx disk wait "$DATA"
said >"$out/machine-unplugged.json"
vx machine plug "$M" block data "$DATA" --mount /data
SECONDS=0
until inside 'grep -q " /data " /proc/mounts'; do [ "$SECONDS" -lt 30 ] || fail "the disk is not plugged in"; sleep 0.2; done
refused 'are not those it had at the point' "$LATER"
answers later || fail "a refusal changed the machine"
inside 'grep -q " /data " /proc/mounts' || fail "a refusal took the disk away"
vx machine unplug "$M" data
SECONDS=0
until said | cmp -s "$out/machine-unplugged.json" - && ! inside 'grep -q " /data " /proc/mounts'; do
    [ "$SECONDS" -lt 30 ] || { said | diff "$out/machine-unplugged.json" - || true; fail "the disk is not taken out"; }
    sleep 0.2
done
# Refused, with nothing changed, until the machine has let go of the disk's data.
until_so 30 vx machine rewind "$M" "$LATER" || fail "no rewind once the disk is out"
until_so 10 answers kept
vmm_of | grep -F "$(head -n 1 "$out/vmm-point.txt")" >/dev/null || fail "another VMM process runs"

echo "== started from a point: it is stopped, and has started again"
begins() {
    vx machine rewind "$M" "$1" --json | jq -e .started >/dev/null || fail "$2: it was not started from the point"
    until_so 30 answers "$3" || fail "$2: the port does not answer"
}
vx machine stop "$M" --wait
begins "$LATER" "stopped" kept
{ cat "$out/memory-later.txt"; echo kept; } | diff - <(memory) || fail "started from the later point: the memory is not its own"
vx machine stop "$M" --wait
vx machine start "$M" --wait
begins "$LATER" "started again" kept
echo "== in place to a point of the machine made from its own"
VMM=$(vmm_of)
vx machine rewind "$M" "$OTHER" --json | tee "$out/other.json" | jq -e '.started != true' >/dev/null || fail "the other machine's point: it was started from the point"
[ "$(vmm_of)" = "$VMM" ] || fail "the other machine's point: another VMM process runs"
until_so 30 answers own || fail "the other machine's point: the port does not answer"
memory | diff "$out/memory-made.txt" - || fail "the other machine's point: the memory is not that point's"
only_our_vmms
echo PROVED machine-rewind
