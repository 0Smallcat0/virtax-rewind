# Sourced: vx against the cluster one-server.sh made, and what the proofs on
# real machines share.
ADDR=198.51.100.1
export PATH=$HOME/.local/bin:$PATH VIRTAX_API=$ADDR
VIRTAX_API_KEY=$(cat ~/one/.virtax-state/api-key)
export VIRTAX_API_KEY
# Runs a command as somebody outside: at the other end of the host's card.
outside() { sudo ip netns exec caller sudo -u "$USER" "$@"; }
id() { jq -r .id; }
now_ms() { echo $(($(date +%s%N) / 1000000)); }
# timed WORDS COMMAND...: runs the command and says how long it took.
timed() {
    local words=$1 from
    shift
    from=$(now_ms)
    "$@"
    echo "timed_ms $words $(($(now_ms) - from))"
}
# until_so SECONDS COMMAND...: runs the command until it succeeds.
until_so() {
    local end=$((SECONDS + $1))
    shift
    until "$@"; do
        [ "$SECONDS" -lt "$end" ] || { echo "not so in time: $*"; return 1; }
        sleep 0.2
    done
}
# Every block of every disk the machine has, read past the guest's cache: one
# hash for each 4 MiB, so that a difference says where it is. A proof says how
# to run a command in its machine, as inside.
disks() {
    local all
    all=$(inside 'piece() {
        n=$2
        while [ $n -lt $3 ]; do
            echo "$1 $n $(dd if=/dev/$1 bs=4M skip=$n count=1 iflag=direct 2>/dev/null | sha256sum)"
            n=$((n + 1))
        done
    }
    for d in /sys/block/vd*; do
        d=${d##*/}
        s=$(cat /sys/block/$d/size)
        echo "$d of $s sectors"
        n=$(((s + 8191) / 8192))
        piece $d 0 $((n / 2)) >/dev/shm/lower &
        piece $d $((n / 2)) $n >/dev/shm/upper
        wait
        cat /dev/shm/lower /dev/shm/upper
        rm /dev/shm/lower /dev/shm/upper
    done') || return 1
    # The hash of nothing: a piece that could not be read.
    ! grep -q e3b0c44298fc1c149afb <<<"$all" || { echo "a piece of a disk was not read" >&2; return 1; }
    grep -q ' sectors$' <<<"$all" || { echo "no disk was read" >&2; return 1; }
    echo "$all"
}
# Waits until two readings some time apart are one, and keeps it in POINT_DISKS.
at_rest() {
    local last="" try
    for try in $(seq 12); do
        inside sync
        POINT_DISKS=$(disks) || return 1
        if [ "$POINT_DISKS" = "$last" ]; then
            echo "the disks are at rest: $(wc -l <<<"$POINT_DISKS") lines of hashes, $(sha256sum <<<"$POINT_DISKS")"
            return 0
        fi
        last=$POINT_DISKS
        sleep 12
    done
    echo "the disks never came to rest"
    return 1
}
# Whether every block of the disks is as at_rest found it.
disks_stand() {
    local now
    now=$(disks) || return 1
    [ "$now" != "$POINT_DISKS" ] || return 0
    diff <(echo "$POINT_DISKS") <(echo "$now") | head -n 30 || true
    # The first of them as they are now, to see what was written.
    local d n
    while read -r d n _; do
        inside "dd if=/dev/$d bs=4M skip=$n count=1 2>/dev/null | gzip -1 | base64" | base64 -d >"$RUNNER_TEMP/results/changed-$d-$n.gz" || true
    done < <(diff <(echo "$POINT_DISKS") <(echo "$now") | sed -n 's/^> //p' | grep -v sectors | head -n 3)
    return 1
}
# Fails unless every VMM on the host runs this tree's program.
only_our_vmms() {
    local pid ours
    ours=$(sha256sum <programs/virtax-vmm)
    for pid in $(pgrep -x virtax-vmm); do
        [ "$(sudo cat "/proc/$pid/exe" | sha256sum)" = "$ours" ] || { echo "the VMM $pid is not this tree's"; return 1; }
        echo "the VMM $pid is this tree's"
    done
}
# Everything that says what a node did, for the results.
node_logs() {
    local out=$1
    for unit in virtax-worker virtax-storage virtax-control virtax-ingress; do
        sudo journalctl -u "$unit" --no-pager -o short-precise >"$out/$unit.log" 2>&1 || true
    done
    sudo dmesg >"$out/dmesg.log" 2>&1 || true
}
