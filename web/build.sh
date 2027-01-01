#!/bin/sh
# Builds the engine for the browser. Afterwards web/dist/ contains everything a
# website needs. Arguments, such as --locked, are passed on to cargo.
set -eu
web=$(cd "$(dirname "$0")" && pwd)

# Debug information would make the module many times larger.
export CARGO_PROFILE_RELEASE_DEBUG=0
cargo build --manifest-path "$web/../Cargo.toml" --package limitless-wasm \
    --release --target wasm32-unknown-unknown "$@"

mkdir -p "$web/dist"
cp "${CARGO_TARGET_DIR:-$web/../target}/wasm32-unknown-unknown/release/limitless_wasm.wasm" \
    "$web/dist/limitless.wasm"
cp "$web/limitless.js" "$web/adapter.js" "$web/worker.js" "$web/dist/"
ls -l "$web/dist"
