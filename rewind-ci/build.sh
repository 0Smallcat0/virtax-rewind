#!/bin/bash
# Builds this tree's programs, host module and guest's init, to stand in for an
# installed release's (ours.sh), into $1. The toolchains are those setup pins.
# LTO=fat builds them as release/build does; without it they are optimized
# but linked faster.
set -euo pipefail
into=$1
mkdir -p "$into"
source rewind-ci/tools.sh

if [ "${LTO:-}" != fat ]; then
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
fi
programs=(virtax-control virtax-worker virtax-vmm virtax-ingress vx)
SECONDS=0
VIRTAX_RELEASE=0.1.25 VIRTAX_COMMIT=$(git rev-parse HEAD) cargo build --release --locked \
    -p virtax-control -p virtax-worker -p virtax-vmm -p virtax-ingress -p virtax-cli
echo "programs built in $SECONDS s"
cargo build --release --locked -p virtax-host-module --message-format=json-render-diagnostics >"$RUNNER_TEMP/module.json"
source rewind-ci/module.sh
install -m 0644 "$(module <"$RUNNER_TEMP/module.json")" "$into/virtax_host.ko"
for program in "${programs[@]}"; do
    install -m 0755 "target/release/$program" "$into/$program"
done
strip --strip-debug "${programs[@]/#/$into/}"
# The guest's init, in the container the release builds it in.
guest/init/try/assets "$into/guest" | tail -n 1 >"$into/library"
echo "init built at $SECONDS s"
uname -r >"$into/kernel"
git rev-parse HEAD >"$into/commit"
(cd "$into" && find guest -type f -print0 | sort -z | xargs -0 sha256sum "${programs[@]}" virtax_host.ko library | tee sums)
