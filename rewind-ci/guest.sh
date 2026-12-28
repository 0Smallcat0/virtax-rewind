# Sourced: the Linux guest's kernel and disks, in $guest.
guest="$RUNNER_TEMP/guest"
worker/vmm/try/guest "$guest" >"$out/guest.txt"
tree=$(mktemp -d)
tar -xzf "$guest/alpine.tar.gz" -C "$tree"
# The modules of that kernel for vsock, which it does not have built in.
version=6.8.0-147
package=linux-modules-$version-generic_$version.147_amd64.deb
for from in https://archive.ubuntu.com/ubuntu/pool/main/l/linux https://launchpad.net/ubuntu/+archive/primary/+files; do
    ! curl -fsSL --retry 3 -o "$guest/modules.deb" "$from/$package" || break
done
echo "3b9188304d600fc35a4f4d1f99751f7ea485bb7f9e0cb87831d4ebf2d3423d9d  $guest/modules.deb" | sha256sum --check --quiet
unpacked=$(mktemp -d)
dpkg-deb -x "$guest/modules.deb" "$unpacked"
mkdir "$tree/modules"
for module in vsock vmw_vsock_virtio_transport_common vmw_vsock_virtio_transport; do
    zstd -dq "$unpacked/lib/modules/$version-generic/kernel/net/vmw_vsock/$module.ko.zst" -o "$tree/modules/$module.ko"
done
rm -r "$unpacked"
gcc -Wall -Werror -static -O2 -o "$tree/init" rewind-ci/guest.c
rm -f "$guest/root.ext4"
mkfs.ext4 -q -F -d "$tree" "$guest/root.ext4" 64M
mkfs.ext4 -q -F "$guest/work.ext4" 64M
