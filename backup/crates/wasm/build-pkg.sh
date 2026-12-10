#!/bin/sh
# Builds crates/wasm/pkg (wasm-bindgen --target web) for the web app worker.
#
# sqlite-wasm-rs compiles SQLite to wasm objects and archives them with the
# target `ar`. Apple's /usr/bin/ar cannot index wasm objects and silently
# writes an empty archive, so linking fails with undefined `sqlite3_*`
# symbols. Point AR_wasm32_unknown_unknown at an LLVM ar (default: the one in
# the Android NDK, else llvm-ar on PATH).
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
target_dir=${CARGO_TARGET_DIR:-$root/target}

if [ -z "${AR_wasm32_unknown_unknown:-}" ]; then
  ndk_ar=$(ls "$HOME"/Library/Android/sdk/ndk/*/toolchains/llvm/prebuilt/*/bin/llvm-ar 2>/dev/null | tail -n 1 || true)
  if [ -n "$ndk_ar" ]; then
    AR_wasm32_unknown_unknown=$ndk_ar
  elif command -v llvm-ar >/dev/null 2>&1; then
    AR_wasm32_unknown_unknown=$(command -v llvm-ar)
  else
    echo "need llvm-ar (set AR_wasm32_unknown_unknown)" >&2
    exit 1
  fi
fi
export AR_wasm32_unknown_unknown

cargo build -p inza-wasm --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir "$root/crates/wasm/pkg" \
  "$target_dir/wasm32-unknown-unknown/release/inza_wasm.wasm"
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz -o "$root/crates/wasm/pkg/inza_wasm_bg.wasm" "$root/crates/wasm/pkg/inza_wasm_bg.wasm"
fi
ls -l "$root/crates/wasm/pkg/inza_wasm_bg.wasm"
