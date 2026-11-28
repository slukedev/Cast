#!/bin/zsh
# Builds the Rust core, generates the Swift bindings, and packs CastCore.xcframework.
# Output: build/CastCore.xcframework and CastKit/Sources/CastCore/Generated/cast_ffi.swift
set -euo pipefail
ROOT=${0:A:h:h}
source "$ROOT/scripts/env.sh"

PROFILE=${PROFILE:-release}
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
OUT="$ROOT/build"
STAGE="$CARGO_TARGET_DIR/stage"
GEN="$ROOT/CastKit/Sources/CastCore/Generated"

mkdir -p "$SSD"

cd "$ROOT/core"
for t in $TARGETS; do
  rustup target list --installed | grep -qx "$t" || rustup target add "$t"
done
for t in $TARGETS; do
  cargo build --locked -p cast-ffi --profile "$PROFILE" --target "$t"
done

rm -rf "$STAGE"
mkdir -p "$STAGE/headers" "$OUT" "$GEN"
lipo -create -output "$STAGE/libcast_ffi.a" \
  "$CARGO_TARGET_DIR/aarch64-apple-darwin/$PROFILE/libcast_ffi.a" \
  "$CARGO_TARGET_DIR/x86_64-apple-darwin/$PROFILE/libcast_ffi.a"

cargo run --locked -q -p cast-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "$CARGO_TARGET_DIR/aarch64-apple-darwin/$PROFILE/libcast_ffi.a" \
  --language swift --out-dir "$STAGE/swift"

cmp -s "$STAGE/swift/cast_ffi.swift" "$GEN/cast_ffi.swift" || cp "$STAGE/swift/cast_ffi.swift" "$GEN/cast_ffi.swift"
cp "$STAGE/swift/cast_ffiFFI.h" "$STAGE/headers/"
cp "$STAGE/swift/cast_ffiFFI.modulemap" "$STAGE/headers/module.modulemap"

xcodebuild -create-xcframework -library "$STAGE/libcast_ffi.a" -headers "$STAGE/headers" \
  -output "$STAGE/CastCore.xcframework"
rm -rf "$OUT/CastCore.xcframework"
mv "$STAGE/CastCore.xcframework" "$OUT/CastCore.xcframework"
echo "built $OUT/CastCore.xcframework"
