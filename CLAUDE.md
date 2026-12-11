# Social-Scissors

Author: Xaví

An app that helps people shrink their address book and social-network footprint with simple swipe workflows: cut stale, false and duplicate connections, investigate likely bots, merge duplicates. Targets iOS (first), macOS, Android, Windows, Linux and web. All graph data stays on the user's devices; sync goes through the user's own cloud storage.

## Read first

- `Documentation/Social-Scissors-Design.md`: the approved design. It is the binding authority; plans argue from it.
- `Documentation/Plans/`: implementation plans (plan 1: core domain; plan 2a: persistence, reconciliation, Swift bridge) and their follow-ups docs. `plan-2a-follow-ups.md` lists what comes next.
- `apple/README.md`: building the XCFramework and the Swift package, plus troubleshooting.

## Layout

- `core/`: `scissors-core`, the pure Rust domain (graph, signals, deck, decision log, tasks/queue, integrity, session, persistence).
- `ffi/`: `scissors-ffi`, the UniFFI 0.33 bridge (`ScissorsSession`, callback log/snapshot stores, contacts input, deck, queue). Python smoke tests in `ffi/tests/python/`.
- `apple/ScissorsCore/`: Swift package (XCFramework binary target plus the committed generated `scissors_ffi.swift`).
- `scripts/build-apple.sh`: builds the XCFramework on a Mac (device, simulator and macOS slices; the dev Mac is Intel x86_64).
- `Documentation/`: design doc, plans, platform access matrix, swipe mockup.

## Build and test

```bash
cargo test --workspace
bash ffi/tests/run_python.sh          # Python bindings tests + Swift-bindings drift check
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
scripts/build-apple.sh                # macOS only; rerun after any change to core/ or ffi/
cd apple/ScissorsCore && rm -rf .build && swift test
```

Use rustup's toolchain (`~/.cargo/bin` before Homebrew on PATH). See `apple/README.md` → Troubleshooting.

## Rules this codebase keeps

- The core does no I/O and owns no clock or entropy: time comes in as arguments, entropy as bytes from the app.
- A decision is durable in the log before it is acknowledged or applied (§11.1). Older apps skip log entries they don't understand (§11.3). Restart recovery runs first on launch (§11.4).
- Every contact delete or combine is preceded by a backup that must succeed first; nothing deletes without it.
- Persisted formats are stable contracts: `CardRef`, verification keys, record ids `contacts:<CNContact.identifier>`, `version_hash`, and the stable lowercase strings sent over FFI (network keys, task states, hold reasons). Golden tests guard them; never rename them.
- User-facing wording lives in the core (`labels.rs`, `wording.rs`, `guards.rs`); Swift shows what it is given. Copy that refers to backups calls them "backups" and describes them as a standing safety net.
- Release builds keep `panic = "unwind"` (UniFFI relies on it).
- Regenerate `apple/ScissorsCore/Sources/ScissorsCore/scissors_ffi.swift` whenever the FFI API changes (the drift check fails otherwise).
- Test-first: write the failing test, see it fail, then implement. Every commit compiles and passes the workspace.
- The repo uses SHA-256 git objects (GitHub public preview).

## How work is planned

Design → written plan in `Documentation/Plans/` → task-by-task implementation → tests written for each change and run on Xaví's machine, and on Claude's where possible → merge. Nothing reaches main without those tests. Claude reviews code only when Xaví asks. Decisions made along the way are recorded as rulings with what they cost if wrong, and anything deferred goes into the plan's follow-ups doc.

Commits and sprint notes follow `Documentation/Procedures/`. This repository is public, so it uses the public versions (`commit-messages-public.md`, `sprints-public.md`); if it is made private, swap in the private versions first.

## Next

Plan 2b: the SwiftUI iOS app. Before the app writes real data, do the five blocking core tasks at the top of `Documentation/Plans/plan-2a-follow-ups.md`; the first is making node ids never reused.

## Working with Xaví

- Address the owner as Xaví, and list Xaví as the author on documents.
- He has 10+ years of Swift/iOS experience and is learning Rust: be precise and skip the basics on the Swift side.
- Xaví runs time-consuming tasks himself (test suites, clippy, `build-apple.sh`, `swift test`, long builds), and also the steps he's still learning (Rust code, testing). Give him each command with what to expect and what to paste back, and explain instead of doing it. This is the default now, and it always applies once the 5-hour usage limit is past 50%. Quick reads and searches are fine to run. Work on device when able (local, no cloud sessions or subagents).
- When he gives a new rule, apply it to this project only unless he says otherwise, and end the reply with a paste-ready message he can copy into his other projects.
