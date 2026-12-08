#!/usr/bin/env bash
# Builds the scissors-ffi cdylib, generates its Python bindings with the
# workspace's uniffi-bindgen (library mode), and runs the Python smoke tests.
# Python exercises the same generated FFI the Swift app uses, at runtime.
# Everything generated lands under the cargo target dir, which git ignores.
set -euo pipefail
# Keep __pycache__ out of the source tree.
export PYTHONDONTWRITEBYTECODE=1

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
out="$target/py"
rm -rf "$out"
mkdir -p "$out"
cargo run -q -p scissors-ffi --bin uniffi-bindgen -- \
    generate --library "$target/debug/$lib" --language python --out-dir "$out"
# The generated module loads the library from its own directory.
cp "$target/debug/$lib" "$out/"

PYTHONPATH="$out" python3 -m unittest discover -s ffi/tests/python -t ffi/tests/python -v

# The Swift bindings come from the same library; check them too.
"$root/ffi/tests/check_swift_bindings.sh"
