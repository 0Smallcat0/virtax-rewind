#!/bin/bash
# Three things a machine's owner meets sooner or later. Two rewinds ordered at
# the same moment, to two points, while the machine writes: its disk and its
# memory are of one and the same point afterwards. A timer of the machine goes
# on from where it was at the point, though the clock says the time it is now.
# And a download that a rewind cuts off ends with an error at its caller, with
# the length announced and without: never as a short file that looks whole.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-more.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=10
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
vx disk wait "$BOOT"
M=$(vx machine create "$BOOT" --name web-1 --cpus 2 --memory 1G --net "eth0=$NET" --json -- sh -c \
    'cat >/send.sh <<"END"
#!/bin/sh
while read -r line && [ "${#line}" -gt 1 ]; do :; done
printf "HTTP/1.0 200 OK\r\n\r\n"
exec cat /www/big
END
    chmod +x /send.sh; mkdir -p /www; (exec nc -lk -p 8081 -e /send.sh) &
    exec httpd -f -p 8080 -h /www' | id)
vx machine wait "$M" running
inside() { timeout 120 vx machine exec "$M" -- sh -c "$1"; }
port() { vx port get "$(vx port allocate "$RANGE" tcp --to "$M:eth0:$1" --json | id)" --json | jq -r '"\(.address):\(.port)"'; }
taken() {
    local point
    point=$(vx machine capture "$M" --name "$1" --json | id)
    vx point wait "$point" >/dev/null
    echo "$point"
}

echo "== two rewinds at the same moment, $rounds times"
# What says which point the machine is of: a word and 8 MiB of random bytes, on
# the disk and in the memory.
stand() {
    inside "echo $1 >/word; echo $1 >/dev/shm/word; head -c 8388608 /dev/urandom >/held; cp /held /dev/shm/held; sync
        sha256sum </held"
}
declare -A POINT SUM
SUM[a]=$(stand a)
POINT[a]=$(taken a)
SUM[b]=$(stand b)
POINT[b]=$(taken b)
order() { vx machine rewind "$M" "${POINT[$1]}" --json >"$RUNNER_TEMP/$1.said" 2>&1; }
declare -A WENT=([a]=0 [b]=0)
for round in $(seq "$rounds"); do
    stand later >/dev/null
    vx machine exec "$M" -- sh -c '(while :; do dd if=/dev/urandom of=/junk bs=1M count=16 conv=fsync; cp /junk /dev/shm/junk
        echo later >/word; echo later >/dev/shm/word; done) >/dev/null 2>&1 &'
    sleep 1
    order a & a=$!
    order b & b=$!
    did=""
    wait "$a" && did+=a || echo "round $round: to a: $(cat "$RUNNER_TEMP/a.said")"
    wait "$b" && did+=b || echo "round $round: to b: $(cat "$RUNNER_TEMP/b.said")"
    [ -n "$did" ] || fail "round $round: neither went"
    # The disk's own bytes, not what the memory holds of them.
    found=$(inside 'echo 3 >/proc/sys/vm/drop_caches; cat /word /dev/shm/word; sha256sum </held; sha256sum </dev/shm/held
        [ ! -e /junk ] && [ ! -e /dev/shm/junk ] || echo junk')
    at=$(head -n 1 <<<"$found")
    [[ -n "$at" && "$did" == *"$at"* ]] || fail "round $round: went to '$did', stands at '$at'"
    [ "$found" = "$(printf '%s\n' "$at" "$at" "${SUM[$at]}" "${SUM[$at]}")" ] ||
        fail "round $round: the disk and the memory are not both of point $at: $found"
    WENT[$at]=$((WENT[$at] + 1))
    echo "round $round: carried out: $did; disk and memory are both of point $at"
done
echo "$rounds of $rounds: the disk and the memory are of the same point (a ${WENT[a]} times, b ${WENT[b]} times)"

echo "== a timer goes on from the point, 3 times"
for round in 1 2 3; do
    begun=$(now_ms)
    inside '(sleep 20; echo rung >/dev/shm/rang) >/dev/null 2>&1 &'
    begun_by=$(now_ms)
    sleep 3
    asked=$(now_ms)
    TIMER=$(taken "timer-$round")
    ready=$(now_ms)
    sleep 10
    vx machine rewind "$M" "$TIMER" >/dev/null || fail "no rewind to the timer's point"
    back=$(now_ms)
    apart=$(($(inside 'date +%s') - $(date +%s)))
    [ "${apart#-}" -le 2 ] || fail "the machine's clock is $apart s off"
    ! inside 'test -e /dev/shm/rang' || fail "the timer rang at once"
    until_so 40 inside 'test -e /dev/shm/rang' || fail "the timer did not ring"
    took=$(($(now_ms) - back))
    # What was left of its 20 s at the point, which was taken between the order
    # and when it was ready.
    least=$((20000 - (ready - begun) - 500)) most=$((20000 - (asked - begun_by) + 2500))
    [ "$took" -ge "$least" ] && [ "$took" -le "$most" ] || fail "the timer rang $took ms after the rewind, not between $least and $most"
    echo "round $round: of 20 s, $((asked - begun)) ms were over when the point was ordered; it rang $took ms after a rewind that came $((back - ready)) ms after the point; the clock is right"
    inside 'rm /dev/shm/rang'
done

echo "== a download cut off by a rewind"
WHOLE=$((200 * 1048576))
inside "head -c $WHOLE /dev/urandom >/www/big; sync"
WANT=$(inside 'sha256sum </www/big')
declare -A AT=([length]="$(port 8080)" [close]="$(port 8081)")
FILES=$(taken files)
caller() { sudo ip netns exec caller "$@"; }
until_so 30 eval "caller curl -s -m 20 -o /dev/null http://${AT[length]}/big"
for kind in length close; do
    for round in 1 2 3 4 5; do
        rm -f "$RUNNER_TEMP/big" "$RUNNER_TEMP/ended"
        {
            rc=0
            caller curl -sS --limit-rate 20M -m 60 -o "$RUNNER_TEMP/big" "http://${AT[$kind]}/big" 2>"$RUNNER_TEMP/why" || rc=$?
            echo "$rc $(now_ms)" >"$RUNNER_TEMP/ended"
        } &
        sleep 2
        [ ! -e "$RUNNER_TEMP/ended" ] || fail "$kind, round $round: the download was over before the rewind: $(cat "$RUNNER_TEMP/why")"
        vx machine rewind "$M" "$FILES" >/dev/null || fail "no rewind to the files' point"
        back=$(now_ms)
        wait $!
        read -r rc ended <"$RUNNER_TEMP/ended"
        got=$(sudo stat -c %s "$RUNNER_TEMP/big")
        [ "$rc" != 0 ] || fail "$kind, round $round: curl took $got bytes for the whole file"
        [ "$rc" != 28 ] || fail "$kind, round $round: the caller was left waiting"
        [ "$got" -gt 0 ] && [ "$got" -lt "$WHOLE" ] || fail "$kind, round $round: $got bytes came"
        echo "$kind, round $round: curl ended with $rc after $got of $WHOLE bytes, $((ended - back)) ms after the rewind: $(cat "$RUNNER_TEMP/why")"
    done
    [ "$(caller curl -sS -m 60 "http://${AT[$kind]}/big" | sha256sum)" = "$WANT" ] || fail "$kind: a new download is not the file"
done
only_our_vmms
echo PROVED machine-more
