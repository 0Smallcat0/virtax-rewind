#!/bin/bash
# The tests of the TypeScript and the Python SDK, whole, each against the same
# fake of the control API. The codec the TypeScript SDK keeps in the tree is
# made anew into the results, and its own test compares the two.
set -euo pipefail
source rewind-ci/tools.sh
export OUT="$RUNNER_TEMP/results"
uv_version=$(pinned uv_version)
uv_arch=$(pinned uv_arch)
fetch "https://github.com/astral-sh/uv/releases/download/$uv_version/uv-$uv_arch.tar.gz" "$tools/uv.tar.gz" "$(pinned uv_sha256)"
tar -xzf "$tools/uv.tar.gz" -C "$tools"
export PATH="$tools/uv-$uv_arch:$PATH"
(cd sdk/typescript && bun install --frozen-lockfile)
rc=0
# Shells of their own, so that each stops at its first failure and the other
# still runs.
bash -euo pipefail >"$OUT/typescript.log" 2>&1 <<'TS' || rc=$?
cd sdk/typescript
cp src/internal/protocol.ts "$OUT/kept.ts"
bun tools/codec.ts
cp src/internal/protocol.ts "$OUT/protocol.ts"
mv "$OUT/kept.ts" src/internal/protocol.ts
bun run check </dev/null
bun test </dev/null
TS
tail -n 60 "$OUT/typescript.log"
bash -euo pipefail >"$OUT/python.log" 2>&1 <<'PY' || rc=$?
cd sdk/python
./generate </dev/null
uv run --frozen pytest -q </dev/null
PY
tail -n 60 "$OUT/python.log"
exit "$rc"
