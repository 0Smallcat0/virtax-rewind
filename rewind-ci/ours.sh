#!/bin/bash
# Puts this tree's programs, host module and guest's init (build.sh, in $1) in
# the place of those of the release one-server.sh installed. PARTS names the
# programs, all of them when it is not set. The cluster, its state, units and
# configuration and the guest's kernel stay as the installer made them.
set -euo pipefail
from=$(realpath "$1")
read -ra parts <<<"${PARTS:-virtax-vmm virtax-worker virtax-control virtax-ingress vx}"
source rewind-ci/module.sh
(cd "$from" && sha256sum -c --quiet sums)
ko="$from/virtax_host.ko"
# Hosts of one image do not all run one kernel, and a module is of one kernel.
if [ "$(cat "$from/kernel")" != "$(uname -r)" ]; then
    echo "the module was built for $(cat "$from/kernel"), and this host runs $(uname -r): it is built again"
    ko=$(
        set -euo pipefail
        exec 3>&1 >&2
        source rewind-ci/tools.sh
        cargo build --release --locked -p virtax-host-module --message-format=json-render-diagnostics >"$RUNNER_TEMP/module.json"
        module <"$RUNNER_TEMP/module.json" >&3
    )
fi
mapfile -t units < <(systemctl list-units --plain --no-legend --state=active 'virtax*' | awk '{print $1}')
echo "units: ${units[*]}"
sudo systemctl stop 'virtax*'
# A worker leaves its VMMs running when it stops, and takes up the spare ones as
# it starts: those of the release would run the first machines.
if pgrep -x virtax-vmm >/dev/null; then
    sudo pkill -x virtax-vmm
    for _ in $(seq 100); do pgrep -x virtax-vmm >/dev/null || break; sleep 0.1; done
    ! pgrep -x virtax-vmm || { echo "the release's spare VMMs do not end"; exit 1; }
fi
load "$ko"
for part in "${parts[@]}"; do
    at=$(command -v "$part" || echo "/usr/local/bin/$part")
    [ "$part" != vx ] || at="$HOME/.local/bin/vx"
    echo "$at was $(sha256sum <"$at" | cut -c1-16), is $(sha256sum <"$from/$part" | cut -c1-16)"
    sudo install -m 0755 "$from/$part" "$at"
done
guest=/usr/share/virtax/guest
library=$(cat "$from/library")
echo "init was $(sudo grep VIRTAX_GUEST_LIBRARY "$guest/manifest" | cut -d = -f 2 | cut -c1-16), is ${library:0:16}"
sudo install -m 0755 "$from/guest/init/root" "$guest/assets/init/root"
sudo install -m 0755 "$from"/guest/init/lib/* "$guest/assets/init/lib/"
sudo install -m 0644 "$from/guest/init/$library" "$guest/assets/init/$library"
sudo sed -i "s/^VIRTAX_GUEST_LIBRARY=.*/VIRTAX_GUEST_LIBRARY=$library/" "$guest/manifest"
sudo systemctl start "${units[@]}"
for unit in "${units[@]}"; do systemctl is-active --quiet "$unit" || { journalctl -u "$unit" -n 40 --no-pager; exit 1; }; done
