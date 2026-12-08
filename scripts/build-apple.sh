#!/usr/bin/env bash
# Builds the Rust bridge for Apple platforms and packages it for Swift:
#   apple/ScissorsCore/ScissorsFFI.xcframework  (iOS device, iOS simulator, macOS)
#   apple/ScissorsCore/Sources/ScissorsCore/scissors_ffi.swift  (generated bindings)
# Run on a Mac with Xcode and rustup. Slices:
#   iOS device     aarch64-apple-ios
#   iOS simulator  x86_64-apple-ios + aarch64-apple-ios-sim, joined by lipo
#   macOS          x86_64-apple-darwin + aarch64-apple-darwin, joined by lipo
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "build-apple.sh needs macOS (xcodebuild, lipo)." >&2
    exit 1
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

target="${CARGO_TARGET_DIR:-target}"
case "$target" in
    /*) ;;
    *) target="$root/$target" ;;
esac

# Keep in step with platforms in apple/ScissorsCore/Package.swift.
export IPHONEOS_DEPLOYMENT_TARGET="18.0"
export MACOSX_DEPLOYMENT_TARGET="15.0"

pkg="$root/apple/ScissorsCore"
lib="libscissors_ffi.a"
out="$target/apple"
swift_out="$target/swift"

rustup target add \
    aarch64-apple-ios \
    aarch64-apple-ios-sim x86_64-apple-ios \
    aarch64-apple-darwin x86_64-apple-darwin

# Static library only: the cdylib is not needed for these targets.
for triple in \
    aarch64-apple-ios \
    aarch64-apple-ios-sim x86_64-apple-ios \
    aarch64-apple-darwin x86_64-apple-darwin; do
    cargo rustc -p scissors-ffi --lib --release --target "$triple" --crate-type staticlib
done

rm -rf "$out"
mkdir -p "$out/ios-device" "$out/ios-simulator" "$out/macos"
cp "$target/aarch64-apple-ios/release/$lib" "$out/ios-device/$lib"
lipo -create \
    "$target/x86_64-apple-ios/release/$lib" \
    "$target/aarch64-apple-ios-sim/release/$lib" \
    -output "$out/ios-simulator/$lib"
lipo -create \
    "$target/x86_64-apple-darwin/release/$lib" \
    "$target/aarch64-apple-darwin/release/$lib" \
    -output "$out/macos/$lib"

# Bindings come from the host's dynamic library. Library mode only reads the
# UniFFI metadata, so any slice would do; the host's runs without cross tools.
case "$(uname -m)" in
    arm64) host_triple="aarch64-apple-darwin" ;;
    x86_64) host_triple="x86_64-apple-darwin" ;;
    *) echo "unsupported host architecture: $(uname -m)" >&2; exit 1 ;;
esac
cargo build -p scissors-ffi --lib --release --target "$host_triple"
rm -rf "$swift_out"
mkdir -p "$swift_out"
cargo run -p scissors-ffi --bin uniffi-bindgen --release -- \
    generate \
    --library "$target/$host_triple/release/libscissors_ffi.dylib" \
    --language swift --no-format --out-dir "$swift_out"

# Headers directory: the C header plus the modulemap under the name
# xcodebuild and SwiftPM expect.
headers="$out/headers"
mkdir -p "$headers"
cp "$swift_out/scissors_ffiFFI.h" "$headers/"
cp "$swift_out/scissors_ffiFFI.modulemap" "$headers/module.modulemap"

xcframework="$pkg/ScissorsFFI.xcframework"
rm -rf "$xcframework"
xcodebuild -create-xcframework \
    -library "$out/ios-device/$lib" -headers "$headers" \
    -library "$out/ios-simulator/$lib" -headers "$headers" \
    -library "$out/macos/$lib" -headers "$headers" \
    -output "$xcframework"

cp "$swift_out/scissors_ffi.swift" "$pkg/Sources/ScissorsCore/scissors_ffi.swift"
echo "Built $xcframework"
