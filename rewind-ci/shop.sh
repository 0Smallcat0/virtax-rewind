# Sourced: a shop, its database and its web server in one machine of two
# processors behind a public port, with two more ports that give and take bytes
# without an end, /work.sh that writes past the guest's cache, does database
# transactions and writes memory until it is killed, and RIGHT, which calls the
# shop from outside until it answers rightly.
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
docker-entrypoint.sh postgres -c autovacuum=off -c checkpoint_timeout=1d -c bgwriter_lru_maxpages=0 -c wal_level=minimal -c max_wal_senders=0 &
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
