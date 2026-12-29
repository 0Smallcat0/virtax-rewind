#!/bin/bash
# guest.sh REPOSITORY COMMIT OUTPUT [FIX]: a guest with lwIP as it was at
# COMMIT, and of FIX, another commit, only what it changed.
set -euo pipefail
source rewind-ci/fuzz/common.sh
repository=$1 commit=$2 output=$3 fix=${4:-}
work="$output.o"
rm -rf "$work"
mkdir -p "$work"
git -C "$repository" archive "$commit" src | tar -x -C "$work"
if [[ -n "$fix" ]]; then
    git -C "$repository" diff "$fix^" "$fix" -- src | patch -s -p1 -d "$work"
fi
lwip="$work/src"
common+=(-Irewind-ci/fuzz/libc -Irewind-ci/fuzz/lwip "-I$lwip/include" -Wno-unused-parameter -Wno-sign-compare)
kit=(rewind-ci/fuzz/start.S rewind-ci/fuzz/kit.c rewind-ci/fuzz/heap.c rewind-ci/fuzz/libc/libc.c)
target=("$lwip"/core/*.c "$lwip"/core/ipv4/*.c "$lwip"/core/ipv6/*.c "$lwip/netif/ethernet.c"
    "$lwip"/apps/http/{httpd,fs,http_client}.c "$lwip"/apps/mdns/*.c "$lwip"/apps/snmp/*.c
    "$lwip/apps/netbiosns/netbiosns.c" "$lwip/apps/tftp/tftp.c" "$lwip/apps/lwiperf/lwiperf.c" rewind-ci/fuzz/lwip/lwip.c)
objects=()
for source in "${kit[@]}" "${target[@]}"; do
    case "$source" in
    # For a system with threads, or with a library lwIP does not bring.
    */snmp_netconn.c | */snmp_threadsync.c | */snmpv3_mbedtls.c) continue ;;
    esac
    object="$work/$(tr / _ <<<"${source#"$work/"}").o"
    objects+=("$object")
    flags=("${common[@]}")
    [[ " ${kit[*]} " == *" $source "* ]] ||
        flags+=("${counted[@]}" -fsanitize=array-bounds -fsanitize-trap=array-bounds)
    printf '%s\0' "${flags[@]}" -c "$source" -o "$object" >"$object.flags"
done
# One compiler for each file, as many at a time as there are processors.
printf '%s\0' "${objects[@]}" | xargs -0 -P "$(nproc)" -I{} bash -c 'xargs -0 "$0" <"$1.flags"' "$compiler" {}
link "$output" "${objects[@]}"
