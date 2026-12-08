# Apple packaging

`ScissorsCore` is a Swift package wrapping the Rust core through the UniFFI
bridge crate `scissors-ffi`. The iOS app depends on it.

## Build (on a Mac with Xcode and rustup)

    scripts/build-apple.sh
    cd apple/ScissorsCore && swift test
    xcodebuild test -scheme ScissorsCore -destination 'platform=iOS Simulator,name=iPhone 16'

The Xcode scheme may be named `ScissorsCore-Package` instead of `ScissorsCore`; check with `xcodebuild -list` in `apple/ScissorsCore`.

Simulator names depend on the iOS runtimes you have installed. If `iPhone 16`
isn't found, list them with `xcrun simctl list devices available` and use
`-destination 'platform=iOS Simulator,id=<UDID>'`.

### Troubleshooting

- **`can't find crate for core` / "the `aarch64-apple-ios` target may not be
  installed", even though `rustup target add` says it is:** the `cargo` and
  `rustc` on your PATH aren't rustup's (usually Homebrew's `rust`, which can't
  see rustup targets). Check with `which -a cargo rustc` and
  `rustc --print sysroot`; the sysroot must be under `~/.rustup/toolchains/`.
  Put `export PATH="$HOME/.cargo/bin:$PATH"` in `~/.zshrc` **after** the
  `eval "$(brew shellenv)"` line. Keep Homebrew's `rust` installed if other
  formulas (e.g. `node`) depend on it; the PATH order is what matters.
- **`swift test` fails with `cannot find 'uniffi_scissors_ffi_…' in scope` or
  `extra argument … in call`:** the XCFramework is older than the generated
  Swift (for example after pulling Rust changes). Rerun
  `scripts/build-apple.sh`, then `rm -rf apple/ScissorsCore/.build` and test
  again. Always rebuild the Rust side after pulling changes to `core/` or `ffi/`.

The script builds static libraries for `aarch64-apple-ios`, the simulator
(`x86_64-apple-ios` + `aarch64-apple-ios-sim`, joined with `lipo`) and macOS
(`x86_64-apple-darwin` + `aarch64-apple-darwin`, joined with `lipo`), and
writes `apple/ScissorsCore/ScissorsFFI.xcframework` (git-ignored). It also
regenerates `Sources/ScissorsCore/scissors_ffi.swift` from the host's library.

## Generated bindings

`scissors_ffi.swift` is committed. It is platform-independent, so the Linux test
script (`ffi/tests/run_python.sh`) regenerates it (via
`ffi/tests/check_swift_bindings.sh`) and fails if it differs from the committed copy.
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
  it; in plan 2a a panic is catchable only by a general `catch` after the
  `FfiError` cases (treat it as a bug). The generated file is not
  post-processed. Plan 2b will wrap calls in a Swift helper that maps any
  non-`FfiError` error to an app-level "internal" error.

`ScissorsSession.open` can fail with `FfiError.Store` when the snapshot
store cannot be written: `open` writes the snapshot after replaying the log
and recovering interrupted tasks. It fails with `FfiError.SnapshotMissing`
when there is no snapshot but the log holds entries: never start a fresh
session over that log.

A mutating call that made its change but could not write the snapshot
throws `FfiError.NotSaved`: the change stands (do not repeat the call);
`save()` retries the write. `FfiError.Store` means nothing was recorded.

Open one session per store pair for the app's lifetime; app extensions
and widgets must not open the app's stores.

Store callbacks (`LogStoreCallback`, `SnapshotStoreCallback`) run while the
session holds its lock: they must not call back into the session. Each
`appendDurable` must be atomic (whole or absent after a crash) and fsynced
before it returns; `discardLast` removes a torn last entry when `open`
finds one.
