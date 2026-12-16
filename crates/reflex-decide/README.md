# reflex-decide

Tier 2 of Reflex: the local decision model runtime, the embedding shortlist, the verb-frame restriction, and the benchmark that picks a model.

- `Shortlist` and `HashEmbedder` rank routine candidates for a request by the cosine similarity of their triggers. Slot placeholders are replaced by a neutral word before embedding. The shortlist only ranks and never fires anything: "open Slack" and "close Slack" are neighbours in embedding space. `Shortlist::top_k_in` takes an optional `VerbFrame` and keeps only the routines whose `verb` names it.
- `question::{intent_question, slot_question, confirm_question, build_prompt, render_prompt}` are the single place where prompts are assembled.
  - Intent questions always end with "none of these" (`NONE_OF_THESE`, at `none_index`).
  - On-screen text is fenced in an untrusted block that it cannot close, truncated to `MAX_TREE_CHARS`, and labeled as data.
  - Two prompt styles: `Letter` (options `A. ...`, ends with `Answer:`) and `AnswerSlot` (the SII-Decision format, the assistant turn opens with `The correct answer is (`).
- `frame` restricts a question to a verb frame (amendment 2). With a frame, an intent question offers only the routines of that frame, and a slot question only the candidates of the frame's object types (candidates of unknown type are kept). A wrong frame never hides the answer silently: when the frame keeps nothing, or the model answers "none of these" to the restricted question, the question is asked again unrestricted. `None` as the frame changes nothing. The frames themselves ship in `reflex-match` and are passed in.
- `LogitDecider<B: LogitBackend>` is a `DecisionModel` that reads the next-token logits of the option labels (A, B, C, ...) and takes a softmax over them. That is the "read option logits" approach. It takes 2 to 26 options and honours cancellation. `PromptTemplate` wraps the prompt (`ChatMl` by default, with thinking off for Qwen3 and Qwen3.5).
- `FakeDecider` (scriptable, with a keyword and negation default) and `FakeLogitBackend` are deterministic doubles for tests in this and other crates.
- `bench` holds the labeled set and a runner (see below).
- Off-by-default features, each running a GGUF model from a local path:
  - `llama`: `LlamaCppBackend` on llama.cpp (`llama-cpp-2`, Metal). Runs Qwen3 and Qwen3.5 models, with optional reuse of the KV cache of the common prompt prefix. Building it needs `cmake`.
  - `candle`: `CandleBackend` on candle (pure Rust, Metal or CPU). Runs `qwen3` and `llama` architectures, not Qwen3.5, and needs a `tokenizer.json`.

Nothing in the library makes a network call or downloads weights. `scripts/download-models.sh` is the one place that downloads (see `MODELS.md`).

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

One run by hand:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --features llama \
  --bin reflex-decide-bench -- --model <model.gguf> --prefix-cache --json <out.json>
```

Options: `--runtime llama|candle`, `--tokenizer <json>` (candle), `--template raw|chatml`, `--style letter|slot`, `--prefix-cache`, `--cpu`, `--warmup <n>`, `--restriction off|on|both`, `--routines <json> --questions <jsonl> [--frames <json>]` for another set, `--repeat <n>`, `--temperature <t>`. Run with `--help` for the full list. Results, the model choice and the **state when paused** (tier 2 is deferred by "MVP first", D30) are in `MODELS.md`.

## Question file format

One JSON object per line. Lines starting with `//` are skipped.

```json
{"kind":"intent","id":"intent-06","request":"don't message Jack on slack","shortlist":["slack.dm","slack.read"],"expected":"none","frame":null}
{"kind":"slot","id":"slot-63","request":"quit slack","slot":"object","candidates":["Slack","#slack-help","slack-export.zip"],"expected":"Slack","frame":"quit","candidate_types":["app","conversation","file"]}
{"kind":"confirm","id":"confirm-02","request":"close slack","routine":"slack.open","expected":"no","frame":"close"}
```

Each line can also carry `frontmost_app`, `tree_text`, `note`, and, for confirm questions, `trigger` (an index into the routine's triggers). `frame` is the verb (from `frames.json`) whose verb or alias starts the request, after "please", "hey", "can you" and the like; `null` when none does. `candidate_types` are `ObjectType` names, one per candidate; absent means unknown.
