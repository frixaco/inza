#!/bin/sh
# Builds the Rust core (crates/ffi, inza-ffi) for iOS and writes:
#
#   apps/ios/Generated/InzaFFI.xcframework   static lib + C header + modulemap,
#                                            slices aarch64-apple-ios and
#                                            aarch64-apple-ios-sim
#   apps/ios/Generated/Swift/inza_ffi.swift  the UniFFI Swift bindings
#
# Everything under Generated/ is build output (git-ignored). Run this once
# before the first Xcode build; the "Build Rust core" phase of the app target
# runs it again on every build (a no-op when nothing changed).
#
#   apps/ios/scripts/build-core.sh
#
# Environment:
#   CARGO_TARGET_DIR    default: <repo>/.targets/ios
#   CARGO_BUILD_JOBS    default: 4
#   INZA_CORE_PROFILE   dev (default; release for an Xcode Release build)
#                       or release
#   INZA_CORE_TARGETS   default: "aarch64-apple-ios-sim aarch64-apple-ios"
#
# The Rust toolchain (rustup's default, or RUSTUP_TOOLCHAIN) needs both
# targets: rustup target add aarch64-apple-ios-sim aarch64-apple-ios
set -eu

# Inside an Xcode build phase the environment targets the iOS SDK (SDKROOT,
# CPATH, deployment targets, ...), which breaks the C builds of -sys crates
# and changes cargo's fingerprints. Start again with a clean environment.
if [ -n "${XCODE_VERSION_ACTUAL:-}" ] && [ -z "${INZA_CORE_CLEAN_ENV:-}" ]; then
  # The app that ships has an optimized core: the dev profile builds the
  # workspace crates without optimization, and a card tree with deep HTML
  # or long math then takes seconds.
  if [ "${CONFIGURATION:-}" = Release ]; then INZA_CORE_PROFILE=${INZA_CORE_PROFILE:-release}; fi
  exec env -i INZA_CORE_CLEAN_ENV=1 HOME="$HOME" USER="${USER:-}" TMPDIR="${TMPDIR:-/tmp}" \
    PATH="/usr/bin:/bin:/usr/sbin:/sbin" \
    ${RUSTUP_TOOLCHAIN:+RUSTUP_TOOLCHAIN="$RUSTUP_TOOLCHAIN"} \
    ${RUSTUP_HOME:+RUSTUP_HOME="$RUSTUP_HOME"} \
    ${CARGO_HOME:+CARGO_HOME="$CARGO_HOME"} \
    ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} \
    ${INZA_CORE_PROFILE:+INZA_CORE_PROFILE="$INZA_CORE_PROFILE"} \
    ${INZA_CORE_TARGETS:+INZA_CORE_TARGETS="$INZA_CORE_TARGETS"} \
    /bin/sh "$0" "$@"
fi

here="$(cd "$(dirname "$0")" && pwd)"
ios="$(cd "$here/.." && pwd)"
root="$(cd "$ios/../.." && pwd)"
out="$ios/Generated"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/.targets/ios}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
profile="${INZA_CORE_PROFILE:-dev}"
targets="${INZA_CORE_TARGETS:-aarch64-apple-ios-sim aarch64-apple-ios}"
case "$profile" in
  dev) dir=debug ;;
  *) dir="$profile" ;;
esac

# The app's deployment target (project.yml), for rustc and the C builds.
export IPHONEOS_DEPLOYMENT_TARGET=18.0

cd "$root"
libs=""
for t in $targets; do
  cargo build -q -p inza-ffi --lib --target "$t" --profile "$profile"
  libs="$libs $CARGO_TARGET_DIR/$t/$dir/libinza_ffi.a"
done

first="$(echo $libs | cut -d' ' -f1)"
stamp="$out/.stamp"
newest=0
for l in $libs; do
  m=$(stat -f %m "$l")
  [ "$m" -gt "$newest" ] && newest=$m
done
if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$newest $targets" ] \
  && [ -d "$out/InzaFFI.xcframework" ] && [ -f "$out/Swift/inza_ffi.swift" ]; then
  exit 0
fi

# Swift bindings, from the metadata in the static library.
cargo build -q -p inza-ffi --features bindgen --bin uniffi-bindgen
gen="$out/.bindings"
rm -rf "$gen"
"$CARGO_TARGET_DIR/debug/uniffi-bindgen" generate --library "$first" \
  --language swift --out-dir "$gen" --no-format

# One headers folder per framework: the C header and a module map named
# module.modulemap, so `import inza_ffiFFI` resolves.
headers="$gen/headers"
mkdir -p "$headers"
cp "$gen/inza_ffiFFI.h" "$headers/"
cp "$gen/inza_ffiFFI.modulemap" "$headers/module.modulemap"

rm -rf "$out/InzaFFI.xcframework" "$out/Swift"
mkdir -p "$out/Swift"
args=""
for l in $libs; do args="$args -library $l -headers $headers"; done
xcrun xcodebuild -create-xcframework $args -output "$out/InzaFFI.xcframework" >/dev/null
cp "$gen/inza_ffi.swift" "$out/Swift/inza_ffi.swift"
rm -rf "$gen"
echo "$newest $targets" > "$stamp"
echo "inza-ffi: $out/InzaFFI.xcframework, $out/Swift/inza_ffi.swift"
