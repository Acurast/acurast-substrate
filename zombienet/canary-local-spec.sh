#!/usr/bin/env bash
# Builds a raw chain spec for a local network running the Canary (acurast-kusama) runtime:
# the genesis of `acurast-local` (dev accounts, Alice as sudo, Alice/Bob collators) with the
# Canary runtime code. Writes zombienet/canary-local-raw.json.
#
# Run from the repo root after `cargo build --release`.
set -euo pipefail

NODE=./target/release/acurast-node
WASM=./target/release/wbuild/acurast-kusama-runtime/acurast_kusama_runtime.compact.compressed.wasm
OUT=zombienet/canary-local-raw.json
PLAIN=$(mktemp -t canary-local-plain).json

"$NODE" build-spec --chain acurast-local 2>/dev/null | python3 -c '
import json, sys
spec = json.load(sys.stdin)
spec["name"] = "Acurast Local Canary"
# The id must contain "local" for the node to pick the testnet setup.
spec["id"] = "acurast-local-canary"
spec["genesis"]["runtimeGenesis"]["code"] = "0x" + open(sys.argv[1], "rb").read().hex()
json.dump(spec, open(sys.argv[2], "w"))
' "$WASM" "$PLAIN"

"$NODE" build-spec --chain "$PLAIN" --raw 2>/dev/null > "$OUT"
rm -f "$PLAIN"
echo "Wrote $OUT"
