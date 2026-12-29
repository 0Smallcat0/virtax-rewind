#!/bin/bash
# Records the takes of the film that need a machine: film/takes/*.py. FILTER
# names some of them. The vmm is built optimized, as for the rate proof.
set -euo pipefail
export CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_TARGET_DIR=target/rate
out="$RUNNER_TEMP/results"
source rewind-ci/module.sh
since=$(date '+%Y-%m-%d %H:%M:%S')
sudo apt-get install -y -q socat >/dev/null
source rewind-ci/guest.sh
# A second root disk, with the film's own first process, and a file to lose.
gcc -Wall -Werror -static -O2 -o "$tree/init" film/shell.c -lutil
mkfs.ext4 -q -F -d "$tree" "$guest/shell.ext4" 64M
notes=$(mktemp -d)
echo "written before the point" >"$notes/notes.txt"
mkfs.ext4 -q -F -E lazy_itable_init=0,lazy_journal_init=0 -d "$notes" "$guest/notes.ext4" 64M
ours
rig=$(vmm_tests)
at=vm::rewind::linux_tests::film
# The programs the takes run: one test of the rig each, as root.
program() {
    cat >"$guest/${2:-$1}" <<END
#!/bin/bash
exec sudo env VIRTAX_TRY_CPUS=1 VIRTAX_TRY_KERNEL="$guest/vmlinuz" \\
    VIRTAX_TRY_ROOT="$VIRTAX_TRY_ROOT" VIRTAX_TRY_WORK="$VIRTAX_TRY_WORK" \\
    VIRTAX_TRY_OUT="$guest" VIRTAX_FILM_SOCKET="$VIRTAX_FILM_SOCKET" \\
    VIRTAX_FILM_SIDE="${2:-}" "$rig" --ignored --nocapture --exact $at::$1
END
    chmod +x "$guest/${2:-$1}"
}
export VIRTAX_TRY_OUT="$guest"
grep '^model name' -m1 /proc/cpuinfo
rustup component add rustfmt >/dev/null 2>&1 || true
cargo fmt -- --check >"$out/fmt.txt" 2>&1 || true
failed=
for take in film/takes/*.py; do
    name=$(basename "$take" .py)
    [[ -z "${FILTER:-}" || " $FILTER " == *" $name "* ]] || continue
    if [[ "$name" == counter-* ]]; then
        export VIRTAX_TRY_ROOT="$guest/root.ext4" VIRTAX_TRY_WORK="$guest/work.ext4"
    else
        export VIRTAX_TRY_ROOT="$guest/shell.ext4" VIRTAX_TRY_WORK="$guest/notes.ext4"
    fi
    export VIRTAX_FILM_SOCKET="$RUNNER_TEMP/$name.sock"
    program shell
    program counter rewind
    program counter start
    python3 film/record.py "$take" "$out/$name" || failed="$failed $name"
done
quiet_kernel "$since"
[[ -z "$failed" ]] || { echo "FAILED$failed"; exit 1; }
