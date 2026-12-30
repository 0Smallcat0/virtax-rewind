#!/bin/bash
# What becomes of TCP connections across `vx machine rewind` where it is not
# plain. Each case runs whether or not another one failed:
#
#   keepalives  a connection opened before the first point lives on though both
#               of its ends probe each other every second, and the other end
#               has seen a later clock of the machine than the point's; so does
#               one whose last answer the point does not know to have arrived
#   between     a machine that goes to one point and then to a later one ends
#               the connections the later one has and the caller no longer has
#   outward     of two connections the machine opened itself, the used one is
#               reset at the other end and the idle one lives on
#   restarted   the same holds with the worker killed since the point
#   interrupted the worker is killed at any moment of the rewind: a machine that
#               went back has reset its callers, one that did not has not
#   forgotten   with the last point removed nothing of this is left on the
#               machine's device
#   busy        the machine has been sent 120,000 connections since the point:
#               it goes back all the same, resets what was used, takes new
#               connections at once, and a capture holds it still no longer
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-tcp-cases.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=20
PINS=/sys/fs/bpf/virtax-net
OUTSIDE=198.51.100.2

gcc -O2 -Wall -static rewind-ci/tcp-server.c -o "$RUNNER_TEMP/tcp-server"
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name cases --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name cases-boot --json | id)
vx disk wait "$BOOT"
M=$(vx machine create "$BOOT" --name cases --cpus 2 --memory 1G --net "eth0=$NET" --json -- sleep infinity | id)
vx machine wait "$M" running >/dev/null
inside() { timeout 60 vx machine exec "$M" -- sh -c "$1"; }
until_so 60 inside true
vx machine fs write "$M" /tcp-server --input "$RUNNER_TEMP/tcp-server" --mode 755
inside 'echo start >/dev/shm/tag; setsid /tcp-server >/dev/shm/tcp-server.log 2>&1 </dev/null &'
PORT_ID=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
read -r IP PORT <<<"$(vx port get "$PORT_ID" --json | jq -r '"\(.address) \(.port)"')"
answers() { sudo ip netns exec caller python3 -Ic "import socket; s=socket.create_connection(('$IP', $PORT), 2); s.sendall(b'PING\n'); assert b'PONG' in s.recv(64)" 2>/dev/null; }
until_so 60 answers || fail "the public port does not answer"
echo "M=$M at $IP:$PORT"

coproc CALLER { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/tcp-proof.py" 2>"$out/caller.err"; }
CASE=setup
FAILED=()
# Says what is wrong with the case; the others still run.
bad() { echo "FAILED: $CASE: $*"; return 1; }
# ask JSON: REPLY is what the caller answers.
ask() {
    echo "$1" >&"${CALLER[1]}"
    read -r -t 120 REPLY <&"${CALLER[0]}" || fail "$CASE: the caller is gone at $1: $(cat "$out/caller.err")"
}
does() { ask "$1"; [ "$(jq -r .ok <<<"$REPLY")" = true ] || bad "$1 -> $REPLY"; }
opens() { does "{\"op\":\"open\",\"name\":\"$1\",\"kind\":\"tcp\",\"host\":\"$IP\",\"port\":$PORT${2:-}}" && LOCAL=$(jq -r .local_port <<<"$REPLY"); }
says() { does "{\"op\":\"use\",\"name\":\"$1\",\"msg\":\"${2:-PING}\\n\"}"; }
lives() { says "$1" && { [ "$(jq -r .reply <<<"$REPLY")" = "PONG $2" ] || bad "$1 answers $REPLY and not $2"; }; }
blocks() { says "$1" WAIT && does "{\"op\":\"start_blocked_read\",\"name\":\"$1\"}"; }
marks() { ask '{"op":"mark_t0"}'; T0=$(jq -r .t0_ms <<<"$REPLY"); }
closes() { does '{"op":"close_all"}'; }
# in_time NAME LIMIT: REPLY says that the connection was reset within LIMIT ms.
in_time() {
    echo "$CASE: $1: $(jq -r '"\(.outcome) after \(.ms) ms"' <<<"$REPLY")"
    jq -e --argjson most "$2" '.ok and .ms <= $most' <<<"$REPLY" >/dev/null || bad "$1 is not reset in time: $REPLY"
}
is_reset() { ask "{\"op\":\"check_reset\",\"name\":\"$1\",\"t0_ms\":$T0}"; in_time "$1" "${2:-1000}"; }
is_woken() { ask "{\"op\":\"wait_blocked_read\",\"name\":\"$1\",\"t0_ms\":$T0}"; in_time "$1" "${2:-1000}"; }
is_new() { opens new && lives new "$1" && does '{"op":"close","name":"new"}'; }
# sockets PORT: how many established sockets the machine has to that port.
sockets() { inside "awk 'NR>1 && \$4==\"01\" && (\$3 ~ /:$(printf %04X "$1")\$/)' /proc/net/tcp | wc -l"; }
gone_inside() {
    local left from
    from=$(now_ms)
    while left=$(sockets "$1"); [ "$left" != 0 ]; do
        [ $(($(now_ms) - from)) -lt 1000 ] || { bad "the machine still has $left socket(s) to port $1"; return 1; }
    done
}
# point NAME: the machine as NAME, and a point of it in POINT.
point() {
    inside "echo $1 >/dev/shm/tag" && POINT=$(vx machine capture "$M" --name "$1" --json | id) &&
        vx point wait "$POINT" >/dev/null && inside "echo after-$1 >/dev/shm/tag" || bad "no point $1"
}
back() { vx machine rewind "$M" "$1" >"$RUNNER_TEMP/said" 2>&1 || bad "the rewind: $(cat "$RUNNER_TEMP/said")"; }
kills_worker() { sudo kill -KILL "$(systemctl show -p MainPID --value virtax-worker)"; }
worker_is_back() {
    until_so 30 systemctl is-active --quiet virtax-worker && sudo systemctl reset-failed virtax-worker
    until_so 90 eval '[ "$(vx machine get "$M" --json 2>/dev/null | jq -r .phase)" = running ]' && until_so 90 inside true 2>/dev/null ||
        bad "the machine does not run after the worker's restart"
}

# unheard -I: what the caller only acknowledges on the last connection it
# opened is lost, until unheard -D.
unheard() { sudo ip netns exec caller iptables "$1" OUTPUT -p tcp --sport "$LOCAL" --tcp-flags PSH NONE -j DROP; }

keepalives() {
    local n points=()
    # The machine has not heard at the first point that its last answer on this
    # one arrived, so back at that point it sends it again. Until then it does
    # so less and less often: at 3 s or a little later, then not before 6 s.
    opens owed ',"keepalive":true' && says owed KEEP || return
    unheard -I && says owed || return
    sleep 4
    for n in 1 2 3; do
        point "keepalives-$n" || return
        [ "$n" != 1 ] || unheard -D || return
        points+=("$POINT")
        sleep 4
    done
    for n in 3 1 2; do
        back "${points[n - 1]}" || return
        sleep 4
    done
    lives probed keepalives-2 && lives owed keepalives-2 && is_new keepalives-2 || return
    echo "keepalives: both connections live on after three points, three rewinds and 24 s of probes"
    POINT=${points[1]}
    marks
    back "$POINT" && is_reset probed && is_reset owed
}

between() {
    local first later
    point first || return
    first=$POINT
    opens held && says held || return
    local port=$LOCAL
    point later || return
    later=$POINT
    [ "$(sockets "$port")" = 1 ] || { bad "the machine has no socket to begin with"; return; }
    marks
    back "$first" && is_reset held && gone_inside "$port" || return
    back "$later" && gone_inside "$port" && is_new later || return
    # Once more: the point has the socket each time the machine goes to it.
    back "$later" && gone_inside "$port"
}

outward() {
    # Docker, which the runner has, lets nothing pass the host but its own.
    sudo iptables -I FORWARD -i out0 -j ACCEPT
    sudo iptables -I FORWARD -o out0 -j ACCEPT
    opens dials || return
    does "{\"op\":\"listen\",\"name\":\"used\",\"host\":\"$OUTSIDE\",\"port\":7001}" &&
        does "{\"op\":\"listen\",\"name\":\"idle\",\"host\":\"$OUTSIDE\",\"port\":7002}" || return
    local name port=7001
    for name in used idle; do
        says dials "DIAL $OUTSIDE $port" && [ "$(jq -r .reply <<<"$REPLY")" = DIALED ] || { bad "the machine does not reach port $port: $REPLY"; return; }
        does "{\"op\":\"accept\",\"name\":\"$name\"}" && says "$name" || return
        port=$((port + 1))
    done
    point outward && says used || return
    [ "$(sockets 7001) $(sockets 7002)" = "1 1" ] || { bad "the machine has not both sockets"; return; }
    marks
    back "$POINT" && is_reset used && gone_inside 7001 || return
    [ "$(sockets 7002)" = 1 ] || { bad "the idle one is gone inside"; return; }
    lives idle outward
}

restarted() {
    opens idle && says idle && opens used && says used || return
    local port=$LOCAL
    opens waits && says waits || return
    point restarted && says used && says waits || return
    kills_worker && worker_is_back || return
    # A reader gives up after 3 s, so this one waits only from here on; it was
    # used before the worker was killed as well.
    blocks waits || return
    marks
    back "$POINT" && is_reset used && is_woken waits && gone_inside "$port" && lives idle restarted
}

interrupted() {
    local round went=0 stayed=0 tag after
    point interrupted || return
    for round in $(seq "$rounds"); do
        closes && opens used && says used && inside "echo after-$round >/dev/shm/tag" || return
        local port=$LOCAL
        after=$(printf '0.%03d' $((RANDOM % 90)))
        vx machine rewind "$M" "$POINT" >"$RUNNER_TEMP/said" 2>&1 &
        local asked=$!
        sleep "$after"
        kills_worker
        wait "$asked" || true
        worker_is_back || return
        tag=$(inside 'cat /dev/shm/tag')
        marks
        case $tag in
        interrupted) went=$((went + 1)); is_reset used && gone_inside "$port" || return ;;
        "after-$round") stayed=$((stayed + 1)); lives used "$tag" || return ;;
        *) bad "the machine is $tag"; return ;;
        esac
        is_new "$tag" || return
        echo "interrupted: round $round, killed after $after s: the machine is $tag"
    done
    echo "interrupted: $went went back and had reset their callers, $stayed never set out and had not"
    [ "$went" -gt 0 ] || bad "no round went back"
}

forgotten() {
    local points watched
    points=$(vx point list --json | jq -r '.points[].id')
    watched=$(sudo find "$PINS" -path '*tcp-in/*' -o -path '*tcp-out/*' | wc -l)
    [ "$watched" = 2 ] || { bad "$watched programs watch the machine and not 2"; return; }
    for point in $points; do vx point remove "$point" >/dev/null || { bad "point $point is not removed"; return; }; done
    unwatched() { [ "$(sudo find "$PINS" -path '*tcp-in/*' -o -path '*tcp-out/*' | wc -l)" = 0 ]; }
    until_so 30 unwatched || { bad "the machine is still watched without a point"; return; }
    echo "forgotten: watched by 2 programs with points, by none without"
}

# held WORDS: five captures while a caller asks without a pause: the longest
# wait of each, and their middle in HELD.
held() {
    local all=() point
    for _ in 1 2 3 4 5; do
        does "{\"op\":\"gap_start\",\"host\":\"$IP\",\"port\":$PORT}" || return
        sleep 0.5
        point=$(vx machine capture "$M" --name "held-$SECONDS" --json | id)
        vx point wait "$point" >/dev/null
        sleep 0.3
        does '{"op":"gap_end"}' || return
        all+=("$(jq -r .longest_ms <<<"$REPLY")")
        vx point remove "$point" >/dev/null
    done
    HELD=$(printf '%s\n' "${all[@]}" | sort -n | sed -n 3p)
    echo "busy: the longest wait over a capture, $1: ${all[*]} ms, median $HELD"
}

busy() {
    opens idle && says idle && point busy && held "with few connections" || return
    local few=$HELD since callers sources
    sources=$(seq -f '"198.51.100.%g"' 10 21 | paste -sd ,)
    does "{\"op\":\"half_open\",\"host\":\"$IP\",\"port\":$PORT,\"sources\":[$sources],\"each\":10000}" || return
    echo "busy: $(jq -r .sent <<<"$REPLY") connections sent since the point"
    held "with that many" || return
    awk "BEGIN { exit !($HELD <= 2 * $few + 20) }" || { bad "a capture holds the machine still for $HELD ms and not $few"; return; }
    opens used && says used || return
    local port=$LOCAL
    opens waits && blocks waits || return
    since=$(date +%s)
    marks
    back "$POINT" && is_woken waits 3000 && is_reset used 3000 && gone_inside "$port" && is_new busy && lives idle busy || return
    callers=$(sudo journalctl -u virtax-worker --since "@$since" --no-pager -o cat | sed 's/\x1b\[[0-9;]*m//g' |
        grep "connections used since the point are ended" | grep -oE 'callers"?[=:] ?[0-9]+' | grep -oE '[0-9]+$' | tail -n 1)
    echo "busy: ${callers:-no} connections were ended by that rewind"
    [ "${callers:-0}" -ge 60000 ] || bad "too few to prove anything"
}

opens probed ',"keepalive":true' && says probed KEEP && says probed || fail "no connection to begin with"
for CASE in keepalives between outward restarted interrupted forgotten busy; do
    echo "== $CASE"
    if "$CASE"; then echo "$CASE: holds"; else FAILED+=("$CASE"); fi
    closes
done
ask '{"op":"quit"}'
only_our_vmms
[ ${#FAILED[@]} = 0 ] || fail "cases: ${FAILED[*]}"
echo "PROVED machine-tcp-cases"
