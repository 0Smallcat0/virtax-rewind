#!/bin/bash
# A program that has a part in a rewind is killed on the way. Whatever is left
# undone, the machine never runs with a memory that is not the memory of its
# disks: it is held still until the same rewind is finished, by the worker that
# began it or by the next one, or it never set out.
#
# First with a step held open, in each of the places it can be left at:
# - stopped: the storage server is, before the VMM has had the end of its
#   queues. With the worker killed the VMM still gets its answer ready, and the
#   next worker takes the machine back. With the storage server killed no disk
#   was ordered back, and the machine runs on as it was.
# - slow: each write of the storage server takes 4 s to return. The first disk
#   is back, the second is not, and nobody was told.
# - late: both disks are back, and the VMM is stopped before it is told to take
#   the memory back.
# Then ROUNDS times at any moment.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'sudo pkill -x strace || true; sudo systemctl kill -s CONT virtax-storage || true; node_logs "$out"' EXIT
exec > >(tee "$out/machine-cut.log") 2>&1
fail() { echo "FAILED: $*"; waits_for >"$out/waits.log" 2>&1 || true; exit 1; }
# What the programs of the server are waiting for, and what room is left.
waits_for() {
    df -h; free -m
    timeout -k 5 20 vx machine get "$M"
    ps -eLo pid,tid,stat,wchan:32,etimes,comm,args | cut -c1-200 | grep -E 'virtax|vx |timeout'
    for pid in $(pgrep -x 'virtax-vmm|virtax-storage|virtax-worker'); do
        echo "== $pid $(cat "/proc/$pid/comm")"
        sudo sh -c "tail -n +1 /proc/$pid/task/*/stack"
    done
}
# Nothing here takes long. What does is a failure, and says where.
soon() { timeout -k 5 "${T:-60}" "$@" || { local rc=$?; [ "$rc" -lt 124 ] || echo "not done after ${T:-60} s: $1 $2 $3" >&2; return "$rc"; }; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=40
sudo apt-get install -y -q strace >"$out/strace.log" 2>&1
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
DATA=$(vx disk create 1G --name data --json | id)
vx disk wait "$BOOT"
vx disk wait "$DATA"
M=$(vx machine create "$BOOT" --name web-1 --cpus 2 --memory 512M --net "eth0=$NET" --json -- \
    sh -c 'mkdir -p /www && exec httpd -f -p 8080 -h /www' | id)
vx machine wait "$M" running
vx machine plug "$M" block data "$DATA" --mount /data
PORT=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
AT=$(vx port get "$PORT" --json | jq -r '"\(.address):\(.port)"')
inside() { soon vx machine exec "$M" -- sh -c "$1"; }
page() { outside curl -fsS -m 1 "http://$AT/" 2>/dev/null; }
said() { soon vx machine get "$M" --json | jq -r "$1"; }
until_so 30 inside 'grep -q " /data " /proc/mounts'

# The same word and the same 32 MiB in memory and on both disks.
fresh() {
    inside "head -c 33554432 /dev/urandom >/dev/shm/held; cp /dev/shm/held /held; cp /dev/shm/held /data/held
        for at in /dev/shm /www /data; do echo $1 >\$at/index.html; done; sync"
}
# What is in memory, on the first disk and on the second, one line each.
holds() {
    T=10 inside 'sync; echo 3 >/proc/sys/vm/drop_caches
        for at in "/dev/shm /dev/shm" "/www /" "/data /data"; do
            set -- $at; echo "$(cat $1/index.html) $(sha256sum <$2/held)"
        done'
}
# Waits until the machine is stopped, or runs and answers: OUTCOME.
settled() {
    local end=$((SECONDS + 120)) all
    while [ "$SECONDS" -lt "$end" ]; do
        if [ "$(said .phase)" = stopped ]; then OUTCOME=ended; return; fi
        if all=$(holds 2>/dev/null) && [ "$(wc -l <<<"$all")" = 3 ]; then
            [ "$(sort -u <<<"$all" | wc -l)" = 1 ] ||
                fail "$1: it ran on with a memory that is not its disks': $(cut -c1-24 <<<"$all" | paste -sd ,)"
            OUTCOME=$(head -n 1 <<<"$all" | cut -d ' ' -f 1)
            return
        fi
        sleep 0.3
    done
    vx machine get "$M"
    fail "$1: neither stopped nor running after 120 s"
}
runs_on() {
    systemctl is-active --quiet virtax-worker virtax-storage || sleep 3
    sudo systemctl reset-failed virtax-worker virtax-storage
    until_so 60 eval '[ "$(said .phase)" = running ]' || fail "$1: it is not said to run"
    until_so 60 inside 'grep -q " /data " /proc/mounts' 2>/dev/null || fail "$1: its second disk is gone"
}
pid_of() { systemctl show -p MainPID --value "virtax-$1"; }
point() {
    # The last one, or the points of all rounds fill the pool.
    [ -z "${POINT:-}" ] || soon vx point remove "$POINT" >/dev/null || fail "$1: the last point is not removed"
    fresh "point-$1" || fail "$1: the machine does not write before the point"
    POINT=$(soon vx machine capture "$M" --name "p-$1" --json | id) || fail "$1: no point is taken"
    T=120 soon vx point wait "$POINT" || fail "$1: the point is not ready"
    fresh "after-$1" || fail "$1: the machine does not write after the point"
}

# The VMM that runs processors: the spare ones have none.
vmm_of() {
    local pid
    for pid in $(pgrep -x virtax-vmm); do
        ! cat /proc/"$pid"/task/*/comm 2>/dev/null | grep -q '^virtax-cpu-' || echo "$pid"
    done
}
# How often a unit logged these words since $SINCE.
logged() { sudo journalctl -u "virtax-$1" --since "@$SINCE" --no-pager -o cat | grep -c "$2" || true; }
for round in 1 2 3; do
    for how in "worker stopped" "storage stopped" "worker slow" "storage slow" "worker late" "storage late"; do
        read -r victim hold <<<"$how"
        name="$victim-$hold-$round"
        what="the storage server $hold, the $victim killed, $round"
        [ "$hold" != late ] || what="the VMM stopped with the disks back, the $victim killed, $round"
        point "$name"
        [ "$(page)" = "after-$name" ] || fail "$what: the page does not answer"
        storage=$(pid_of storage) vmm=$(vmm_of)
        [ "$(wc -w <<<"$vmm")" = 1 ] || fail "$what: not one VMM runs the machine: $vmm"
        SINCE=$(date +%s)
        if [ "$hold" = stopped ]; then
            sudo kill -STOP "$storage"
        else
            sudo strace -f -qq -e trace=pwrite64 -e inject=pwrite64:delay_exit=4000000 -o /dev/null -p "$storage" >>"$out/strace.log" 2>&1 &
            until_so 20 eval 'grep -q "^TracerPid:.*[1-9]" /proc/$storage/status' || fail "$what: its writes are not slow"
        fi
        timeout -k 5 100 vx machine rewind "$M" "$POINT" >"$RUNNER_TEMP/said" 2>&1 &
        asked=$!
        until_so 20 eval '! page >/dev/null' || fail "$what: the machine is not held still"
        sleep 2
        if [ "$hold" = late ]; then
            sudo kill -STOP "$vmm"
            until_so 40 eval '[ "$(logged storage "a volume is rewound")" = 2 ]' || fail "$what: the disks do not go back"
            sleep 1
        fi
        kill -0 "$asked" 2>/dev/null || { cat "$RUNNER_TEMP/said"; fail "$what: the rewind did not wait"; }
        # Whatever answers from here on is what the machine runs on as.
        (while :; do page || true; done) >"$RUNNER_TEMP/pages" &
        asks=$!
        sudo kill -KILL "$(pid_of "$victim")"
        from=$(now_ms)
        sudo pkill -x strace || true
        [ "$victim" = storage ] || sudo kill -CONT "$storage"
        [ "$hold" != late ] || sudo kill -CONT "$vmm"
        rc=0
        wait "$asked" || rc=$?
        echo "$what: the command ended with $rc: $(tail -n 1 "$RUNNER_TEMP/said")"
        settled "$what"
        took=$(($(now_ms) - from))
        kill "$asks"
        wait "$asks" 2>/dev/null || true
        [ "$(vmm_of)" = "$vmm" ] || fail "$what: another VMM process runs"
        runs="point-$name"
        [ "$how" != "storage stopped" ] || runs="after-$name"
        [ "$OUTCOME" = "$runs" ] || fail "$what: it ran on as $OUTCOME and not as $runs"
        ! grep -v "^$runs\$" "$RUNNER_TEMP/pages" || fail "$what: it answered otherwise"
        if [ "$how" = "storage stopped" ]; then
            [ "$rc" != 0 ] && grep -q 'nothing of the machine went back' "$RUNNER_TEMP/said" || fail "$what: it does not say that nothing went back"
            echo "$what: it runs on as it was"
        else
            finished="the machine was left on its way back to the point: it is finished"
            [ "$how" != "storage slow" ] || finished="the machine is halfway back to the point and held still"
            [ "$how" = "storage late" ] || [ "$(logged worker "$finished")" -gt 0 ] || fail "$what: it was not left on its way"
            echo "$what: the same rewind was finished, $took ms after the kill, in the same VMM process"
        fi
        runs_on "$what"
    done
done

back=0 stayed=0
for round in $(seq "$rounds"); do
    victim=worker
    [ $((round % 2)) = 0 ] || victim=storage
    after=$(printf '0.%03d' $((RANDOM % 90)))
    what="at any moment, the $victim killed, $round"
    point "$round"
    pid=$(pid_of "$victim")
    timeout -k 5 100 vx machine rewind "$M" "$POINT" >"$RUNNER_TEMP/said" 2>&1 &
    asked=$!
    sudo sh -c "sleep $after; kill -KILL $pid"
    rc=0
    wait "$asked" || rc=$?
    settled "$what"
    case $OUTCOME in
    ended) fail "$what: it was ended: $(said '.calledOff.why // ""')" ;;
    "point-$round") back=$((back + 1)) ;;
    "after-$round") stayed=$((stayed + 1)); [ "$rc" != 0 ] || fail "$what: said to be back and it is not" ;;
    *) fail "$what: it holds $OUTCOME" ;;
    esac
    echo "$what after $after s: $OUTCOME; the command ended with $rc: $(tail -n 1 "$RUNNER_TEMP/said" | cut -c1-200)"
    runs_on "$what"
done
echo "$rounds rounds: $back went back whole, $stayed never set out, none was ended"
only_our_vmms
echo PROVED machine-cut
