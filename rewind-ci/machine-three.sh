#!/bin/bash
set -euo pipefail
out=$RUNNER_TEMP/results
exec > >(tee "$out/machine-three.log") 2>&1
logs() {
    for unit in control ingress worker-a worker-b; do
        sudo journalctl -u "three-$unit" --no-pager -o short-precise >"$out/$unit.log"
        tail -n 12 "$out/$unit.log"
    done
}
trap logs EXIT
sudo bash rewind-ci/three-servers.sh setup "$HOME/.local/bin/vx"
source rewind-ci/vx.sh
export VIRTAX_API=192.0.2.1
VIRTAX_API_KEY=$(sudo cat /var/tmp/three/key)
vx node list --json >"$out/nodes.json"
vx network create --name shop --json
vx disk from-image docker.io/library/postgres:19-alpine --name shop-boot --json | tee "$out/image.json"
vx disk wait "$(id <"$out/image.json")"
