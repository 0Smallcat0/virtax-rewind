#!/bin/bash
# A program that has a part in a rewind is killed on the way. Whatever is left
# undone, the machine never runs with a memory that is not the memory of its
# disks: it is ended and says why, it went back whole, or it never set out.
#
# First with a step held open. Each write of the storage server takes 4 s to
# return: the VMM has answered that the machine can go back, the first disk is
# back, and nobody was told. Whichever of the two is killed then, the machine is
# ended. Or the storage server is stopped, before the VMM has had the end of its
# queues: with the worker killed the VMM still gets its answer ready and the
# machine is ended; with the storage server killed no disk was ordered back, and
# the machine runs on as it was. Then ROUNDS times at any moment.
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
# It is stopped with a sentence, its vmm is gone, and it starts from its disks.
ended_well() {
    local why
    why=$(said '.calledOff.why // ""')
    grep -Eq 'so it was ended|does not run on' <<<"$why" || fail "$1: it does not say why it ended: $why"
    ! sudo pgrep -af virtax-vmm | grep -F "$M" || fail "$1: its vmm still runs"
    [ -n "${2:-}" ] || echo "$1: $why"
}
runs_again() {
    systemctl is-active --quiet virtax-worker virtax-storage || sleep 3
    sudo systemctl reset-failed virtax-worker virtax-storage
    [ "$(said .phase)" = running ] || T=120 soon vx machine start "$M" --wait || fail "$1: it does not start again"
    until_so 60 inside 'grep -q " /data " /proc/mounts' 2>/dev/null || fail "$1: it does not start from its disks"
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

told=0
for round in 1 2 3; do
    for how in "worker stopped" "storage stopped" "worker slow" "storage slow"; do
        read -r victim hold <<<"$how"
        name="$victim-$hold-$round"
        what="the storage server $hold, the $victim killed, $round"
        point "$name"
        [ "$(page)" = "after-$name" ] || fail "$what: the page does not answer"
        storage=$(pid_of storage)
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
        kill -0 "$asked" 2>/dev/null || { cat "$RUNNER_TEMP/said"; fail "$what: the rewind did not wait for the disk"; }
        # A machine that is to be ended must give no answer from here on.
        (while :; do page || true; done) >"$RUNNER_TEMP/pages" &
        asks=$!
        sudo kill -KILL "$(pid_of "$victim")"
        sudo pkill -x strace || true
        [ "$victim" = storage ] || sudo kill -CONT "$storage"
        ! wait "$asked" || fail "$what: the rewind says that it is done"
        echo "$what: $(tail -n 1 "$RUNNER_TEMP/said")"
        settled "$what"
        kill "$asks"
        wait "$asks" 2>/dev/null || true
        if [ "$how" = "storage stopped" ]; then
            grep -q 'nothing of the machine went back' "$RUNNER_TEMP/said" || fail "$what: it does not say that nothing went back"
            [ "$OUTCOME" = "after-$name" ] || fail "$what: it is not as it was: $OUTCOME"
            ! grep -v "^after-$name\$" "$RUNNER_TEMP/pages" || fail "$what: it answered otherwise"
            echo "$what: it runs on as it was"
            runs_again "$what"
            continue
        fi
        [ ! -s "$RUNNER_TEMP/pages" ] || fail "$what: it ran on: $(sort "$RUNNER_TEMP/pages" | uniq -c | paste -sd ,)"
        [ "$OUTCOME" = ended ] || fail "$what: it ran on: $OUTCOME"
        ended_well "$what"
        runs_again "$what"
        disks=$(inside 'cat /www/index.html /data/index.html' | paste -sd ' ')
        echo "$what: started again, its two disks hold $disks"
        [ "$disks" != "point-$name after-$name" ] || told=$((told + 1))
    done
done
echo "$told times the first disk was back and the second was not"
[ "$told" -gt 0 ] || fail "no kill came between a disk and its answer"

back=0 stayed=0 ended=0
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
    ended) ended=$((ended + 1)); ended_well "$what" quiet ;;
    "point-$round") back=$((back + 1)) ;;
    "after-$round") stayed=$((stayed + 1)); [ "$rc" != 0 ] || fail "$what: said to be back and it is not" ;;
    *) fail "$what: it holds $OUTCOME" ;;
    esac
    echo "$what after $after s: $OUTCOME; the command ended with $rc: $(tail -n 1 "$RUNNER_TEMP/said" | cut -c1-200)"
    runs_again "$what"
done
echo "$rounds rounds: $back went back whole, $stayed never set out, $ended were ended"
only_our_vmms
echo PROVED machine-cut
