#!/bin/bash
# The documented path on a cluster of one that runs this tree's programs: a
# machine from an image, a command in it, a public port, a point, and a
# machine from the point.
set -euo pipefail
source rewind-ci/vx.sh
out="$RUNNER_TEMP/results"
trap 'node_logs "$out"' EXIT
exec > >(tee "$out/machine.log") 2>&1
vx version
vx node list
RANGE=$(vx range list --json | jq -r '.ranges[] | select(.use == "ports") | .name' | head -n 1)
NET=$(vx network create --name web --json | id)
BOOT=$(vx disk from-image docker.io/library/busybox:1.37 --name web-boot --json | id)
timed disk vx disk wait "$BOOT"
M=$(vx machine create "$BOOT" --name web-1 --cpus 2 --memory 512M --net "eth0=$NET" --json -- \
    sh -c 'mkdir -p /www && echo first >/www/index.html && exec httpd -f -p 8080 -h /www' | id)
timed create vx machine wait "$M" running
vx machine exec "$M" -- uname -a
PORT=$(vx port allocate "$RANGE" tcp --to "$M:eth0:8080" --json | id)
AT=$(vx port get "$PORT" --json | jq -r '"\(.address):\(.port)"')
echo "the public port is $AT"
answers() { [ "$(outside curl -fsS -m 2 "http://$AT/" 2>&1)" = "$1" ]; }
until_so 30 answers first || { outside curl -v -m 3 "http://$AT/"; exit 1; }
echo "the public port $AT answers"
POINT=$(vx machine capture "$M" --name before --json | id)
timed point vx point wait "$POINT"
vx machine exec "$M" -- sh -c 'echo second >/www/index.html; sync'
answers second
COPY=$(vx disk copy "$(vx point get "$POINT" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name web-1-boot --json | id)
vx disk wait "$COPY"
M2=$(vx machine create "$COPY" --point "$POINT" --name web-1 --net "eth0=$NET" --json | id)
timed from_point vx machine wait "$M2" running
vx port route "$PORT" --to "$M2:eth0:8080"
until_so 30 answers first
echo "the machine from the point answers with the point's page"
vx machine get "$M"
vx point get "$POINT"
sudo sha256sum "$(sudo readlink /proc/"$(pgrep -o virtax-vmm)"/exe)"
echo PROVED machine
