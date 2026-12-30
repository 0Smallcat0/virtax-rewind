#!/bin/bash
# On a disposable runner, after one-server.sh and ours.sh. Use the installed
# guest, programs, keys and module with fresh state for all three servers.
# installer/try/hosts-proof (mixed), worker/try/joined and fabric/try/stand-in.
set -euo pipefail
base=/var/tmp/three
sub=nqn.2026-12.dev.virtax:proof
pool=192.0.2.1
script=$(realpath "$0")

# Network namespaces do not isolate the module's table of memory layers.
# Build each worker its own copy. Only the module and misc device names
# differ. The original devices serve as mount points in both namespaces.
modules() {
    local dir=$RUNNER_TEMP/second zig sum
    zig=zig-x86_64-linux-$(sed -n 's/^zig_version=//p' setup)
    sum=$(sed -n 's/^    zig_sha256=//p' setup | head -n 1)
    mkdir "$dir"
    curl -fsSL --retry 3 "https://ziglang.org/download/${zig##*-}/$zig.tar.xz" -o "$dir/zig.tar.xz"
    echo "$sum  $dir/zig.tar.xz" | sha256sum -c -
    tar -xJf "$dir/zig.tar.xz" -C "$dir"
    cp -r worker/kernel/{Kbuild,Makefile,c,compiler,zig.c,zig-kernel} "$dir/"
    (cd worker/kernel && "$dir/$zig/zig" $(grep -v '^#' zig-as-c) -femit-bin="$dir/host.c" zig/host.zig)
    cd "$dir"
    sudo install -d -m 700 "$base"
    for node in worker-a worker-b; do
        mkdir "$node"
        cp -r Kbuild Makefile c compiler zig.c zig-kernel host.c "$node/"
        sed -i "s/virtax_host/virtax_${node#worker-}/g" "$node/Kbuild"
        sed -i "s/\.name = \"virtax-/\.name = \"$node-/" "$node"/c/{control,memory,storage}.c
        make -C "$node" -j4 modules
        sudo install -Dm644 "$node/virtax_${node#worker-}.ko" "$base/$node/module.ko"
        sudo sha256sum "$base/$node/module.ko"
    done
}

# A worker and everything it starts share one cgroup. Its local store and
# held.json survive a kill. Its sockets and pinned BPF maps do not.
server() {
    local dir=$base/$1
    for device in control memory storage; do
        mount --bind "/dev/$1-$device" "/dev/virtax-$device"
    done
    mount --bind "/sys/module/virtax_${1#worker-}" /sys/module/virtax_host
    mount --bind "$dir/state" /var/lib/virtax
    mount -t tmpfs tmpfs /run/virtax
    mount -t bpf bpf /sys/fs/bpf
    mkdir -p /run/virtax/{storage,vmm}
    source /usr/share/virtax/guest/manifest
    export VIRTAX_LOG=info
    local sockets=(--link /run/virtax/storage/link.sock --blocks /run/virtax/storage/blocks.sock)
    virtax-worker storage --config "$dir/storage.toml" "${sockets[@]}" &
    for _ in $(seq 300); do
        [ ! -S /run/virtax/storage/link.sock ] || break
        kill -0 "$!"
        sleep .1
    done
    exec virtax-worker --config "$dir/node.toml" --pools "$dir/storage.toml" "${sockets[@]}" \
        --held /var/lib/virtax/worker/held.json --vmm /usr/local/bin/virtax-vmm --vmms /run/virtax/vmm \
        --kernel /usr/share/virtax/guest/bzImage --firmware /usr/share/virtax/guest/firmware.fd \
        --assets /usr/share/virtax/guest/assets --library "$VIRTAX_GUEST_LIBRARY" \
        --taps virtax-x --network --outside eth0
}

listen() {
    for _ in $(seq 200); do
        if (exec 3<>"/dev/tcp/$1/$2") 2>/dev/null; then return; fi
        sleep .1
    done
    echo "nothing at $1:$2"; exit 1
}

boot() {
    local node=$1 at=$2
    if [ -e "/run/netns/$node" ]; then
        [ -z "$(ip netns pids "$node")" ]
        # The last socket can outlive the processes. Drop the bridge end
        # explicitly so that its name is free for the new namespace.
        ip link del "to-$node"
        ip netns del "$node"
        # Lose the kernel's memory of this worker too. The last reference
        # can outlive the cgroup briefly, as in module.sh. Never force it.
        local module=virtax_${node#worker-}
        for _ in $(seq 100); do
            if rmmod "$module"; then break; fi
            sleep .1
        done
        [ ! -d "/sys/module/$module" ] || { echo "$module is still held"; exit 1; }
    fi
    insmod "$base/$node/module.ko"
    udevadm settle
    ls -l /dev/"$node"-{control,memory,storage}
    ip netns add "$node"
    ip link add "to-$node" type veth peer name eth0 netns "$node"
    ip link set "to-$node" master underlay up
    ip -n "$node" addr add "$at/24" dev eth0
    ip -n "$node" link set lo up
    ip -n "$node" link set eth0 up
    ip -n "$node" route add default via "$pool"
    ip netns exec "$node" sysctl -qw net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0 net.ipv4.conf.eth0.rp_filter=0
    systemd-run --collect --unit="three-$node" -p LimitMEMLOCK=infinity -p LimitNOFILE=1048576 \
        ip netns exec "$node" unshare --mount --propagation private bash "$script" server "$node"
    listen "$at" 7403
}

case "$1" in
    module) modules; exit;;
    server) server "$2";;
    boot) boot "$2" "$3";;
    setup) ;;
    *) exit 2;;
esac
[ "$1" = setup ] || exit 0
umask 077
mkdir -p "$base" /run/virtax
systemctl stop 'virtax*'
pkill -x virtax-vmm || true
ip link add underlay type bridge
ip addr add "$pool/24" dev underlay
ip addr add 192.0.2.2/32 dev underlay
ip link set underlay up
sysctl -qw net.ipv4.ip_forward=1
iptables -I FORWARD -i underlay -j ACCEPT
iptables -I FORWARD -o underlay -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
iptables -t nat -A POSTROUTING -s 192.0.2.0/24 ! -o underlay -j MASQUERADE
mkdir -p /etc/netns/{worker-a,worker-b}
for node in worker-a worker-b; do
    cp /run/systemd/resolve/resolv.conf "/etc/netns/$node/resolv.conf"
done

# The only device exported is a new sparse file on this runner.
if ! modprobe nvmet-tcp; then
    apt-get update -qq
    apt-get install -y "linux-modules-extra-$(uname -r)"
    modprobe nvmet-tcp
fi
mountpoint -q /sys/kernel/config || mount -t configfs none /sys/kernel/config
target=/sys/kernel/config/nvmet
ns=$target/subsystems/$sub/namespaces/1
port=$target/ports/1
mkdir -p "$ns" "$port"
truncate -s 256G "$base/pool"
nguid=$(cat /proc/sys/kernel/random/uuid)
echo 1 >"$target/subsystems/$sub/attr_allow_any_host"
echo -n "$base/pool" >"$ns/device_path"
echo "$nguid" >"$ns/device_nguid"
echo 1 >"$ns/enable"
echo tcp >"$port/addr_trtype"
echo ipv4 >"$port/addr_adrfam"
echo "$pool" >"$port/addr_traddr"
echo 4420 >"$port/addr_trsvcid"
ln -s "$target/subsystems/$sub" "$port/subsystems/$sub"

# Keep the installer's [common] and ranges. The control node is now on
# the bridge that both workers reach. Only the caller uses out0.
sed -e '/^\[own\]/,$d' -e '/^\[\[common.controls\]\]/,/^$/s/^at = .*/at = "192.0.2.1"/' \
    /etc/virtax/control.toml >"$base/common"
config() {
    local dir=$base/$1
    mkdir -p "$dir/state"/{storage,worker}
    cat "$base/common" >"$dir/node.toml"
    cat >>"$dir/node.toml" <<EOF

[own]
name = "$1"
at = "$2"
listen = "$2"
keep = "$dir/state"
$3
EOF
}
config ctl-0 "$pool" ''
config ingress-0 192.0.2.2 'addresses = ["198.51.100.1"]'
systemd-run --unit=three-control virtax-control --config "$base/ctl-0/node.toml"
listen "$pool" 7400
for _ in $(seq 30); do
    if virtax-control --config "$base/ctl-0/node.toml" key --name three >"$base/key"; then break; fi
    sleep 1
done
test -s "$base/key"
export VIRTAX_API=$pool
VIRTAX_API_KEY=$(cat "$base/key")
export VIRTAX_API_KEY
vx=$2
# Like installer/src/control_api.rs::joined_once_rules_said. The listener
# may be up before control has heard which rules the new node supports.
join() {
    for _ in $(seq 30); do
        if reply=$("$vx" node join "$@" 2>&1); then echo "$reply"; return 0; fi
        echo "$reply" >&2
        grep -q "the node's build cannot apply" <<<"$reply" || return 1
        sleep 1
    done
    return 1
}
systemd-run --unit=three-ingress -p LimitMEMLOCK=infinity virtax-ingress --config "$base/ingress-0/node.toml" --edge out0 --pins /sys/fs/bpf/three-ingress
listen 192.0.2.2 7402
join ingress-0 ingress 192.0.2.2
for node in worker-a worker-b; do
    at=192.0.2.11
    [ "$node" = worker-a ] || at=192.0.2.12
    config "$node" "$at" 'spare = 1'
    cat >"$base/$node/storage.toml" <<EOF
node = "$node"
local = "/var/lib/virtax/storage"
[target]
paths = ["$pool:4420"]
subsystem = "$sub"
host_nqn = "nqn.2026-12.dev.virtax:$node"
host_id = "$(cat /proc/sys/kernel/random/uuid)"
[pools.shared]
nguid = "$nguid"
EOF
    boot "$node" "$at"
    join "$node" worker "$at"
done
"$vx" node list --json
