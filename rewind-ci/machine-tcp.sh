#!/bin/bash
# Proves that after `vx machine rewind`:
# - TCP connections idle since the point go on (plain HTTP/TCP and Postgres);
# - TCP connections that moved on since the point (senders, blocked readers,
#   and connections opened after the point) are reset to the caller within 1 s,
#   and the guest's own half does not linger;
# - loopback connections inside the machine go on;
# - listening sockets take new connections at once;
# - works over public ports and between two machines on a private net,
#   across repeated rewinds to the same point and jumps across multiple points,
#   and with many connections at once;
# - measures the packet path before (no kept points) and after (with kept points).
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-tcp.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=200

gcc -O2 -Wall -static rewind-ci/tcp-server.c -o "$RUNNER_TEMP/tcp-server"

RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name tcpnet --json | id)
BOOT=$(vx disk from-image docker.io/library/postgres:19-alpine --name tcp-srv-boot --json | id)
PEER_BOOT=$(vx disk from-image docker.io/library/python:3.12-alpine --name tcp-peer-boot --json | id)
vx disk wait "$BOOT"
vx disk wait "$PEER_BOOT"

START='echo init >/dev/shm/tag
docker-entrypoint.sh postgres -c listen_addresses="*" -c autovacuum=off -c checkpoint_timeout=1d -c bgwriter_lru_maxpages=0 -c wal_level=minimal -c max_wal_senders=0 -c max_connections=200 &
sleep infinity'
M=$(vx machine create "$BOOT" --name tcp-srv --cpus 2 --memory 1G --net "eth0=$NET" \
    --env POSTGRES_HOST_AUTH_METHOD=trust --json -- sh -c "$START" | id)
PEER=$(vx machine create "$PEER_BOOT" --name tcp-peer --cpus 1 --memory 256M --net "eth0=$NET" \
    --json -- sleep infinity | id)
vx machine wait "$M" running >/dev/null
vx machine wait "$PEER" running >/dev/null

M_IP=$(vx machine get "$M" --json | jq -r '.shape.devices[] | select(.kind=="net" and .name=="eth0") | .address')
[ -n "$M_IP" ] || fail "could not read M_IP"
PUB_HTTP_ID=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
PUB_PG_ID=$(vx port allocate "$RANGE" tcp --to "$M:eth0:5432" --json | id)
PEER_CTL_ID=$(vx port allocate "$RANGE" tcp --to "$PEER:eth0:9999" --json | id)
read -r PUB_HTTP_IP PUB_HTTP_PORT <<<"$(vx port get "$PUB_HTTP_ID" --json | jq -r '"\(.address) \(.port)"')"
read -r PUB_PG_IP PUB_PG_PORT <<<"$(vx port get "$PUB_PG_ID" --json | jq -r '"\(.address) \(.port)"')"
read -r PEER_CTL_IP PEER_CTL_PORT <<<"$(vx port get "$PEER_CTL_ID" --json | jq -r '"\(.address) \(.port)"')"
echo "M=$M ($M_IP) PEER=$PEER PUB_HTTP=$PUB_HTTP_IP:$PUB_HTTP_PORT PUB_PG=$PUB_PG_IP:$PUB_PG_PORT PEER_CTL=$PEER_CTL_IP:$PEER_CTL_PORT"

inside() { timeout 60 vx machine exec "$M" -- sh -c "$1"; }
in_peer() { timeout 60 vx machine exec "$PEER" -- sh -c "$1"; }

vx machine fs write "$M" /tcp-server --input "$RUNNER_TEMP/tcp-server" --mode 755
vx machine fs write "$PEER" /tcp-proof.py --input "$PWD/rewind-ci/tcp-proof.py" --mode 755
inside 'setsid /tcp-server >/dev/shm/tcp-server.log 2>&1 </dev/null &'
in_peer 'setsid python3 -u /tcp-proof.py --listen 9999 >/dev/shm/peer-driver.log 2>&1 </dev/null &'

until_so 90 inside 'psql -h 127.0.0.1 -U postgres -c "create table if not exists items (val text); delete from items; insert into items values ('\''p1'\'')"' >/dev/null 2>&1
until_so 30 inside 'printf "LOOPBACK\n" | nc -w 2 127.0.0.1 8082 | grep -q "^LOOPBACK_OK"' || fail "tcp-server loopback not ready"

# Wait until public ports and PEER control port answer
until_so 30 bash -c "sudo ip netns exec caller python3 -c \"import socket; s=socket.create_connection(('$PUB_HTTP_IP', $PUB_HTTP_PORT), 2); s.sendall(b'PING\n'); assert b'PONG' in s.recv(64); s.close()\"" || fail "public HTTP port not reachable"
until_so 30 bash -c "sudo ip netns exec caller python3 -c \"import socket; s=socket.create_connection(('$PUB_PG_IP', $PUB_PG_PORT), 2); s.close()\"" || fail "public PG port not reachable"
until_so 30 in_peer 'grep -q ":270F " /proc/net/tcp' || fail "peer control port 9999 not listening"

# Start outside caller driver (public ports) and relay to PEER driver (private net)
coproc PUB { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/tcp-proof.py" 2>"$out/pub-driver.err"; }
coproc PRIV { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/tcp-proof.py" --relay "$PEER_CTL_IP" "$PEER_CTL_PORT" 2>"$out/priv-driver.err"; }

pub_cmd() {
    echo "$1" >&"${PUB[1]}"
    read -r REPLY <&"${PUB[0]}" || fail "pub_cmd EOF on $1 (err: $(cat "$out/pub-driver.err" 2>/dev/null || true))"
}
priv_cmd() {
    echo "$1" >&"${PRIV[1]}"
    read -r REPLY <&"${PRIV[0]}" || fail "priv_cmd EOF on $1 (err: $(cat "$out/priv-driver.err" 2>/dev/null || true))"
}
req_ok() {
    local who=$1 json=$2
    if [ "$who" = pub ]; then pub_cmd "$json"; else priv_cmd "$json"; fi
    jq -e '.ok == true' <<<"$REPLY" >/dev/null || fail "$who $json -> $REPLY"
}

echo "== packet path before any kept point"
pub_cmd "{\"op\":\"bench\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
BEFORE_PUB="$REPLY"
priv_cmd "{\"op\":\"bench\",\"host\":\"$M_IP\",\"port\":8080}"
BEFORE_PRIV="$REPLY"
echo "before_points pub=$BEFORE_PUB priv=$BEFORE_PRIV"

# Helper: count ESTABLISHED TCP sockets in guest for a remote port list (hex)
guest_has_port() {
    local hex_port
    hex_port=$(printf '%04X' "$1")
    inside "awk 'NR>1 && \$4==\"01\" && (\$3 ~ /:$hex_port\$/)' /proc/net/tcp | wc -l"
}

echo "== setting up point 1 (with idle connections and loopback open)"
inside 'echo p1 >/dev/shm/tag; psql -qU postgres -c checkpoint'

# Open long-lived idle connections BEFORE P1 (public TCP, public HTTP, public PG, private TCP, private PG)
req_ok pub "{\"op\":\"open\",\"name\":\"idle_tcp\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"idle_tcp\"}"
req_ok pub "{\"op\":\"open\",\"name\":\"idle_http\",\"kind\":\"http\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"idle_http\"}"
req_ok pub "{\"op\":\"open\",\"name\":\"idle_pg\",\"kind\":\"pg\",\"host\":\"$PUB_PG_IP\",\"port\":$PUB_PG_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"idle_pg\",\"sql\":\"SELECT val FROM items\"}"

req_ok priv "{\"op\":\"open\",\"name\":\"priv_idle_tcp\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
req_ok priv "{\"op\":\"use\",\"name\":\"priv_idle_tcp\"}"
req_ok priv "{\"op\":\"open\",\"name\":\"priv_idle_pg\",\"kind\":\"pg\",\"host\":\"$M_IP\",\"port\":5432}"
req_ok priv "{\"op\":\"use\",\"name\":\"priv_idle_pg\",\"sql\":\"SELECT val FROM items\"}"

# Open pre-point connections that WILL move on after P1 (to prove pre-point moved connections reset!)
req_ok pub "{\"op\":\"open\",\"name\":\"pre_sender\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"pre_sender\"}"
req_ok pub "{\"op\":\"open\",\"name\":\"pre_blocked\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"pre_blocked\"}"
req_ok pub "{\"op\":\"open\",\"name\":\"pre_pg\",\"kind\":\"pg\",\"host\":\"$PUB_PG_IP\",\"port\":$PUB_PG_PORT}"
req_ok pub "{\"op\":\"use\",\"name\":\"pre_pg\",\"sql\":\"SELECT val FROM items\"}"

# Open burst of 12 pre-point connections (6 senders + 6 blocked readers)
BURST_PORTS=()
for i in $(seq 1 12); do
    pub_cmd "{\"op\":\"open\",\"name\":\"burst_$i\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
    jq -e '.ok == true' <<<"$REPLY" >/dev/null || fail "burst open $i: $REPLY"
    BURST_PORTS+=("$(jq -r .local_port <<<"$REPLY")")
    req_ok pub "{\"op\":\"use\",\"name\":\"burst_$i\"}"
done

# Open private-net pre-point connections that will move on after P1
req_ok priv "{\"op\":\"open\",\"name\":\"priv_sender\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
req_ok priv "{\"op\":\"use\",\"name\":\"priv_sender\"}"
req_ok priv "{\"op\":\"open\",\"name\":\"priv_blocked\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
req_ok priv "{\"op\":\"use\",\"name\":\"priv_blocked\"}"
req_ok priv "{\"op\":\"open\",\"name\":\"priv_pg\",\"kind\":\"pg\",\"host\":\"$M_IP\",\"port\":5432}"
req_ok priv "{\"op\":\"use\",\"name\":\"priv_pg\",\"sql\":\"SELECT val FROM items\"}"

P1=$(vx machine capture "$M" --name p1 --json | id)
vx point wait "$P1" >/dev/null

echo "== packet path after kept point (tracking active)"
pub_cmd "{\"op\":\"bench\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
AFTER_PUB="$REPLY"
priv_cmd "{\"op\":\"bench\",\"host\":\"$M_IP\",\"port\":8080}"
AFTER_PRIV="$REPLY"
echo "after_points pub=$AFTER_PUB priv=$AFTER_PRIV"

CSV="$out/machine-tcp.csv"
echo "round,path,kind,outcome,reset_ms" >"$CSV"

record() {
    echo "$1,$2,$3,$4,$5" >>"$CSV"
}

check_under_1s() {
    local label=$1 ok=$2 outcome=$3 ms=$4
    [ "$ok" = true ] || fail "$label did not reset: outcome=$outcome ms=$ms"
    python3 -c "import sys; sys.exit(0 if float('$ms') <= 1000.0 else 1)" || fail "$label took ${ms} ms (> 1000 ms)"
}

echo "== phase 1: first rewind (pre-point moved burst + blocked readers + PG + private net + idle + loopback)"
inside 'echo after1 >/dev/shm/tag; psql -qU postgres -c "update items set val='\''after1'\''"'

# Move pre-point connections forward (keeping idle_* completely untouched!)
req_ok pub '{"op":"use","name":"pre_sender"}'
req_ok pub '{"op":"use","name":"pre_blocked","msg":"WAIT\n"}'
req_ok pub '{"op":"start_blocked_read","name":"pre_blocked"}'
req_ok pub '{"op":"use","name":"pre_pg","sql":"SELECT val FROM items"}'
req_ok pub '{"op":"start_blocked_read","name":"pre_pg"}'

for i in $(seq 1 6); do
    req_ok pub "{\"op\":\"use\",\"name\":\"burst_$i\"}"
done
for i in $(seq 7 12); do
    req_ok pub "{\"op\":\"use\",\"name\":\"burst_$i\",\"msg\":\"WAIT\n\"}"
    req_ok pub "{\"op\":\"start_blocked_read\",\"name\":\"burst_$i\"}"
done

# Connections opened AFTER P1 (both sender and blocked reader)
req_ok pub "{\"op\":\"open\",\"name\":\"after_blocked\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub '{"op":"use","name":"after_blocked","msg":"WAIT\n"}'
req_ok pub '{"op":"start_blocked_read","name":"after_blocked"}'

req_ok priv '{"op":"use","name":"priv_sender"}'
req_ok priv '{"op":"use","name":"priv_blocked","msg":"WAIT\n"}'
req_ok priv '{"op":"start_blocked_read","name":"priv_blocked"}'
req_ok priv '{"op":"use","name":"priv_pg","sql":"SELECT val FROM items"}'

# Also exercise loopback BEFORE rewind
inside 'printf "LOOPBACK\n" | nc -w 2 127.0.0.1 8082 | grep -q "^LOOPBACK_OK"' || fail "loopback before rewind"

# The guest holds all 12 now, by the same count that must find none afterwards.
held=0
for p in "${BURST_PORTS[@]}"; do held=$((held + $(guest_has_port "$p"))); done
[ "$held" -eq 12 ] || fail "before the rewind the guest holds $held of the 12 burst connections"
echo "before the rewind: the guest holds all 12 burst connections"

pub_cmd '{"op":"mark_t0"}'
PUB_T0=$(jq -r .t0_ms <<<"$REPLY")
priv_cmd '{"op":"mark_t0"}'
PRIV_T0=$(jq -r .t0_ms <<<"$REPLY")

vx machine rewind "$M" "$P1" >/dev/null || fail "rewind 1 to P1 failed"

# Verify senders get reset within 1s (run first and batched in Python to avoid shell fork lag)
pub_cmd "{\"op\":\"check_reset_batch\",\"names\":[\"pre_sender\",\"burst_1\",\"burst_2\",\"burst_3\",\"burst_4\",\"burst_5\",\"burst_6\"],\"t0_ms\":$PUB_T0}"
batch_reply="$REPLY"
priv_cmd "{\"op\":\"check_reset_batch\",\"names\":[\"priv_sender\",\"priv_pg\"],\"t0_ms\":$PRIV_T0}"
priv_batch_reply="$REPLY"

for name in pre_sender burst_1 burst_2 burst_3 burst_4 burst_5 burst_6; do
    ok=$(jq -r ".results.\"$name\".ok" <<<"$batch_reply")
    outc=$(jq -r ".results.\"$name\".outcome" <<<"$batch_reply")
    ms=$(jq -r ".results.\"$name\".ms" <<<"$batch_reply")
    record 1 public sender "$outc" "$ms"
    check_under_1s "round 1 public $name" "$ok" "$outc" "$ms"
done

for name in priv_sender priv_pg; do
    ok=$(jq -r ".results.\"$name\".ok" <<<"$priv_batch_reply")
    outc=$(jq -r ".results.\"$name\".outcome" <<<"$priv_batch_reply")
    ms=$(jq -r ".results.\"$name\".ms" <<<"$priv_batch_reply")
    k="sender"
    [ "$name" = priv_pg ] && k="pg_sender"
    record 1 private "$k" "$outc" "$ms"
    check_under_1s "round 1 private $name" "$ok" "$outc" "$ms"
done

# Verify blocked readers ended within 1s (timestamps captured in background reader threads)
for name in pre_blocked pre_pg after_blocked burst_7 burst_8 burst_9 burst_10 burst_11 burst_12; do
    pub_cmd "{\"op\":\"wait_blocked_read\",\"name\":\"$name\",\"t0_ms\":$PUB_T0}"
    ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
    case "$name" in
        pre_pg) k="pg_blocked_read" ;;
        after_blocked) k="opened_after_blocked" ;;
        *) k="blocked_read" ;;
    esac
    record 1 public "$k" "$outc" "$ms"
    check_under_1s "round 1 public $name" "$ok" "$outc" "$ms"
    req_ok pub "{\"op\":\"close\",\"name\":\"$name\"}"
done

priv_cmd "{\"op\":\"wait_blocked_read\",\"name\":\"priv_blocked\",\"t0_ms\":$PRIV_T0}"
ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
record 1 private blocked_read "$outc" "$ms"
check_under_1s "round 1 private blocked" "$ok" "$outc" "$ms"
req_ok priv '{"op":"close","name":"priv_blocked"}'

# Verify guest sockets for the 12 moved-on burst flows did NOT linger!
sleep 0.1
lingering=0
for p in "${BURST_PORTS[@]}"; do
    c=$(guest_has_port "$p")
    [ "$c" -eq 0 ] || lingering=$((lingering + c))
done
[ "$lingering" -eq 0 ] || fail "round 1: $lingering moved-on sockets lingered in guest /proc/net/tcp"
echo "round 1: 0 lingering guest sockets among 12 moved-on burst flows"

# Verify ALL idle connections STILL WORK on first use and return P1's state!
pub_cmd '{"op":"use","name":"idle_tcp"}'
[ "$(jq -r .reply <<<"$REPLY")" = "PONG p1" ] || fail "idle_tcp broke after rewind 1: $REPLY"
record 1 public idle_tcp ok 0

pub_cmd '{"op":"use","name":"idle_http"}'
[ "$(jq -r .reply <<<"$REPLY")" = "p1" ] || fail "idle_http broke after rewind 1: $REPLY"
record 1 public idle_http ok 0

pub_cmd '{"op":"use","name":"idle_pg","sql":"SELECT val FROM items"}'
[ "$(jq -r .reply <<<"$REPLY")" = "p1" ] || fail "idle_pg broke after rewind 1: $REPLY"
record 1 public idle_pg ok 0

priv_cmd '{"op":"use","name":"priv_idle_tcp"}'
[ "$(jq -r .reply <<<"$REPLY")" = "PONG p1" ] || fail "priv_idle_tcp broke after rewind 1: $REPLY"
record 1 private idle_tcp ok 0

priv_cmd '{"op":"use","name":"priv_idle_pg","sql":"SELECT val FROM items"}'
[ "$(jq -r .reply <<<"$REPLY")" = "p1" ] || fail "priv_idle_pg broke after rewind 1: $REPLY"
record 1 private idle_pg ok 0

# Verify loopback connection inside the machine STILL WORKS!
inside 'printf "LOOPBACK\n" | nc -w 2 127.0.0.1 8082 | grep -q "^LOOPBACK_OK.*p1$"' || fail "loopback broke after rewind 1"
record 1 loopback loopback ok 0

# Verify new connections work at once!
req_ok pub "{\"op\":\"open\",\"name\":\"new1\",\"kind\":\"http\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
pub_cmd '{"op":"use","name":"new1"}'
[ "$(jq -r .reply <<<"$REPLY")" = "p1" ] || fail "new HTTP conn failed: $REPLY"
req_ok pub '{"op":"close","name":"new1"}'
record 1 public new_conn ok 0

echo "== phase 2: same point P1 gone back to a SECOND time (guest sockets from P1 must STILL not linger!)"
pub_cmd '{"op":"mark_t0"}'; PUB_T0=$(jq -r .t0_ms <<<"$REPLY")
vx machine rewind "$M" "$P1" >/dev/null || fail "rewind 2 to P1 failed"
# Note: idle_tcp/idle_http/idle_pg were USED after rewind 1 (so they moved since P1!), so they MUST reset on rewind 2!
pub_cmd "{\"op\":\"check_reset_batch\",\"names\":[\"idle_tcp\",\"idle_http\",\"idle_pg\"],\"t0_ms\":$PUB_T0}"
p2_batch="$REPLY"
for name in idle_tcp idle_http idle_pg; do
    ok=$(jq -r ".results.\"$name\".ok" <<<"$p2_batch")
    outc=$(jq -r ".results.\"$name\".outcome" <<<"$p2_batch")
    ms=$(jq -r ".results.\"$name\".ms" <<<"$p2_batch")
    check_under_1s "round 1b (same point twice) $name" "$ok" "$outc" "$ms"
done
sleep 0.1
lingering=0
for p in "${BURST_PORTS[@]}"; do
    c=$(guest_has_port "$p")
    [ "$c" -eq 0 ] || lingering=$((lingering + c))
done
[ "$lingering" -eq 0 ] || fail "round 2 (same point twice): $lingering resurrected sockets lingered in guest"
echo "round 2 (same point twice): 0 lingering resurrected guest sockets"
inside 'printf "LOOPBACK\n" | nc -w 2 127.0.0.1 8082 | grep -q "^LOOPBACK_OK.*p1$"' || fail "loopback broke after rewind 2"
req_ok priv '{"op":"close_all"}'
req_ok pub '{"op":"close_all"}'

echo "== phase 3: take second point P2 and run $rounds rewinds across P1 and P2"
inside 'echo p2 >/dev/shm/tag; psql -qU postgres -c "update items set val='\''p2'\''"; psql -qU postgres -c checkpoint'
# Open fresh idle pool at P2 (these will remain idle when rewinding to P2!)
req_ok pub "{\"op\":\"open\",\"name\":\"p2_idle_tcp\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
req_ok pub '{"op":"use","name":"p2_idle_tcp"}'
req_ok pub "{\"op\":\"open\",\"name\":\"p2_idle_pg\",\"kind\":\"pg\",\"host\":\"$PUB_PG_IP\",\"port\":$PUB_PG_PORT}"
req_ok pub '{"op":"use","name":"p2_idle_pg","sql":"SELECT val FROM items"}'
req_ok priv "{\"op\":\"open\",\"name\":\"p2_priv_idle\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
req_ok priv '{"op":"use","name":"p2_priv_idle"}'

P2=$(vx machine capture "$M" --name p2 --json | id)
vx point wait "$P2" >/dev/null

SECONDS=0
p2_idle_checked=0
for round in $(seq 2 "$rounds"); do
    # Rewind to P2 on most rounds, and jump to P1 then back to P2 every 20th round (testing any-point!)
    target="$P2"
    expected="p2"
    use_p2_idle=1
    if [ $((round % 20)) -eq 0 ]; then
        target="$P1"
        expected="p1"
        use_p2_idle=0
    fi

    # Open fresh connections that move on before the rewind:
    # 1) public TCP sender, 2) public HTTP keep-alive sender, 3) public blocked reader,
    # 4) public PG blocked reader, 5) private TCP sender, 6) private blocked reader
    req_ok pub "{\"op\":\"open\",\"name\":\"r_send\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
    req_ok pub '{"op":"use","name":"r_send"}'

    req_ok pub "{\"op\":\"open\",\"name\":\"r_http\",\"kind\":\"http\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
    req_ok pub '{"op":"use","name":"r_http"}'

    req_ok pub "{\"op\":\"open\",\"name\":\"r_wait\",\"kind\":\"tcp\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
    req_ok pub '{"op":"use","name":"r_wait","msg":"WAIT\n"}'
    req_ok pub '{"op":"start_blocked_read","name":"r_wait"}'

    req_ok pub "{\"op\":\"open\",\"name\":\"r_pg\",\"kind\":\"pg\",\"host\":\"$PUB_PG_IP\",\"port\":$PUB_PG_PORT}"
    req_ok pub '{"op":"use","name":"r_pg","sql":"SELECT val FROM items"}'
    req_ok pub '{"op":"start_blocked_read","name":"r_pg"}'

    req_ok priv "{\"op\":\"open\",\"name\":\"pr_send\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
    req_ok priv '{"op":"use","name":"pr_send"}'

    req_ok priv "{\"op\":\"open\",\"name\":\"pr_wait\",\"kind\":\"tcp\",\"host\":\"$M_IP\",\"port\":8080}"
    req_ok priv '{"op":"use","name":"pr_wait","msg":"WAIT\n"}'
    req_ok priv '{"op":"start_blocked_read","name":"pr_wait"}'

    pub_cmd '{"op":"mark_t0"}'; PUB_T0=$(jq -r .t0_ms <<<"$REPLY")
    priv_cmd '{"op":"mark_t0"}'; PRIV_T0=$(jq -r .t0_ms <<<"$REPLY")

    vx machine rewind "$M" "$target" >/dev/null || fail "round $round rewind to $expected failed"

    pub_cmd "{\"op\":\"check_reset_batch\",\"names\":[\"r_send\",\"r_http\"],\"t0_ms\":$PUB_T0}"
    r_batch="$REPLY"
    ok=$(jq -r '.results.r_send.ok' <<<"$r_batch"); outc=$(jq -r '.results.r_send.outcome' <<<"$r_batch"); ms=$(jq -r '.results.r_send.ms' <<<"$r_batch")
    record "$round" public sender "$outc" "$ms"
    check_under_1s "round $round public sender" "$ok" "$outc" "$ms"
    ok=$(jq -r '.results.r_http.ok' <<<"$r_batch"); outc=$(jq -r '.results.r_http.outcome' <<<"$r_batch"); ms=$(jq -r '.results.r_http.ms' <<<"$r_batch")
    record "$round" public http_sender "$outc" "$ms"
    check_under_1s "round $round public http_sender" "$ok" "$outc" "$ms"

    priv_cmd "{\"op\":\"check_reset\",\"name\":\"pr_send\",\"t0_ms\":$PRIV_T0}"
    ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
    record "$round" private sender "$outc" "$ms"
    check_under_1s "round $round private sender" "$ok" "$outc" "$ms"
    req_ok priv '{"op":"close","name":"pr_send"}'

    pub_cmd "{\"op\":\"wait_blocked_read\",\"name\":\"r_wait\",\"t0_ms\":$PUB_T0}"
    ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
    record "$round" public blocked_read "$outc" "$ms"
    check_under_1s "round $round public blocked_read" "$ok" "$outc" "$ms"
    req_ok pub '{"op":"close","name":"r_wait"}'

    pub_cmd "{\"op\":\"wait_blocked_read\",\"name\":\"r_pg\",\"t0_ms\":$PUB_T0}"
    ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
    record "$round" public pg_blocked_read "$outc" "$ms"
    check_under_1s "round $round public pg_blocked_read" "$ok" "$outc" "$ms"
    req_ok pub '{"op":"close","name":"r_pg"}'

    priv_cmd "{\"op\":\"wait_blocked_read\",\"name\":\"pr_wait\",\"t0_ms\":$PRIV_T0}"
    ok=$(jq -r .ok <<<"$REPLY"); outc=$(jq -r .outcome <<<"$REPLY"); ms=$(jq -r .ms <<<"$REPLY")
    record "$round" private blocked_read "$outc" "$ms"
    check_under_1s "round $round private blocked_read" "$ok" "$outc" "$ms"
    req_ok priv '{"op":"close","name":"pr_wait"}'

    # New connection works at once and sees expected point!
    req_ok pub "{\"op\":\"open\",\"name\":\"r_new\",\"kind\":\"http\",\"host\":\"$PUB_HTTP_IP\",\"port\":$PUB_HTTP_PORT}"
    pub_cmd '{"op":"use","name":"r_new"}'
    [ "$(jq -r .reply <<<"$REPLY")" = "$expected" ] || fail "round $round new HTTP conn got $REPLY (want $expected)"
    req_ok pub '{"op":"close","name":"r_new"}'
    record "$round" public new_conn ok 0

    # Every 10th round check loopback too
    if [ $((round % 10)) -eq 0 ]; then
        inside "printf 'LOOPBACK\n' | nc -w 2 127.0.0.1 8082 | grep -q '^LOOPBACK_OK.*${expected}\$'" || fail "round $round loopback broke"
        record "$round" loopback loopback ok 0
    fi

    # Before the first jump to P1 (round 19) or at the end, verify P2's idle pool survived!
    if [ "$p2_idle_checked" -eq 0 ] && [ "$use_p2_idle" -eq 1 ] && { [ "$round" -eq 19 ] || [ "$round" -eq "$rounds" ]; }; then
        pub_cmd '{"op":"use","name":"p2_idle_tcp"}'
        [ "$(jq -r .reply <<<"$REPLY")" = "PONG p2" ] || fail "round $round p2_idle_tcp broke: $REPLY"
        record "$round" public idle_tcp ok 0
        pub_cmd '{"op":"use","name":"p2_idle_pg","sql":"SELECT val FROM items"}'
        [ "$(jq -r .reply <<<"$REPLY")" = "p2" ] || fail "round $round p2_idle_pg broke: $REPLY"
        record "$round" public idle_pg ok 0
        priv_cmd '{"op":"use","name":"p2_priv_idle"}'
        [ "$(jq -r .reply <<<"$REPLY")" = "PONG p2" ] || fail "round $round p2_priv_idle broke: $REPLY"
        record "$round" private idle_tcp ok 0
        req_ok pub '{"op":"close","name":"p2_idle_tcp"}'
        req_ok pub '{"op":"close","name":"p2_idle_pg"}'
        req_ok priv '{"op":"close","name":"p2_priv_idle"}'
        p2_idle_checked=1
    fi

    if [ $((round % 20)) -eq 0 ]; then
        echo "round $round/$rounds after $SECONDS s (target=$expected)"
    fi
done

pub_cmd '{"op":"quit"}' || true
priv_cmd '{"op":"quit"}' || true

python3 -I - "$CSV" "$BEFORE_PUB" "$AFTER_PUB" "$BEFORE_PRIV" "$AFTER_PRIV" <<'END' | tee "$out/machine-tcp.txt"
import csv, statistics, sys
rows = list(csv.DictReader(open(sys.argv[1])))
by = {}
for r in rows:
    key = (r["path"], r["kind"])
    by.setdefault(key, []).append(r)
print("path, kind, count, median_ms, p95_ms, worst_ms")
for (path, kind), group in sorted(by.items()):
    vals = sorted(float(r["reset_ms"]) for r in group)
    med = statistics.median(vals)
    p95 = vals[max(0, int(len(vals) * 0.95) - 1)]
    worst = vals[-1]
    print(f"{path}, {kind}, {len(group)}, {med:.1f}, {p95:.1f}, {worst:.1f}")
resets = sorted(float(r["reset_ms"]) for r in rows if r["outcome"] in ("reset", "eof"))
if resets:
    print(f"ALL, reset_total, {len(resets)}, {statistics.median(resets):.1f}, {resets[max(0, int(len(resets) * 0.95) - 1)]:.1f}, {resets[-1]:.1f}")
print("packet_path_before_pub:", sys.argv[2])
print("packet_path_after_pub:", sys.argv[3])
print("packet_path_before_priv:", sys.argv[4])
print("packet_path_after_priv:", sys.argv[5])
END

only_our_vmms
echo "PROVED machine-tcp ($rounds rounds)"
