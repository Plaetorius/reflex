# reflex-decide

Tier 2 of Reflex: the local decision model runtime, the embedding shortlist, the verb-frame restriction, and the benchmark that picks a model.

- `Shortlist` and `HashEmbedder` rank routine candidates for a request by the cosine similarity of their triggers. Slot placeholders are replaced by a neutral word before embedding. The shortlist only ranks and never fires anything: "open Slack" and "close Slack" are neighbours in embedding space. `Shortlist::top_k_in` takes an optional `VerbFrame` and keeps only the routines whose `verb` names it.
- `question::{intent_question, slot_question, confirm_question, build_prompt, render_prompt}` are the single place where prompts are assembled.
  - Intent questions always end with "none of these" (`NONE_OF_THESE`, at `none_index`).
  - On-screen text is redacted (`screen::redact_sensitive`), then fenced in an untrusted block that it cannot close, truncated to `MAX_TREE_CHARS`, and labeled as data. Every builder and `build_prompt` apply this, so raw screen text never reaches a prompt.
  - `screen_text(tree, max_nodes)` renders an accessibility tree for a question: every secure field's value is cleared first, so a password value never reaches any later step; then each raw title, identifier, description, value and the window title is redacted before the tree is quoted and escaped (a node labelled "API key", "token" and the like has its whole value masked); then the rendered text is redacted again. A partial tree says so on its first line.
  - `redact_sensitive` splits text at whitespace, real and escaped line breaks, quotes, `=`, `:`, `?`, `&`, brackets, commas, semicolons and `|`, and tests every segment: e-mail addresses, runs of 8 or more digits and long tokens are masked. After a segment naming a secret (password, token, secret, key, auth, bearer, cookie, session, pin, otp and others) the value is masked whatever its shape: the next segment, a whole quoted string, or the whole next line when the key ends its line. It fails closed: an ordinary word after such a key is masked too.
  - Two prompt styles: `Letter` (options `A. ...`, ends with `Answer:`) and `AnswerSlot` (the SII-Decision format, the assistant turn opens with `The correct answer is (`).
- `frame` restricts a question to a verb frame (amendment 2). With a frame, an intent question offers only the routines of that frame, and a slot question only the candidates of the frame's object types (candidates of unknown type are kept). A wrong frame never hides the answer silently: when the frame keeps nothing, or the model answers "none of these" to the restricted question, the question is asked again unrestricted. `None` as the frame changes nothing. The frames themselves ship in `reflex-match` and are passed in.
- `LogitDecider<B: LogitBackend>` is a `DecisionModel` that reads the next-token logits of the option labels (A, B, C, ...) and takes a softmax over them. That is the "read option logits" approach. It takes 2 to 26 options and honours cancellation. `PromptTemplate` wraps the prompt (`ChatMl` by default, with thinking off for Qwen3 and Qwen3.5).
- `GuardedDecider` wraps any `DecisionModel`: only questions with 2 to 26 options reach the model, and only valid answers come back (one probability per option, finite, in [0, 1], summing to 1 within 0.001). A malformed answer is an error, never repaired.
- `read_intent`, `read_slot`, `read_confirm` read an answer strictly against a confidence floor (`DEFAULT_MIN_CONFIDENCE`, 0.85, a **target**: the default `accept` threshold, not calibrated). The result picks one of the options offered or abstains (`Abstain`: none of these, below the floor, a tie for first, an invalid answer, a failed or cancelled call); an abstention goes to tier 3. A routine id comes only from the question's own list, so a model can never name a routine it was not offered. The results carry no risk and no action: the caller reads the routine's risk from the store and every step still passes the gate, so an answer cannot lower risk or skip the gate.
- `decide_timed` times a call and gives its `Clocks` (only `inference_us`: tier 2 is local, observation and dispatch belong to the caller).
- `manifest` pins the model files (repository, commit revision, file, SHA-256). `verify_model` checks size then SHA-256 (the system's CommonCrypto `CC_SHA256_*` from libSystem through a small FFI block, checked against the FIPS 180-4 vectors; no hashing crate, so the lock file is unchanged; on a platform other than macOS hashing fails closed and no model file verifies). `verify_model_stamped` skips the hashing when a stamp from an earlier full check still matches the file's size and modification time.
- `load_tier2(&Tier2Config)` is the app's one entry point: `Ok(None)` when switched off; otherwise manifest lookup, file present, runtime compiled in, size and SHA-256, llama.cpp load, guard. Any failure returns an error and no model.
- `FakeDecider` (scriptable, with a keyword and negation default) and `FakeLogitBackend` are deterministic doubles for tests in this and other crates.
- `bench` holds the labeled set and a runner (see below).
- Off-by-default features, each running a GGUF model from a local path:
  - `llama`: `LlamaCppBackend` on llama.cpp (`llama-cpp-2`, Metal). Runs Qwen3 and Qwen3.5 models, with optional reuse of the KV cache of the common prompt prefix. Building it needs `cmake`.
  - `candle`: `CandleBackend` on candle (pure Rust, Metal or CPU). Runs `qwen3` and `llama` architectures, not Qwen3.5, and needs a `tokenizer.json`.

Nothing in the library makes a network call or downloads weights. Two places can download, and both need a person to ask for it: `reflex-decide fetch --yes-download` and `scripts/download-models.sh` (see `MODELS.md`).

## State of tier 2 against the consolidated plan v2 (7.6, M4)

| v2 asks for | State |
|---|---|
| A local model returning a choice with probabilities, never prose | built: `LogitDecider` reads option-label logits; llama.cpp and candle backends (features) |
| Intent among a shortlist with "none of these"; slot resolution; confirmation with negation | built: `question` builders; `read_intent` / `read_slot` / `read_confirm` |
| Embeddings only shortlist | built: `Shortlist`. The only embedder is `HashEmbedder` (no weights); a learned embedder is not chosen |
| Per-routine confidence thresholds; shaky match races tier 3 | in `reflex-match` (`accept`, `escalate`, the race); this crate adds a global floor and strict reading |
| Input: request, shortlist, frontmost app, trimmed tree; screen text untrusted | built, with redaction and secure values dropped (`screen_text`). `reflex-match` passes no tree text today (`tree_text: None`) |
| Verb-frame restriction of the tier 2 choice | built (`frame`), measured: no accuracy gain on our set (`MODELS.md`) |
| Benchmark the candidates, verify availability and licenses | partly: 2 of the candidates measured on a one-author set; licenses read from Hugging Face tags in the 2026-12-15 survey, not re-checked since; no Jev baseline |
| H6: within 3 points of Jev, p50 under 150 ms | **not decided**: no Jev baseline, no 300 independent labeled decisions. Best measured p50 is above 150 ms (`MODELS.md`) |
| Target 50 to 150 ms per decision (200 ms tier 2 hit) | **not met** by the provisional model on our measurements; met only by Qwen3-1.7B with the prefix cache, which has 21/130 wrong fires |

## The model choice: not made

The docs leave it open (H6 undecided). Three candidates, all pinned in `manifest::MANIFEST` with revision and SHA-256. **Sizes and licenses are targets**: the size is that of a copy downloaded on 2026-12-15 through the checksum-checking script, the license is the Hugging Face tag read in the survey that day; neither was re-checked here (no network). The local copies were checked against the pinned size and SHA-256 on 2026-12-16 with `reflex-decide verify --all`: all four match.

| Id | Model | Size (target) | License (target) | On our set (`MODELS.md`) | For | Against |
|---|---|---|---|---|---|---|
| `qwen3.5-2b-q4km` (provisional default) | Qwen3.5-2B Q4_K_M, letter prompt | 1.40 GB | Apache-2.0 | 87.1%, 4/130 wrong fires, p50 183 ms (prefix cache) | best accuracy and fewest wrong fires measured; smallest | p50 above the 150 ms target; the prefix cache helps little (recurrent layers) |
| `sii-decision-4b-q4km` | SII-Decision-4B-Full Q4_K_M, answer-slot prompt | 3.07 GB | Apache-2.0 | not measured on the current prompts | trained for exactly this answer format | twice the size; third-party GGUF; likely slower |
| `qwen3-1.7b-q8` | Qwen3-1.7B Q8_0, letter prompt | 1.83 GB | Apache-2.0 | 85.3%, 21/130 wrong fires, p50 101 ms (prefix cache) | the only one inside the latency target | five times the wrong fires of the 2B |

`qwen3.5-4b-q4km` (Qwen3.5-4B Q4_K_M, 3.01 GB target, Apache-2.0 target) is pinned too and not measured.

## Switching tier 2 on

What waits for the weights, and what the app must do. The model files are not in the repository and are never downloaded without the human's approval (D48).

1. **Download, with approval:** `cargo run -p reflex-decide --bin reflex-decide -- fetch` prints exactly what it would download (URL, revision, size, SHA-256, license, destination) and exits with code 3 without downloading. With the human's approval, rerun with `--yes-download`: it calls `curl`, checks size and SHA-256, deletes a file that fails and moves a good one into place. `reflex-decide verify` checks local copies. `reflex-decide models` lists the pins.
2. **Measure:** `cargo run --release -p reflex-decide --features llama --bin reflex-decide-bench -- --model-id qwen3.5-2b-q4km --prefix-cache --json <out.json>` loads the pinned file exactly as the app would (checksum first, reported as `verify_ms`), behind the guard, and reports accuracy, wrong fires, latency, and the abstention figures at the floor (`--min-confidence`).
3. **The app** (not done here; `reflex-app` and `reflex-match` are other crates):
   - depend on `reflex-decide` with a feature that turns on `reflex-decide/llama` (building it needs `cmake`);
   - add a `tier2` section to its config that deserializes into `reflex_decide::Tier2Config` (`enabled`, `model`, `models_dir`, `min_confidence`, `prefix_cache`, `cpu`, `temperature`, `full_verify_every_load`), off by default, with a Settings switch;
   - at start, `load_tier2(&config.tier2)`; on `Ok(Some(t2))`, `matcher.with_decider(t2.model, Arc::new(HashEmbedder::default()))`; on an error, log it (the message names the fetch command) and run without tier 2: tier 1, then tier 3;
   - log tier 2 decisions with `decide_timed(..).clocks()` for the inference clock;
   - to give tier 2 the screen, have `reflex-match` fill `DecideContext::tree_text` from `screen_text(&tree, n)`;
   - optionally apply `t2.min_confidence` in `reflex-match` with `read_intent` / `read_slot` / `read_confirm`, which add the tie and validity checks to its per-routine thresholds.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo test -p reflex-decide
CARGO_TARGET_DIR=target/reflex-decide cargo clippy -p reflex-decide --all-targets -- -D warnings
cargo fmt -p reflex-decide -- --check
# The real backends compile too (no weights needed; llama needs cmake):
CARGO_TARGET_DIR=target/reflex-decide cargo clippy -p reflex-decide --all-targets --features llama,candle -- -D warnings
```

No test needs weights or the network.

## Benchmark

The set is `data/routines.json` (46 routines, each with its `verb` where it has one), `data/frames.json` (a copy of the `reflex-match` frames) and `data/questions.jsonl` (326 labeled questions: 130 intent, 80 slot, 116 confirm). One author wrote all of them. The runner reports accuracy overall and per kind, wrong fires, false yes, errors, latency p50 and p95 overall and per kind, load time and warm-up, as a table and as JSON. By default every question is asked twice, unrestricted and restricted to its verb frame, and the restricted run adds, per kind: questions framed and narrowed, mean options before and after, fallbacks (frame kept nothing, model said none), answers the frame removed and how many the fallback recovered, and model calls.

On the fake model (the default). These numbers measure the harness, not a model:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --bin reflex-decide-bench -- \
  --json target/reflex-decide/bench-fake.json
```

On real local models:

```sh
sh crates/reflex-decide/scripts/download-models.sh   # about 9.3 GB, to ~/Library/Caches/Reflex/models/decide
sh crates/reflex-decide/scripts/run-benchmarks.sh    # every run, JSON to crates/reflex-decide/results/
```

A pinned model, loaded as the app loads it (checksum checked first):

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --features llama \
  --bin reflex-decide-bench -- --model-id qwen3.5-2b-q4km --prefix-cache --json <out.json>
```

One run by hand on any local file:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --features llama \
  --bin reflex-decide-bench -- --model <model.gguf> --prefix-cache --json <out.json>
```

Every model, the fake included, runs behind `GuardedDecider`. The report also gives the abstention figures at a floor (`--min-confidence`, default 0.85): questions answered locally, accuracy among those, and intent questions labeled "none of these" that were sent on. On the fake, unrestricted, at 0.85: answered locally 235/326 (72.1%), correct 95.3% of those, 34/39 "none" questions sent on (the harness, not a model; `reflex-decide-bench --json <out.json>`, 2026-12-16).

Options: `--model-id <id>`, `--models-dir <path>`, `--min-confidence <p>`, `--runtime llama|candle`, `--tokenizer <json>` (candle), `--template raw|chatml`, `--style letter|slot`, `--prefix-cache`, `--cpu`, `--warmup <n>`, `--restriction off|on|both`, `--routines <json> --questions <jsonl> [--frames <json>]` for another set, `--repeat <n>`, `--temperature <t>`. Run with `--help` for the full list. Results, the model choice and the **state when paused** (tier 2 is deferred by "MVP first", D30) are in `MODELS.md`.

## Question file format

One JSON object per line. Lines starting with `//` are skipped.

```json
{"kind":"intent","id":"intent-06","request":"don't message Jack on slack","shortlist":["slack.dm","slack.read"],"expected":"none","frame":null}
{"kind":"slot","id":"slot-63","request":"quit slack","slot":"object","candidates":["Slack","#slack-help","slack-export.zip"],"expected":"Slack","frame":"quit","candidate_types":["app","conversation","file"]}
{"kind":"confirm","id":"confirm-02","request":"close slack","routine":"slack.open","expected":"no","frame":"close"}
```

Each line can also carry `frontmost_app`, `tree_text`, `note`, and, for confirm questions, `trigger` (an index into the routine's triggers). `frame` is the verb (from `frames.json`) whose verb or alias starts the request, after "please", "hey", "can you" and the like; `null` when none does. `candidate_types` are `ObjectType` names, one per candidate; absent means unknown.
