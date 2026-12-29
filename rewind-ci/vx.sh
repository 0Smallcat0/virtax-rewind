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
