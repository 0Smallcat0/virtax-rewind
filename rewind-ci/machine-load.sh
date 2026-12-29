#!/bin/bash
# A shop, its database and its web server in one machine of two processors
# behind a public port, taken back to its point ROUNDS times in the middle of
# work: writes past the guest's cache, database transactions and memory being
# written inside, and callers outside taking and giving bytes without a pause.
# None of the work was there at the point, so after each rewind the machine is
# compared with it exactly: the blocks that were being written, the memory, the
# rows. After the first round, every 100 rounds and at the end, every block of
# its disks. At the end its file system is checked by another machine.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine-load.log") 2>&1
fail() { echo "FAILED: $*"; exit 1; }
rounds=${ROUNDS:-1}
[ "$rounds" -gt 1 ] || rounds=1000
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name shop --json | id)
BOOT=$(vx disk from-image docker.io/library/postgres:19-alpine --name shop-boot --json | id)
vx disk wait "$BOOT"
START='cat >/shop.sh <<"END"
#!/bin/sh
while read -r line && [ "${#line}" -gt 1 ]; do :; done
if said=$(psql -U postgres -Atc "select count(*), sum(number) from orders" 2>&1); then
    printf "HTTP/1.0 200 OK\r\n\r\n%s\n" "$said"
else
    printf "HTTP/1.0 500 Broken\r\n\r\n%s\n" "$said"
fi
END
cat >/gives.sh <<"END"
#!/bin/sh
exec cat /dev/zero
END
cat >/takes.sh <<"END"
#!/bin/sh
exec cat >/dev/null
END
cat >/work.sh <<"END"
#!/bin/sh
while :; do dd if=/dev/urandom of=/load bs=1M count=64 conv=notrunc oflag=direct; done &
while :; do dd if=/dev/urandom of=/dev/shm/held bs=1M count=64 conv=notrunc; done &
exec pgbench -U postgres -n -c 4 -j 2 -T 600 postgres
END
chmod +x /*.sh
docker-entrypoint.sh postgres -c autovacuum=off -c checkpoint_timeout=1d &
nc -lk -p 9090 -e /gives.sh &
nc -lk -p 9091 -e /takes.sh &
exec nc -lk -p 8080 -e /shop.sh'
M=$(vx machine create "$BOOT" --name shop --cpus 2 --memory 1G --net "eth0=$NET" \
    --env POSTGRES_PASSWORD=demo --json -- sh -c "$START" | id)
vx machine wait "$M" running
at() { vx port get "$(vx port allocate "$RANGE" tcp --to "$M:eth0:$1" --json | id)" --json | jq -r '"\(.address) \(.port)"'; }
SHOP=$(at 8080) GIVES=$(at 9090) TAKES=$(at 9091)
inside() { timeout 180 vx machine exec "$M" -- sh -c "$1"; }
until_so 90 inside 'psql -h 127.0.0.1 -U postgres -c "create table orders (number int)"' >/dev/null 2>&1
inside 'psql -qU postgres -c "insert into orders select generate_series(1, 1000)" && pgbench -U postgres -i -q -s 2 postgres 2>&1 | tail -n 1'
inside 'head -c 67108864 /dev/urandom >/dev/shm/held && head -c 67108864 /dev/urandom >/load'
inside 'psql -qU postgres -c "vacuum analyze" -c "checkpoint"; sync'
RIGHTLY="1000|500500"
# Every call starts a psql in the machine: one every 50 ms.
coproc RIGHT { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/until-right.py" 50; }
right() { echo "$SHOP $1" >&"${RIGHT[1]}"; read -r WHEN <&"${RIGHT[0]}"; [ "$WHEN" != none ]; }
right "$RIGHTLY" || fail "the shop does not answer"
# The blocks and the memory the work writes, the rows, the programs running.
CHECK='dd if=/load bs=1M iflag=direct 2>/dev/null | sha256sum; sha256sum </dev/shm/held
cat /proc/sys/kernel/random/boot_id; pidof postgres | tr " " "\n" | sort -n | head -n 1
psql -U postgres -Atc "select count(*), sum(number) from orders" -c "select count(*) from pgbench_history"
if pidof pgbench dd; then echo "work of after the point runs"; fi'
STANDS=$(inside "$CHECK")
tee "$out/stands.txt" <<<"$STANDS"
# After the first check, which leaves its own marks: when a file was first read,
# what the database noted of its rows. The scripts the callers outside start are
# read here too: their first call after a rewind would leave such a mark.
inside '/gives.sh | head -c 1 >/dev/null; /takes.sh </dev/null; psql -qU postgres -c checkpoint'
at_rest || fail "no point to compare with"
echo "$POINT_DISKS" >"$out/disks-point.txt"
POINT=$(vx machine capture "$M" --name before --json | id)
vx point wait "$POINT"
said() { vx machine get "$M" --json | jq -S .; }
SAID=$(said)
VMMS=$(pgrep -af virtax-vmm)

# shellcheck disable=SC2086
coproc NETLOAD { sudo ip netns exec caller python3 -I "$PWD/rewind-ci/net-load.py" $GIVES "${TAKES##* }" 8; }
moved() { echo >&"${NETLOAD[1]}"; read -r TAKEN GIVEN CALLS <&"${NETLOAD[0]}"; }
moved
was="$TAKEN $GIVEN"
echo "round,worked_ms,sectors_written,mib_taken,mib_given,answers_ms,held_still_us,disks_us,memory_us" >"$out/machine-load.csv"
SECONDS=0
for round in $(seq "$rounds"); do
    pause=$((RANDOM % 400 + 20))
    wrote=$(inside "psql -qU postgres -c 'insert into orders values (0)' || exit 1
        written() { awk '{s += \$7} END {print s}' /sys/block/vd*/stat; }
        from=\$(written)
        setsid /work.sh >/dev/null 2>&1 </dev/null &
        while [ \$(written) = \$from ]; do usleep 5000; done
        usleep ${pause}000
        [ $((round % 10)) != 0 ] || { rm -rf /var/lib/postgresql/*; pkill -9 postgres; }
        echo \$((\$(written) - from))") || fail "round $round: the work did not start"
    [ "$wrote" -gt 0 ] || fail "round $round: the work wrote nothing"
    moved
    read -r taken given <<<"$was"
    was="$TAKEN $GIVEN"
    echo "$SHOP $RIGHTLY" >&"${RIGHT[1]}"
    from=$(date +%s%N)
    vx machine rewind "$M" "$POINT" --json >"$RUNNER_TEMP/said" || fail "round $round: the rewind"
    read -r WHEN <&"${RIGHT[0]}"
    [ "$WHEN" != none ] || fail "round $round: the shop does not answer again"
    stands=$(inside "$CHECK") || fail "round $round: the machine does not answer"
    [ "$stands" = "$STANDS" ] || { diff <(echo "$STANDS") <(echo "$stands") || true; fail "round $round: the machine is not at the point"; }
    jq -r --arg row "$round,$pause,$wrote,$(((TAKEN - taken) >> 20)),$(((GIVEN - given) >> 20))" --argjson a "$((WHEN - from))" \
        '"\($row),\($a / 1e6),\(.held_still_us),\(.disks_us),\(.memory_us)"' "$RUNNER_TEMP/said" >>"$out/machine-load.csv"
    if [ "$round" = 1 ] || [ $((round % 100)) = 0 ] || [ "$round" = "$rounds" ]; then
        disks_stand || fail "round $round: the disks are not the point's"
        said | diff <(echo "$SAID") - || fail "round $round: vx machine get says something else"
        pgrep -af virtax-vmm | grep -Fx "$(head -n 1 <<<"$VMMS")" >/dev/null || fail "round $round: another VMM process runs"
        echo "round $round after $SECONDS s: every block of the disks is the point's"
    fi
done
python3 -I - "$out/machine-load.csv" <<'END' | tee "$out/machine-load.txt"
import csv, statistics, sys
rows = list(csv.DictReader(open(sys.argv[1])))
print(len(rows), "rewinds in the middle of work, none missed")
for part in ("sectors_written", "mib_taken", "mib_given", "answers_ms", "held_still_us", "disks_us", "memory_us"):
    took = sorted(float(r[part]) for r in rows)
    print(part, f"least {took[0]:.1f}, median {statistics.median(took):.1f}, 95th percentile {took[-(-95 * len(took) // 100) - 1]:.1f}, most {took[-1]:.1f}")
END

echo "== its file system, checked by another machine"
END_POINT=$(vx machine capture "$M" --name after --json | id)
vx point wait "$END_POINT"
COPY=$(vx disk copy "$(vx point get "$END_POINT" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name checked --json | id)
vx disk wait "$COPY"
CHECKER=$(vx disk from-image docker.io/library/ubuntu:22.04 --name checker-boot --json | id)
vx disk wait "$CHECKER"
C=$(vx machine create "$CHECKER" --name checker --block "checked=$COPY" --net "eth0=$NET" --json -- sleep infinity | id)
vx machine wait "$C" running
vx machine exec "$C" -- sh -c 'boot=$(awk "\$2 == \"/\" {print \$1}" /proc/mounts); lsblk
for d in /dev/vd*; do
    [ "$d" != "$boot" ] && [ "$(blkid -o value -s TYPE "$d")" = ext4 ] && ! grep -q "^$d " /proc/mounts || continue
    mount "$d" /mnt && ls /mnt/load && umount /mnt && e2fsck -fn "$d" && echo "clean once its journal is played" && exit 0
done
exit 1' | tee "$out/file-system.txt"
grep -q 'clean once its journal is played' "$out/file-system.txt" || fail "the file system is not clean"
only_our_vmms
echo PROVED machine-load
