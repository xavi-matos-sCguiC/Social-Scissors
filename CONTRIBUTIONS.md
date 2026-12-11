# Contributions

This file records who and what went into Social-Scissors. The credits,
license notices and trademark notes below are kept for legal reasons only.

## Copyright

Social-Scissors, its design documents and its code are
Copyright © 2026 Xavier Matos (Xaví). All rights reserved.

No open source license has been granted. The `LICENSE` file states the
copyright and grants no license, so no one may copy, change or redistribute
this work without written permission.

## Authors

- **Xavier Matos (Xaví):** design, product direction, code and documentation.

## Frameworks, libraries and tools

Direct dependencies, as named in `core/Cargo.toml` and `ffi/Cargo.toml`:

| Project | Used for | License |
|---|---|---|
| UniFFI 0.33 (Mozilla) | Rust to Swift bridge and the generated `scissors_ffi.swift` | MPL-2.0 |
| serde, serde_json | Serialization of snapshots and the decision log | MIT OR Apache-2.0 |
| thiserror | Error types | MIT OR Apache-2.0 |
| rand, rand_chacha | Seeded randomness from app-supplied entropy | MIT OR Apache-2.0 |
| sha2 (RustCrypto) | Record version hashes | MIT OR Apache-2.0 |
| strsim | Name similarity | MIT |
| proptest | Property tests (tests only, not shipped) | MIT OR Apache-2.0 |

Tools and platforms used to build and test, not shipped as part of the app:

| Project | Used for | License |
|---|---|---|
| Rust toolchain and Cargo (via rustup) | Building the core and FFI | MIT OR Apache-2.0 |
| Swift, Swift Package Manager, Xcode and Apple SDKs | The `ScissorsCore` Swift package and the Apple builds | Apple's license terms; Swift is Apache-2.0 with Runtime Library Exception |
| Python 3 | FFI smoke tests in `ffi/tests/python/` | PSF License |
| Inter and Inter Tight fonts (via Google Fonts) | The swipe mockup in `Documentation/` only | SIL Open Font License 1.1 |

## Third-party licenses

Every third-party crate in `Cargo.lock` (118 crates in 127 versions, read on 2026-12-11),
grouped by the license each declares. Some are build-time or
platform-specific and never reach a shipped binary.

- **MIT OR Apache-2.0 (any spelling, 82 crates):** anstyle, anyhow, askama,
  askama_derive, askama_macros, askama_parser, async-trait, autocfg,
  basic-toml, bit-set, bit-vec, bitflags, block-buffer, borsh, camino,
  cargo-platform, cfg-if, chacha20, clap, clap_builder, clap_derive,
  clap_lex, core_detect, cpufeatures, crypto-common, digest, equivalent,
  errno, fastrand, fnv, fs-err, getrandom, glob, hashbrown, heck, indexmap,
  itoa, libc, log, minimal-lexical, num-traits, once_cell, percent-encoding,
  plain, ppv-lite86, proc-macro-crate, proc-macro2, proptest, quick-error,
  quote, rand, rand_chacha, rand_core, rand_xorshift, regex-syntax,
  rustc-hash, rusty-fork, semver, serde, serde_core, serde_derive,
  serde_json, serde_spanned, sha2, siphasher, static_assertions, syn,
  tempfile, thiserror, thiserror-impl, toml, toml_datetime, toml_edit,
  toml_parser, toml_writer, typenum, unarray, unicode-width, version_check,
  wait-timeout, windows-link, windows-sys.
- **MIT (14 crates):** bytes, cargo_metadata, cfg_aliases, generic-array,
  goblin, nom, scroll, scroll_derive, smawk, strsim, textwrap, weedle2,
  winnow, zmij.
- **MPL-2.0 (9 crates):** uniffi, uniffi_bindgen, uniffi_core,
  uniffi_internal_macros, uniffi_macros, uniffi_meta, uniffi_parse_rs,
  uniffi_pipeline, uniffi_udl.
- **Apache-2.0 (2 crates):** borsh-derive, codespan-reporting.
- **Apache-2.0 WITH LLVM-exception (1 crate):** target-lexicon.
- **Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT (3 crates):**
  linux-raw-sys, rustix, wasi.
- **Unlicense OR MIT (3 crates):** memchr, termcolor, winapi-util.
- **BSD-2-Clause OR Apache-2.0 OR MIT (2 crates):** zerocopy,
  zerocopy-derive.
- **MIT OR Apache-2.0 OR LGPL-2.1-or-later (1 crate):** r-efi.
- **(MIT OR Apache-2.0) AND Unicode-3.0 (1 crate):** unicode-ident.

Where a crate offers a choice, Social-Scissors takes it under MIT or
Apache-2.0. MIT, Apache-2.0, BSD and Unicode-3.0 require their copyright
and license texts to ship with any binary that contains the code.

## Copyleft

- **MPL-2.0 (UniFFI):** weak, file-level copyleft. Changes to UniFFI's own
  source files must be shared under MPL-2.0. Social-Scissors' own files stay
  under its own terms. `apple/ScissorsCore/Sources/ScissorsCore/scissors_ffi.swift`
  is generated from UniFFI's templates.
- **LGPL-2.1-or-later (r-efi):** offered only as one choice beside MIT and
  Apache-2.0; not taken.
- No GPL or AGPL code is used.

## Trademarks

Social-Scissors and sCguiC are names used by Xavier Matos.

Apple, iOS, macOS, iCloud, Swift and Xcode; Android and Google; Windows;
LinkedIn; Facebook, Instagram and WhatsApp; TikTok; Discord; Telegram;
Reddit; Snapchat; Signal; Bluesky; Mastodon; Rust and Cargo are trademarks
of their respective owners. They are named only to describe the platforms
and networks Social-Scissors works with or is built with, and their use
implies no endorsement.

## AI assistance

Much of the code and documentation from 2026-11-28 to 2026-12-08 was written
with the help of Claude, an AI model made by Anthropic, working for
Xavier Matos.
