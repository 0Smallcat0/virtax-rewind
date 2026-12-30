#!/bin/bash
set -euo pipefail
trap 'echo "failure at line $LINENO"' ERR
out=$RUNNER_TEMP/results
exec > >(tee "$out/machine-three.log") 2>&1
logs() {
    for unit in control ingress worker-a worker-b; do
        sudo journalctl -u "three-$unit" --no-pager -o short-precise >"$out/$unit.log"
        tail -n 12 "$out/$unit.log"
    done
}
trap logs EXIT
bash rewind-ci/three-servers.sh module
sudo bash rewind-ci/three-servers.sh setup "$HOME/.local/bin/vx"
source rewind-ci/vx.sh
export VIRTAX_API=192.0.2.1
VIRTAX_API_KEY=$(sudo cat /var/tmp/three/key)
serving() {
    vx node list --json >"$out/$1.json" &&
        jq -e '.leader=="ctl-0" and ([.members[] | select(.health=="alive" and .membership=="serving") | .name] | sort)==["ingress-0","worker-a","worker-b"]' "$out/$1.json" >/dev/null
}
until_so 30 serving nodes
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=20
fail() { echo "FAILED: $*"; exit 1; }
NET=$(vx network create --name shop --json | id)
BOOT=$(vx disk from-image docker.io/library/postgres:19-alpine --name shop-boot --json | id)
vx disk wait "$BOOT"
# The same shop as demo.sh. Let Postgres and nc come up on a cold boot
# too. Neither the disk marker nor its counterpart in RAM is made here.
START='if [ ! -f /shop.sh ]; then
cat >/shop.sh <<"END"
#!/bin/sh
while read -r line && [ "${#line}" -gt 1 ]; do :; done
if said=$(psql -U postgres -Atc "select count(*) from orders" 2>&1); then
    printf "HTTP/1.0 200 OK\r\n\r\n%s orders\n" "$said"
else
    printf "HTTP/1.0 500 Broken\r\n\r\nthe shop is broken\n"
fi
END
chmod +x /shop.sh
fi
docker-entrypoint.sh postgres -c autovacuum=off -c checkpoint_timeout=1d &
exec nc -lk -p 8080 -e /shop.sh'
M=$(vx machine create "$BOOT" --name shop --on worker-a --cpus 2 --memory 1G --net "eth0=$NET" \
    --env POSTGRES_PASSWORD=demo --json -- sh -c "$START" | id)
vx machine wait "$M" running
PORT=$(vx port allocate ports tcp --to "$M:eth0:8080" --json | id)
inside() { timeout 45 vx machine exec "$M" -- sh -ec "$1"; }
until_so 90 inside 'psql -h 127.0.0.1 -U postgres -c "create table orders (number int)"' >/dev/null 2>&1
machine() { vx machine get "$M" --json; }
identity() {
    jq -ceS '[.id, .name, (.shape.devices[] | select(.kind=="net") | .address), (.shape.devices[] | select(.kind=="block") | .disk)]'
}
port() { vx port get "$PORT" --json | jq -cS .; }
machine >"$out/original.json"
same=$(identity <"$out/original.json")
jq -e --arg id "$M" '.[0]==$id and length==4 and all(.[]; length>0)' <<<"$same"
public=$(port)
echo "$public" >"$out/port.json"
SHOP=$(jq -r '"\(.address) \(.port)"' <<<"$public")
coproc RIGHT { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/until-right.py" 50; }
declare -A point orders=([1]=1000 [2]=1234)
right() {
    echo "$SHOP ${orders[$1]} orders" >&"${RIGHT[1]}"
    read -r when <&"${RIGHT[0]}"
    [ "$when" != none ] || fail "the shop did not give point $1's answer"
}
# Read past the guest page cache. Count the database rows and sum the keys,
# and distinguish an old process from a new one even if its pid is reused.
check='echo 3 >/proc/sys/vm/drop_caches
dd if=/marker bs=1M count=4 iflag=direct 2>/dev/null | sha256sum
sha256sum </dev/shm/marker
cat /proc/sys/kernel/random/boot_id
for pid in $(pidof postgres | tr " " "\n" | sort -n | head -n 1) $(pidof nc sleep | tr " " "\n" | sort -n); do
    awk "{print \$1,\$2,\$22}" /proc/$pid/stat
done
psql -U postgres -Atc "select count(*),sum(number) from orders"'
capture() {
    local n=$1 low=$2
    # Overwrite P1's blocks in place. Truncating can put P2 elsewhere:
    # the inode in restored memory could then still read P1's old blocks.
    inside "psql -qU postgres -c 'insert into orders select generate_series($low, ${orders[$n]})' -c checkpoint
        dd if=/dev/urandom of=/marker bs=1M count=4 conv=notrunc oflag=direct
        head -c 4194304 /dev/urandom >/dev/shm/marker
        setsid sleep 1000$n >/dev/null 2>&1 </dev/null & sync"
    right "$n"
    inside "$check" >"$out/p$n"
    grep -q '(sleep)' "$out/p$n"
    grep -q '(postgres)' "$out/p$n"
    grep -q '(nc)' "$out/p$n"
    grep -Fxq "${orders[$n]}|$((orders[$n]*(orders[$n]+1)/2))" "$out/p$n"
    ! grep -q e3b0c44298fc "$out/p$n" || fail "empty marker"
    point[$n]=$(vx machine capture "$M" --name "p$n" --json | id)
    vx point wait "${point[$n]}"
    echo "P$n ${point[$n]}"
}
verify() {
    local n=$1 node=$2 tag=$3
    machine >"$out/$tag.json"
    [ "$(identity <"$out/$tag.json")" = "$same" ] || fail "$tag: identity changed"
    jq -e --arg node "$node" '.phase=="running" and .on==$node' "$out/$tag.json" >/dev/null || fail "$tag: wrong worker"
    port >"$out/$tag.port"
    diff "$out/port.json" "$out/$tag.port"
    inside "$check" >"$out/$tag.state"
    diff "$out/p$n" "$out/$tag.state" || fail "$tag: not P$n"
}
capture 1 1
capture 2 1001
for line in 1 2; do
    [ "$(sed -n "${line}p" "$out/p1")" != "$(sed -n "${line}p" "$out/p2")" ] || fail "identical markers"
done
echo "round,step,worker,point,held_us,answer_ms,started" >"$out/three.csv"
echo "round,to,answer_ms" >"$out/moves.csv"
record() {
    local tag=$round-$1
    right "$2"
    verify "$2" "$3" "$tag"
    if [ "$1" = moved ]; then
        # A read-ahead is not a disk rewind, even when the shop answers.
        sudo journalctl -u three-worker-b --since "@${from:0:10}.${from:10:6}" --no-pager -o short-precise |
            grep -F "a volume is rewound volume=$BOOT " >"$out/$tag.disk" || fail "$tag: no disk rewind"
    fi
    # After a restart the preparation for the next cut may itself need
    # a start from P2. Keep that fact in the CSV. The measured in-place
    # paths, including the one on B, must never silently take that route.
    case "$1" in
        morning|noon|moved|peer)
            jq -e '.started == false' "$out/$tag.rewind" >/dev/null || fail "$tag: not in place";;
    esac
    jq -er --arg row "$round,$1,$3,$2" --argjson ms "$(((when-from)/1000))" \
        'select(.held_still_us>0) | "\($row),\(.held_still_us),\($ms/1000),\(.started)"' \
        "$out/$tag.rewind" | tee -a "$out/three.csv"
}
back() {
    from=$(date +%s%N)
    timeout 180 vx machine rewind "$M" "${point[$2]}" --json >"$out/$round-$1.rewind"
    record "$@"
}
move() {
    local began
    began=$(date +%s%N)
    timeout 150 vx machine move "$M" --to "$1" --wait --json >"$out/$round-$1.move"
    right "$2"
    verify "$2" "$1" "$round-$1"
    echo "$round,$1,$(((when-began)/1000000))" >>"$out/moves.csv"
}

# As in machine-cut, make a write take long enough to cut the server.
# Before the write, kill with both CPUs parked. After the write, stop
# the VMM first and insist on seeing the disk commit after that stop.
vmm_of() {
    local pid
    for pid in $(pgrep -x virtax-vmm); do
        if grep -qs '^virtax-cpu-' /proc/"$pid"/task/*/comm; then echo "$pid"; fi
    done
}
parked() {
    sudo ps -L -p "$1" -o comm=,wchan:40= | awk '/^virtax-cpu-/ {print; if ($2 ~ /futex/) n++} END {exit n!=2}'
}
cut() {
    local step=$1 victim=$2 hold=$3 tag=$round-$1 storage vmm asked pid rc=0
    local group=/sys/fs/cgroup/system.slice/three-$victim.service
    local since tracer traced_by delay=enter
    pid=$(systemctl show -p MainPID --value three-worker-a)
    storage=$(pgrep -P "$pid" -f 'virtax-worker storage')
    vmm=$(vmm_of)
    [[ "$vmm" =~ ^[0-9]+$ && "$storage" =~ ^[0-9]+$ ]] || fail "ambiguous processes"
    grep -q 'three-worker-a.service' "/proc/$vmm/cgroup"
    [ "$hold" != late ] || delay=exit
    sudo strace -f -qq -e trace=pwrite64 -e inject=pwrite64:delay_$delay=2000000 \
        -o /dev/null -p "$storage" >>"$out/strace.log" 2>&1 &
    tracer=$!
    until_so 10 grep -q '^TracerPid:.*[1-9]' "/proc/$storage/status"
    traced_by=$(awk '/^TracerPid:/ {print $2}' "/proc/$storage/status")
    [ "$traced_by" -gt 1 ]
    if parked "$vmm" >"$out/$tag.before"; then fail "already parked"; fi
    from=$(date +%s%N)
    timeout 90 vx machine rewind "$M" "${point[1]}" --json >"$out/$tag.rewind" 2>"$out/$tag.err" &
    asked=$!
    until_so 6 parked "$vmm" >"$out/$tag.parked"
    until_so 6 ordered "$from" >"$out/$tag.ordered"
    if [ "$hold" = late ]; then
        sudo kill -STOP "$vmm"
        until_so 2 grep -q '^State:.*T (stopped)' "/proc/$vmm/status"
        since=$(date +%s.%6N)
        until_so 20 disk_logged "$since" >"$out/$tag.disk"
        grep -q 'a volume is rewound' "$out/$tag.disk"
    fi
    sudo cat "$group/cgroup.procs" >"$out/$tag.pids"
    kill -0 "$asked" || fail "rewind already ended"
    sudo kill -0 "$vmm"
    echo 1 | sudo tee "$group/cgroup.kill" >/dev/null
    echo "$round,$step,$hold,$victim,$from,$(date +%s%N)" | tee -a "$out/cuts.csv"
    until_so 10 test ! -e "$group/cgroup.procs"
    if [ "$step" = peer ]; then
        sudo kill -TERM "$traced_by"
        wait "$tracer" || true
        wait "$asked"
        record peer 1 worker-a
        sudo bash rewind-ci/three-servers.sh boot worker-b 192.0.2.12
    else
        wait "$asked" || rc=$?
        [ "$rc" != 0 ] && [ "$rc" -lt 124 ] || fail "unexpected command status $rc"
        jq -e --arg m "$M" --arg p "${point[1]}" '.machine==$m and .point==$p and .left=="unknown"' "$out/$tag.err"
        wait "$tracer" || true
        sudo bash rewind-ci/three-servers.sh boot worker-a 192.0.2.11
        local expected=2
        [ "$hold" != late ] || expected=1
        right "$expected"
        machine >"$out/$tag.json"
        [ "$(identity <"$out/$tag.json")" = "$same" ] && [ "$(port)" = "$public" ] || fail "$tag: identity changed"
        inside 'test ! -e /dev/shm/marker
            dd if=/marker bs=1M count=4 iflag=direct 2>/dev/null | sha256sum
            cat /proc/sys/kernel/random/boot_id
            psql -U postgres -Atc "select count(*),sum(number) from orders"' >"$out/$tag.cold"
        diff <(sed -n '1p;$p' "$out/p$expected") <(sed -n '1p;$p' "$out/$tag.cold")
        [ "$(sed -n '2p' "$out/$tag.cold")" != "$(sed -n '3p' "$out/p$expected")" ]
        echo "$round,$hold,$expected,$(((when-from)/1000000))" | tee -a "$out/cold.csv"
        # No in-memory state survives the loss of the VMM. Count the time
        # from the original order, including the cold boot and explicit retry.
        timeout 180 vx machine rewind "$M" "${point[1]}" --json >"$out/$round-retry.rewind"
        record retry 1 worker-a
    fi
}

ordered() {
    sudo journalctl -u three-worker-a --since "@${1:0:10}.${1:10:6}" --no-pager -o short-precise |
        grep -F 'ordered order=Rewind {' | grep -F "$BOOT" | grep -F 'ahead: false'
}
disk_logged() {
    sudo journalctl -u three-worker-a --since "@$1" --no-pager -o short-precise | grep -F "a volume is rewound volume=$BOOT "
}
# A paused machine takes the other path through control/bin/src/machine/to_point.rs.
# Catch the first agreed change before the worker can act on it. This time
# the original command must bring back P1 even after all of A is gone.
stopping() {
    machine >"$out/$round-stopping.json" &&
        jq -e '.phase=="paused" and .wanted=="stopped" and .on=="worker-a"' "$out/$round-stopping.json" >/dev/null
}
paused_cut() {
    local group=/sys/fs/cgroup/system.slice/three-worker-a.service asked
    vx machine pause "$M" --wait >/dev/null
    sudo systemctl freeze three-worker-a
    from=$(date +%s%N)
    timeout 180 vx machine rewind "$M" "${point[1]}" --json >"$out/$round-paused.rewind" &
    asked=$!
    until_so 10 stopping
    kill -0 "$asked"
    echo 1 | sudo tee "$group/cgroup.kill" >/dev/null
    echo "$round,paused,agreed,worker-a,$from,$(date +%s%N)" | tee -a "$out/cuts.csv"
    until_so 10 test ! -e "$group/cgroup.procs"
    sudo bash rewind-ci/three-servers.sh boot worker-a 192.0.2.11
    wait "$asked"
    jq -e '.started' "$out/$round-paused.rewind" >/dev/null
    record paused 1 worker-a
}
for round in $(seq "$rounds"); do
    inside 'rm -f /marker /dev/shm/marker; rm -rf /var/lib/postgresql/*; pkill -9 postgres || true'
    outside curl -sS -m 5 "http://${SHOP/ /:}/" | grep -q 'shop is broken'
    back morning 1 worker-a
    back noon 2 worker-a
    move worker-b 2
    back moved 1 worker-b
    move worker-a 1
done
echo "step 1 and live moves: $rounds rounds"
sudo apt-get install -y -q strace >"$out/apt.log"
echo "round,step,hold,victim,from_ns,killed_ns" >"$out/cuts.csv"
echo "round,cut,disk_point,answer_ms" >"$out/cold.csv"
for round in $(seq "$rounds"); do
    back pre-peer 2 worker-a
    until_so 30 serving "$round-before-peer"
    cut peer worker-b early
done
vx node exclude worker-b
for round in $(seq "$rounds"); do
    back pre-paused 2 worker-a
    paused_cut
done
for round in $(seq "$rounds"); do
    back pre-holder 2 worker-a
    hold=early
    if ((round % 2 == 0)); then hold=late; fi
    cut holder worker-a "$hold"
done
python3 - "$out" "$rounds" <<'PY' | tee "$out/three.txt"
import csv, pathlib, statistics, sys

out = pathlib.Path(sys.argv[1])
rounds = list(range(1, int(sys.argv[2]) + 1))
rows = list(csv.DictReader((out / "three.csv").open()))
for table, key, values in [("moves", "to", ["worker-a", "worker-b"]), ("cuts", "step", ["peer", "paused", "holder"])]:
    events = list(csv.DictReader((out / (table + ".csv")).open()))
    for value in values:
        assert [int(e["round"]) for e in events if e[key] == value] == rounds
print("step,rounds,started,median_held_ms,median_answer_ms,max_answer_ms")
for step in ("morning", "noon", "moved", "peer", "paused", "retry"):
    part = [r for r in rows if r["step"] == step]
    assert [int(r["round"]) for r in part] == rounds
    held = statistics.median(int(r["held_us"]) for r in part) / 1000
    answer = [float(r["answer_ms"]) for r in part]
    started = sum(r["started"] == "true" for r in part)
    print(f"{step},{len(part)},{started},{held:.1f},{statistics.median(answer):.1f},{max(answer):.1f}")
PY
if ((rounds >= 20)); then
    echo "PROVED machine-three: $rounds rounds of damage, both directions, live move and rewind, peer loss, paused holder loss and cold boot with explicit retry"
else
    echo "Short check only: $rounds rounds"
fi
