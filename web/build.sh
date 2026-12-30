#!/bin/sh
# Build the browser (WebGPU / wasm32) version of rsko.
# Requires: rustup target add wasm32-unknown-unknown
#           cargo install wasm-bindgen-cli --version 0.2.131
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked --target wasm32-unknown-unknown --bin rsko "$@"
WASM_BINDGEN="${WASM_BINDGEN:-wasm-bindgen}"
if ! command -v "$WASM_BINDGEN" >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/wasm-bindgen" ]; then
  WASM_BINDGEN="$HOME/.cargo/bin/wasm-bindgen"
fi
"$WASM_BINDGEN" --target web --no-typescript --out-dir web --out-name rsko \
  target/wasm32-unknown-unknown/release/rsko.wasm
echo "Built web/rsko.js and web/rsko_bg.wasm"
echo "Serve: python3 web/serve.py 8080"
echo "Open:  http://localhost:8080/?pty=/ws  (real shell)"
echo "       http://localhost:8080/         (built-in demo shell)"
