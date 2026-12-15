# Third-party code

Code ported from other projects is listed here, with its license notice kept beside the code.

## Freefall

- Project: https://github.com/walidboulanouar/freefall
- License: MIT, Copyright (c) 2026 Freefall contributors
- Source file: `src/freefall/decide/local.py`

| Ported | Where it lives here | Changes |
|---|---|---|
| The set of invisible characters removed before matching, and the table of Cyrillic and Greek letters mapped to their Latin lookalikes | `crates/reflex-gate/src/normalize.rs` | Rewritten in Rust and extended: tag characters, the variation selectors supplement, uppercase forms, more Greek, Cyrillic and Latin lookalikes |
| Parts of the risky-word lists (`RISKY`, `_RISKY_WORDS`) and the back-out names (`BACKS_OUT`) | `crates/reflex-gate/src/words.rs` | Regrouped by concept and language, extended to six languages |

The full MIT notice is in a comment at the top of each of those two files.

## Dependencies

Rust crate dependencies are listed in `Cargo.lock` and carry their own licenses.

The speech benchmark in `crates/reflex-voice` uses, without including them in this repository: FluidAudio (Apache-2.0), Core ML conversions of NVIDIA Parakeet models (NVIDIA Open Model License and CC BY 4.0), and Moonshine (MIT). No model weights are in this repository. See `crates/reflex-voice` for the survey and the license flags that need a human check.
