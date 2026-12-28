# Sourced: the Linux guest's kernel and disks, in $guest.
guest="$RUNNER_TEMP/guest"
worker/vmm/try/guest "$guest" >"$out/guest.txt"
tree=$(mktemp -d)
tar -xzf "$guest/alpine.tar.gz" -C "$tree"
gcc -Wall -Werror -static -O2 -o "$tree/init" rewind-ci/guest.c
rm -f "$guest/root.ext4"
mkfs.ext4 -q -F -d "$tree" "$guest/root.ext4" 64M
mkfs.ext4 -q -F "$guest/work.ext4" 64M
