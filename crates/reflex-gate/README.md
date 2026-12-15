# reflex-gate

The deterministic safety gate of Reflex (WP4). `WordGate` implements
`reflex_types::SafetyGate`: for every action about to run, it answers Allow or
Confirm (a confirmation with a short countdown). There is no model in the gate,
so text injected on screen cannot steer it. Every piece of text it reads is
untrusted and goes through `normalize` first.

## Normalization

`normalize(&str) -> String` applies, in order:

1. Unicode compatibility folding (NFKC): full-width `ｓｅｎｄ`, math bold
   letters and ligatures become plain letters.
2. Removal of invisible characters: zero-width space, joiner and non-joiner,
   BOM, soft hyphen, word joiner, bidi controls, variation selectors, tag
   characters, Hangul fillers and similar.
3. Combining marks stripped after canonical decomposition: `supprimér` reads
   `supprimer`, `löschen` reads `loschen`.
4. Cyrillic and Greek lookalikes mapped to Latin, case aware (Greek `Η` is `H`,
   `η` is `n`): Cyrillic `ѕеnd` reads `send`, Greek `ρay` reads `pay`.
5. Lowercase, with `ß` folded to `ss`.
6. Every character that is not a letter or digit becomes a space; whitespace
   collapses to one space; ends are trimmed.

The separator rule: the gate also checks a second reading, `normalize_joined`,
in which a run of punctuation with a letter or digit directly on both sides is
deleted (`s-e-n-d`, `s.e.n.d`, `s_e_n_d` read `send`, while `Done. Send` keeps
its space), and a run of three or more single-letter words is joined
(`s e n d` reads `send`). A match in either reading counts, so the rule can
only add confirmations.

Identifiers, call names, argument keys and values, and URLs are also read split
at case changes (`postMessage` holds `post`). Labels are not (`PayPal` does not
read as `pay`). URLs have `%XX` escapes decoded first.

## Rules

| Rule | Reason in `GateDecision::reasons` | Effect |
|---|---|---|
| `target_secure == Some(true)` | `secure-field` | Confirm |
| `target_secure == None` and the action writes text (`Type`, `AxSet`) | `secure-unknown` | Confirm |
| `declared_risk` is a non-empty string, whatever it says | `declared:<label>` (or `declared` if it normalizes to nothing) | Confirm |
| `advisory_score` at or above the threshold (default 0.5), or NaN | `advisory:0.80`, `advisory:nan` | Confirm |
| A built-in risk word or phrase appears in scanned text | `word:<word>` | Confirm |
| A configured extra word appears in scanned text | `extra:<word>` | Confirm |
| `AxPress`, `Click` or `Choose` whose every label is, as a whole, a back-out word | `back-out:<label>` | Allow, unless `secure-field`, `declared` or `extra` fired |
| Nothing fired | none | Allow |

`countdown_ms` is the configured countdown (default 3000) on Confirm and 0 on
Allow. Reasons appear in the order secure-field, declared, secure-unknown,
advisory, word, extra.

### What is scanned

| Source | Scanned |
|---|---|
| `target_label` | yes, for every action |
| Selector `title`, `title_contains` (`AxPress`, `AxFocus`, `AxSet`, `Click`) | yes |
| Selector `identifier` | yes, also split at case changes |
| `Open` URL | yes, after `%XX` decoding |
| `Call` name and argument keys | yes |
| `Call` argument values | yes, except under free-text keys (`text`, `body`, `message`, `msg`, `content`, `comment`, `caption`, `subject`, `title`, `note`, `notes`, `description`, `query`, `search`) |
| `Choose` item | yes |
| `Type` text, `AxSet` value | no: a message may say "send" freely |
| `Press` chord | no: the `delete` key is not a delete action; the button `return` lands on arrives as `target_label` |
| `Launch` / `Quit` app name | no: quitting is not on the specification's list, and macOS apps ask before dropping unsaved work |
| `declared_risk` | not word-scanned: any non-empty value already confirms |

### Back-out buttons

Back-out labels (en `cancel`, `no`, `close`, `dismiss`, `back`, `go back`,
`not now`, `never mind`; fr `annuler`, `non`, `fermer`, `retour`; es
`cancelar`, `cerrar`, `atrás`, `volver`; de `abbrechen`, `nein`, `schließen`,
`zurück`; pt `cancelar`, `não`, `fechar`, `voltar`; it `annulla`, `chiudi`,
`indietro`, and a few more in `src/words.rs`) only count when the whole
normalized label is one of them, so "Cancel subscription" still confirms.

Every label the action carries (selector `title`, `title_contains`, the
`Choose` item and `target_label`) must be a back-out word; identifiers do not
count as labels. So a screen label "Cancel" on a button the routine addresses
as "Delete" still confirms.

When the back-out rule applies, built-in word matches (for example from an
identifier such as `delete-dialog-cancel`) and the advisory score are set
aside. A declared risk, `target_secure == Some(true)` and configured extra
words are not: an untrusted on-screen label must not suppress a risk the
routine or the user declared.

### Word list

`src/words.rs` holds the list as a const table grouped by concept (send,
submit, post, delete, remove, erase, buy, pay, transfer, password,
credentials, sign in, unsubscribe, cancel subscription) and language (English,
French, Spanish, German, Portuguese, Italian), with common inflections spelled
out. Entries are normalized when the gate is built and matched as whole words
or whole phrases: `post` does not match `postpone`, `password` does not match
`Passwordless`, and `payment` and `repay` are listed explicitly.

### Configuration

```rust
use reflex_gate::WordGate;
let gate = WordGate::new()
    .with_extra_words(["archive", "mark as spam"]) // can only add confirmations
    .with_countdown_ms(3000)
    .with_advisory_threshold(0.5); // clamped to 0..=1, NaN ignored
```

There is no allow list and no way to remove a built-in word.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-gate cargo test -p reflex-gate
CARGO_TARGET_DIR=target/reflex-gate cargo clippy -p reflex-gate --all-targets -- -D warnings
cargo fmt -p reflex-gate -- --check
```

Unit tests for the normalization pipeline live in `src/normalize.rs`.
Integration tests in `tests/gate.rs` and `tests/coverage.rs` cover each rule,
evasions, all 14 concepts in all 6 languages, false positives, and a generated
monotonicity property (extra words, a declared risk, a higher score or a less
certain secure state never turn Confirm into Allow).

## Third-party code

The invisible-character set, the lookalike table and part of the word lists
are ported from Freefall (`src/freefall/decide/local.py`, MIT, Copyright (c)
2026 Freefall contributors). The license notice is kept beside that code in
`src/normalize.rs` and `src/words.rs`.
