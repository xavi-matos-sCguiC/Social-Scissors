#!/usr/bin/env bash
# Regenerates the Swift bindings from the Linux/macOS cdylib into
# target/swift, checks the public API names the iOS app relies on, and
# fails if the committed copy under apple/ has drifted. The generated Swift
# does not depend on the platform, so this holds for the Mac build too.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

case "$(uname -s)" in
    Darwin) lib="libscissors_ffi.dylib" ;;
    *) lib="libscissors_ffi.so" ;;
esac

target="${CARGO_TARGET_DIR:-target}"
case "$target" in
    /*) ;;
    *) target="$root/$target" ;;
esac

cargo build -p scissors-ffi --lib
out="$target/swift"
rm -rf "$out"
mkdir -p "$out"
cargo run -q -p scissors-ffi --bin uniffi-bindgen -- \
    generate --library "$target/debug/$lib" --language swift --no-format --out-dir "$out"

generated="$out/scissors_ffi.swift"
for name in \
    "func nextBatch(now: Int64)" \
    "func decide(handle: String, action: ActionInput, now: Int64)" \
    "func reconcileContacts(account: AccountInput, contacts: [ContactInput], scope: ReadScopeView, now: Int64)" \
    "func startProcessing()" \
    "protocol LogStoreCallback" \
    "protocol SnapshotStoreCallback"; do
    if ! grep -qF -- "$name" "$generated"; then
        echo "generated Swift is missing: $name" >&2
        exit 1
    fi
done
# The XCFramework headers directory needs these two files.
for f in scissors_ffiFFI.h scissors_ffiFFI.modulemap; do
    [[ -f "$out/$f" ]] || { echo "bindgen did not produce $f" >&2; exit 1; }
done

committed="apple/ScissorsCore/Sources/ScissorsCore/scissors_ffi.swift"
if ! diff -u "$committed" "$generated"; then
    echo "$committed is stale: copy $generated over it and commit." >&2
    exit 1
fi
echo "Swift bindings OK"
