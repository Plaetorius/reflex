# reflex-decide

Tier 2 of Reflex: the local decision model runtime, the embedding shortlist, and the benchmark that picks a model.

- `Shortlist` and `HashEmbedder` rank routine candidates for a request by the cosine similarity of their triggers. Slot placeholders are replaced by a neutral word before embedding. The shortlist only ranks and never fires anything: "open Slack" and "close Slack" are neighbours in embedding space.
- `question::{intent_question, slot_question, confirm_question, render_prompt}` are the single place where prompts are assembled.
  - Intent questions always end with "none of these" (`NONE_OF_THESE`, at `none_index`).
  - On-screen text is fenced in an untrusted block that it cannot close, truncated to `MAX_TREE_CHARS`, and labeled as data.
- `LogitDecider<B: LogitBackend>` is a `DecisionModel` that reads the next-token logits of the option labels (A, B, C, ...) and takes a softmax over them. That is the "read option logits" approach. It takes 2 to 26 options and honours cancellation.
- `FakeDecider` (scriptable, with a keyword and negation default) and `FakeLogitBackend` are deterministic doubles for tests in this and other crates.
- `bench` holds the labeled seed set (`data/routines.json`, `data/questions.jsonl`, 75 questions) and a runner. The runner reports accuracy overall and per kind, wrong fires, false yes, errors, and latency p50 and p95, as a table and as JSON. The set is a seed towards the 300 labeled decisions that H6 needs.
- With the off-by-default `candle` feature, `CandleBackend` runs a quantized GGUF model (qwen3 or llama architecture) from a local path, on Metal or the CPU.

Nothing in the crate makes a network call or downloads weights. See `MODELS.md` for the model and runtime survey and for the commands that download a model.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo test -p reflex-decide
CARGO_TARGET_DIR=target/reflex-decide cargo clippy -p reflex-decide --all-targets -- -D warnings
cargo fmt -p reflex-decide -- --check
# The real backend compiles too (no weights needed):
CARGO_TARGET_DIR=target/reflex-decide cargo check -p reflex-decide --features candle
```

## Benchmark

On the fake model (the default). These numbers measure the harness, not a model:

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --bin reflex-decide-bench -- \
  --json target/reflex-decide/bench-fake.json
```

On a real local model, after downloading one (see `MODELS.md`):

```sh
CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --features candle \
  --bin reflex-decide-bench -- --model <model.gguf> --tokenizer <tokenizer.json> --template chatml \
  --json target/reflex-decide/bench-<name>.json
```

Other options: `--routines <json> --questions <jsonl>` for another set, `--repeat <n>`, `--cpu`, `--temperature <t>`. Run with `--help` for the full list.

## Question file format

One JSON object per line. Lines starting with `//` are skipped.

```json
{"kind":"intent","id":"intent-06","request":"don't message Jack on slack","shortlist":["slack.dm","slack.read"],"expected":"none"}
{"kind":"slot","id":"slot-01","request":"message Jack from accounting","slot":"person","candidates":["Jack Smith (Design)","Jack Jones (Accounting)"],"expected":"Jack Jones (Accounting)"}
{"kind":"confirm","id":"confirm-02","request":"close slack","routine":"slack.open","expected":"no"}
```

Each line can also carry `frontmost_app`, `tree_text`, `note`, and, for confirm questions, `trigger` (an index into the routine's triggers).
