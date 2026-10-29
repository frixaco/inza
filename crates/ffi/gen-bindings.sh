#!/bin/sh
# Generates the Swift and Kotlin bindings of inza-ffi into bindings/ with
# uniffi-bindgen in library mode. The output is generated: it is ignored by
# git; run this script after changing the FFI.
#
#   crates/ffi/gen-bindings.sh            # host debug build
#   CARGO_TARGET_DIR=... crates/ffi/gen-bindings.sh
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$root/target}"

cd "$root"
cargo build -p inza-ffi --lib
case "$(uname -s)" in
  Darwin) lib="$target/debug/libinza_ffi.dylib" ;;
  *) lib="$target/debug/libinza_ffi.so" ;;
esac

rm -rf "$here/bindings"
for lang in swift kotlin; do
  cargo run -q -p inza-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library "$lib" --language "$lang" --out-dir "$here/bindings/$lang"
done
echo "bindings written to $here/bindings"
