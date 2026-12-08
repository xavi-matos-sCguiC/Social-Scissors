# Apple packaging

`ScissorsCore` is a Swift package wrapping the Rust core through the UniFFI
bridge crate `scissors-ffi`. The iOS app depends on it.

## Build (on a Mac with Xcode and rustup)

    scripts/build-apple.sh
    cd apple/ScissorsCore && swift test
    xcodebuild test -scheme ScissorsCore -destination 'platform=iOS Simulator,name=iPhone 16'

The script builds static libraries for `aarch64-apple-ios`, the simulator
(`x86_64-apple-ios` + `aarch64-apple-ios-sim`, joined with `lipo`) and macOS
(`x86_64-apple-darwin` + `aarch64-apple-darwin`, joined with `lipo`), and
writes `apple/ScissorsCore/ScissorsFFI.xcframework` (git-ignored). It also
regenerates `Sources/ScissorsCore/scissors_ffi.swift` from the host's library.

## Generated bindings

`scissors_ffi.swift` is committed. It is platform-independent, so Linux CI
regenerates it (`ffi/tests/check_swift_bindings.sh`, run by
`ffi/tests/run_python.sh`) and fails if it differs from the committed copy.
After changing the Rust API, regenerate it with `scripts/build-apple.sh` or
copy `target/swift/scissors_ffi.swift` from that check.

## Platform floor

`Package.swift` says `.iOS(.v18), .macOS(.v15)`. The iOS floor is
provisional: lowering it is a one-line change in `Package.swift` (and
`IPHONEOS_DEPLOYMENT_TARGET` in `scripts/build-apple.sh`).

## Errors

Calls that can fail are `throws`. Callers handle two kinds of error:

- `FfiError`: the expected failures (`.UnknownCard`, `.TooNew`, `.Store`, ...; UniFFI keeps the Rust variant names).
- A Rust panic, which UniFFI surfaces as `UniffiInternalError.rustPanic`.
  That type is `fileprivate` in the generated file, so callers cannot name
  it; use a general `catch` after the `FfiError` cases and treat it as a bug.

`ScissorsSession.open` can fail with `FfiError.Store` when the snapshot
store cannot be written: `open` writes the snapshot after replaying the log
and recovering interrupted tasks.

Store callbacks (`LogStoreCallback`, `SnapshotStoreCallback`) run while the
session holds its lock: they must not call back into the session.
