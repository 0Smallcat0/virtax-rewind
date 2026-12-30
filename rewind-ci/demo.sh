#!/bin/bash
# A shop in one machine, its database and its web server, behind a public port.
# It keeps two points, morning and noon. Somebody deletes the database's files.
# One command, and the same machine, at the same address, is where it was at
# noon. Then it goes back to the morning, and forward to noon again.
#
# For a Virtax of your own that runs this tree's programs, with vx set up for
# it (VIRTAX_API, VIRTAX_API_KEY) and jq. A public port answers callers from
# outside the server: run this on another computer, or say in CALL how to call.
#   RANGE   the range to take the public port from; the first for ports, if unset
#   KEEP=1  leaves the machine there at the end
#   CAST    a file for asciinema to record it in, from the shop's first answer on
set -euo pipefail
CALL=${CALL:-curl}
say() { printf '\n\033[1m# %s\033[0m\n' "$*"; sleep "${PACE:-0}"; }
run() {
    printf '\033[32m$\033[0m %s\n' "$(sed "s/ -- / -- \\\\\n    /; s/\$CALL/curl/; s/\$AT/$AT/" <<<"$1")"
    sleep "${PACE:-0}"
    FROM=$(now_ms)
    eval "$1"
    TOOK=$(($(now_ms) - FROM))
}
# back_to POINT ORDERS: the rewind, and the time until the shop is right.
back_to() {
    run "vx machine rewind \$M \$$1"
    until_shop_says "$2 orders"
    local right=$(($(now_ms) - FROM))
    echo "$TOOK ms for the command"
    echo "$right ms from the command to the shop's right answer"
    run '$CALL -s http://$AT/'
}
made() { jq -r .id; }
now_ms() { echo $(($(date +%s%N) / 1000000)); }
shop() { $CALL -fsS -m 2 "http://$AT/" 2>&1; }
shop_says() { [ "$(shop)" = "$1" ]; }
until_shop_says() {
    local end=$((SECONDS + 90))
    until shop_says "$1"; do
        [ "$SECONDS" -lt "$end" ] || { echo "the shop says: $(shop)"; exit 1; }
        sleep 0.02
    done
}

if [ -z "${SHOP_MADE:-}" ]; then
    RANGE=${RANGE:-$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)}
    NET=$(vx network create --name shop --json | made)
    BOOT=$(vx disk from-image docker.io/library/postgres:19-alpine --name shop-boot --json | made)
    vx disk wait "$BOOT" >/dev/null
    # What the machine runs: the image's database, and a web server that asks it.
    START='cat >/shop.sh <<"END"
#!/bin/sh
while read -r line && [ "${#line}" -gt 1 ]; do :; done
if said=$(psql -U postgres -Atc "select count(*) from orders" 2>&1); then
    printf "HTTP/1.0 200 OK\r\n\r\n%s orders\n" "$said"
else
    printf "HTTP/1.0 500 Broken\r\n\r\nthe shop is broken: %s\n" "$(echo "$said" | head -n 1)"
fi
END
chmod +x /shop.sh
docker-entrypoint.sh postgres &
exec nc -lk -p 8080 -e /shop.sh'
    M=$(vx machine create "$BOOT" --name shop --cpus 2 --memory 1G --net "eth0=$NET" \
        --env POSTGRES_PASSWORD=demo --json -- sh -c "$START" | made)
    vx machine wait "$M" running >/dev/null
    PORT=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | made)
    AT=$(vx port get "$PORT" --json | jq -r '"\(.address):\(.port)"')
    export M AT
    inside() { vx machine exec "$M" -- sh -c "$1"; }
    SECONDS=0
    until inside 'psql -h 127.0.0.1 -U postgres -c "create table orders (number int)"' >/dev/null 2>&1; do
        [ "$SECONDS" -lt 90 ] || { echo "the database does not start"; exit 1; }
        sleep 1
    done
    inside 'psql -qU postgres -c "insert into orders select generate_series(1, 1000)"'
    until_shop_says "1000 orders"
    export PORT SHOP_MADE=1
    if [ -n "${CAST:-}" ]; then
        exec asciinema rec --overwrite -c "bash $0" "$CAST"
    fi
fi

say "A shop: Postgres and a web server in one machine, behind a public port."
run 'vx machine get $M | sed -n 1,10p'
run '$CALL -s http://$AT/'

say "A point: its memory and its disk at one instant."
run 'MORNING=$(vx machine capture $M --name morning --json | jq -r .id)'
# The capture returns before the point is taken.
run 'vx point wait $MORNING'

say "It goes on selling. A second point at noon."
run 'vx machine exec $M -- psql -qU postgres -c "insert into orders select generate_series(1001, 1234)"'
run '$CALL -s http://$AT/'
run 'NOON=$(vx machine capture $M --name noon --json | jq -r .id)'
run 'vx point wait $NOON'

say "Then somebody deletes the database, and kills it."
run 'vx machine exec $M -- sh -c "rm -rf /var/lib/postgresql/*; pkill -9 postgres" || true'
run '$CALL -s -m 2 http://$AT/ || true'

say "Back to the point of noon: one command, the same machine."
back_to NOON 1234

say "Any point it keeps: back to the morning, then forward to noon."
back_to MORNING 1000
back_to NOON 1234

say "It takes the next order. It is still the same machine."
run 'vx machine exec $M -- psql -qU postgres -c "insert into orders values (1235)"'
run '$CALL -s http://$AT/'
run 'vx machine get $M | sed -n 1,10p'
# So that the end can be read.
sleep "${PACE:-0}"

if [ -z "${KEEP:-}" ]; then
    { vx port release "$PORT"; vx machine remove "$M" --disks all; vx point remove "$MORNING"; vx point remove "$NOON"; } >/dev/null 2>&1 || true
fi
