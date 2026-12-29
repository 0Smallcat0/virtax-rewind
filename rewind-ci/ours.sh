#!/bin/bash
# Puts this tree's programs and host module (build.sh, in $1) in the place of
# those of the release one-server.sh installed. PARTS names the programs, all
# of them when it is not set. The cluster, its state, units, configuration and
# guest stay as the installer made them.
set -euo pipefail
from=$(realpath "$1")
read -ra parts <<<"${PARTS:-virtax-vmm virtax-worker virtax-control virtax-ingress vx}"
source rewind-ci/module.sh
[ "$(cat "$from/kernel")" = "$(uname -r)" ] || { echo "the module was built for $(cat "$from/kernel"), and this host runs $(uname -r)"; exit 1; }
(cd "$from" && sha256sum -c --quiet sums)
mapfile -t units < <(systemctl list-units --plain --no-legend --state=active 'virtax*' | awk '{print $1}')
echo "units: ${units[*]}"
sudo systemctl stop 'virtax*'
load "$from/virtax_host.ko"
for part in "${parts[@]}"; do
    at=$(command -v "$part" || echo "/usr/local/bin/$part")
    [ "$part" != vx ] || at="$HOME/.local/bin/vx"
    echo "$at was $(sha256sum <"$at" | cut -c1-16), is $(sha256sum <"$from/$part" | cut -c1-16)"
    sudo install -m 0755 "$from/$part" "$at"
done
sudo systemctl start "${units[@]}"
for unit in "${units[@]}"; do systemctl is-active --quiet "$unit" || { journalctl -u "$unit" -n 40 --no-pager; exit 1; }; done
