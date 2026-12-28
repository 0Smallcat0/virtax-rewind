# Sourced: finds what cargo built, and has the host run this tree's module.
# The test executable of one package's test target.
executable() {
    jq -ser --arg name "$1" '[.[] | select(.target.name == $name and .executable != null) | .executable] | if length == 1 then .[0] else error("ambiguous test executable") end'
}
# The module cargo built for the package's tests, from its build script.
module() {
    jq -ser '[.[] | select(.reason == "build-script-executed" and (.package_id | contains("worker/kernel"))) | .out_dir] | last' | sed 's|$|/module/virtax_host.ko|'
}
load() {
    for _ in $(seq 20); do
        ! grep -q '^virtax_host ' /proc/modules || sudo rmmod virtax_host || { sleep 1; continue; }
        break
    done
    sudo insmod "$1"
    echo "loaded $(sha256sum "$1")"
}
ours() {
    local ko
    cargo test --locked -p virtax-host-module --test memory --no-run --message-format=json-render-diagnostics >"$RUNNER_TEMP/shipped.json"
    ko=$(module <"$RUNNER_TEMP/shipped.json")
    sudo systemctl stop 'virtax*'
    load "$ko"
}
# Fails when the kernel complained since $1.
quiet_kernel() {
    sudo journalctl -k --since "$1" --no-pager | grep -iE 'bug:|warn|oops|bad page|call trace|lockdep' | tee "$RUNNER_TEMP/results/kernel.log" || true
    test ! -s "$RUNNER_TEMP/results/kernel.log"
}
# The executable of the vmm's own tests.
vmm_tests() {
    cargo test --locked -p virtax-vmm --lib --no-run --message-format=json-render-diagnostics | executable virtax_vmm
}
