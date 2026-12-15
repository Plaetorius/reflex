# Decision model and runtime survey (WP5)

Surveyed on 2026-12-15. This field moves monthly, so check again before acting on it.

**Nothing in this file is a measurement of a real model.** No weights were downloaded and no real model was run. Every accuracy or latency figure for a real model below is either quoted from its vendor (and labeled as vendor-reported), or it is a **target**. The only numbers this package has measured come from the fake model (see README.md), and they measure the harness, not a model.

## How the survey was done

- Web search for each name in the specification.
- The Hugging Face model API (`https://huggingface.co/api/models/<repo>?blobs=true`) for each repository found. That gave the existence, license tag, base model, file list and file sizes. Sizes below are the sum of the weight files listed by that API, in GB (10^9 bytes).
- The GitHub API for the code repositories, and the model cards (`README.md`) on the Hub for how each model produces its answer.
- crates.io for the Rust runtimes, and an actual `cargo check` of each runtime on this machine (Apple Silicon, macOS, rustc 1.93.0, Xcode SDK present, **no `cmake` installed**).

"Found" means the repository answered on the API with public, ungated, downloadable files. It does not mean the weights were downloaded or checked.

## Candidates

| Candidate | Found | Source | Size (weights) | License | Notes |
|---|---|---|---|---|---|
| Strands Decider 2B (AWS) | yes | https://huggingface.co/StrandsAgents/strands-decider-2B-hobson-v21 (also `-v19`), code https://github.com/strands-labs/strands-decider | LoRA adapter 0.07 GB + `head.safetensors`, on top of `Qwen/Qwen3.5-2B-Base` (base not counted) | Apache-2.0 (HF tag and GitHub) | Pointer head replaces the LM head (`head.safetensors`), so option-logit reading through the LM head does not apply: it needs its own head. A Gemma 4 based v2 family also exists (`StrandsAgents/strands-decider-E2B-gemma4-v2-2611`, `-E4B-`, `-26B-A4B-`). A third-party Q8_0 GGUF exists (`fabricant451/strands-decider-2B-hobson-v19-GGUF`, 2.02 GB), whose head handling was not checked. |
| Kev (0.8B to 27B) | yes | https://huggingface.co/jaredpalmer/kev-0.8b, `kev-4b`, `kev-9b`, `kev-27b`; code https://github.com/jaredpalmer/kev | 0.8B, 4B, 9B: LoRA adapter + `head.pt` on Qwen3.5 bases; 27B: 25.6 B parameters of full safetensors | Apache-2.0 (HF tags and GitHub) | Pointer head over the options (`head.pt`, with a stored temperature), per the model card. The card says it serves on Apple Silicon through MLX. A third-party GGUF of 0.8B exists (`espetro/kev-0.8b-gguf`), whose head handling was not checked. `ITLL/kev-27b`, listed by one search result, did not answer on the API. |
| SII-Decision-4B | yes, as `-Full` and `-LoRA` | https://huggingface.co/jylin001206/SII-Decision-4B-Full, https://huggingface.co/jylin001206/SII-Decision-4B-LoRA | `-Full`: 10.38 GB BF16 safetensors. GGUF quantizations by a third party: https://huggingface.co/mradermacher/SII-Decision-4B-Full-GGUF (Q4_K_M 3.07 GB, Q8_0 5.16 GB) | Apache-2.0 (HF tag) | The exact name `SII-Decision-4B` is not a repository: only the `-Full` and `-LoRA` variants answered. Base `Qwen/Qwen3.5-4B`. The card says it answers with "ordered option labels" in an answer slot, with thinking disabled and the original tokenizer. That is the interface `LogitDecider` reads, so this is the one candidate that fits this crate without a custom head. It needs a runtime with Qwen3.5 support (see below). A 27B variant also exists. |
| Clef (Cloudflare, takes images) | yes | https://huggingface.co/Cloudflare/clef, https://huggingface.co/Cloudflare/clef-flash, also `Cloudflare/clef-2` and `Cloudflare/clef-omni` | clef 54.99 GB (27.4 B parameters, base `Qwen/Qwen3.8-27B`); clef-flash 19.08 GB (9.4 B parameters, base `Qwen/Qwen3.5-9B`); clef-2 113.87 GB | Apache-2.0 (HF tags) | A joint schema head (`joint_head.safetensors`) scores the options, and the backbone keeps its vision encoder. The smallest is 9B, above the 2B to 4B band of H6. GGUFs of the backbone exist (`ggml-org/Clef-Flash-GGUF`, Q4_K_M 6.73 GB), but the head is separate. |
| SemIf (read option logits from any open chat model) | yes | https://github.com/TheoLeeCJ/SemIf-OpenJev (the old URL `TheoLeeCJ/SemIf` redirects there) | n/a: uses a stock model, by default `Qwen/Qwen3.5-4B` | MIT (GitHub) | No training. It reads the next-token logits of the option labels, plus optional per-workload temperature calibration. Its README lists an MLX backend and a llama.cpp backend for Apple Silicon. `LogitDecider` implements the same approach, and `with_temperature` is the calibration hook. |
| Jev (TypeSafe), hosted teacher | yes, hosted only | https://vercel.com/ai-gateway/models/typesafe-ai/jev (model id `typesafe-ai/jev`) | n/a, closed | Commercial service | Allowed only as an offline labeling teacher and benchmark baseline, never on the request path. No open weights. The version id `typesafe/jev-1.13` comes from a search snippet and was not confirmed on a vendor page. |

Related models seen while searching, not in the specification and not evaluated: `Mapika/decider-2b` (1.88 B parameters) and `Mapika/decider-4b` (4.2 B parameters), both Apache-2.0 on Qwen3.5 bases; `evalengine/decision-4b`, a LoRA on Qwen3.5-4B; and `internlm/Intern-Decision-4B`, Apache-2.0 and multimodal.

### Vendor-reported numbers (not ours)

- Kev-4B card: accuracy 0.838 on a "transfer-v4 test" of 656 questions, and 0.690 on a "breadth-v1 test" of 3,089 questions. Vendor-reported.
- SII-Decision-4B-Full card: 73.47/100 on a 58-benchmark suite. Vendor-reported.
- Strands Decider 2B: press coverage quotes JevBench results that do not agree with each other. Not used.

None of these numbers is on our routing questions, so none of them answers H6.

## What this means for the candidates

All the 2B to 4B candidates found are built on **Qwen3.5**. Its `config.json` has `model_type: qwen3_5`, and its layers mix `linear_attention` and `full_attention` (checked on `Qwen/Qwen3.5-2B` and `Qwen/Qwen3.5-4B`). The models also come in two families:

1. **LM-head answer slot** (SII-Decision, SemIf on a stock model). These work with `LogitDecider` as it is.
2. **Custom head** (Strands pointer head, Kev pointer head, Clef joint head). These need the backbone's hidden states plus a port of the head. That is a different backend trait (hidden states in, option scores out), and this package has not built it.

## Runtimes

| Runtime | Rust binding checked | State on 2026-12-15 | Builds here? |
|---|---|---|---|
| llama.cpp | `llama-cpp-2` 0.1.161 (crates.io, updated 2026-11-03, https://github.com/utilityai/llama-cpp-rs), `metal` feature | Tracks llama.cpp closely. GGUF quantizations of the Qwen3.5-based candidates are published by `bartowski`, `ggml-org` and `mradermacher`, which suggests llama.cpp supports `qwen3_5`. That is an inference: it was not verified by running one. | **No.** `llama-cpp-sys-2` builds llama.cpp with CMake, and `cmake` is not installed. The exact error is below. |
| MLX | `mlx-rs` 0.34.0 (crates.io, updated 2026-11-04, https://github.com/oxiglade/mlx-rs) | Apple's own framework. Kev and SemIf use MLX on Apple Silicon from Python. | **No.** `mlx-sys` 0.7.0 also builds through CMake and fails the same way. |
| candle | `candle-core` / `candle-transformers` 0.11.1 (crates.io, updated 2026-10-31, https://github.com/huggingface/candle), `metal` feature | Pure Rust, with Metal kernels. Ships quantized GGUF models for `qwen3`, `qwen2`, `llama`, `gemma3` and others. There is **no `qwen3_5` model** in `candle-transformers/src/models` (checked on `main`). | **Yes.** `cargo check -p reflex-decide --features candle` passes, and so does clippy. |

Exact error for llama.cpp, the same in kind for MLX, from `cargo check` of a scratch crate depending on `llama-cpp-2 = { version = "0.1.161", features = ["metal"] }`:

```
error: failed to run custom build command for `llama-cpp-sys-2 v0.1.161`
  running: cd ".../out/build" && ... "cmake" ".../llama-cpp-sys-2-0.1.161/llama.cpp" ...
  thread 'main' panicked at .../cmake-0.1.58/src/lib.rs:1132:5:
  failed to execute command: No such file or directory (os error 2)
  is `cmake` not installed?
```

### Decision

- **Implemented: candle**, as the cargo feature `candle` (`CandleBackend`). It is the only one of the three that builds on this machine without installing a system tool. It also needs no native toolchain beyond the Xcode SDK, and it cannot download anything: the tokenizer crate is built without `http`, and paths come from the caller. It runs `qwen3` and `llama` GGUF files, so it can run the SemIf approach on Qwen3 chat models today (for example `Qwen/Qwen3-1.7B-GGUF` or `Qwen/Qwen3-4B-GGUF`, Apache-2.0).
- **Judged best supported on Apple Silicon for the actual candidates: llama.cpp.** It is the runtime with published GGUFs for the Qwen3.5-based decision models, SII-Decision-4B included. It was **not shipped** because it does not build here. Enabling it needs `brew install cmake`, which is a system change for the human to approve, and then a second backend behind its own feature. MLX is the other option and needs the same.
- The choice between runtimes on **measured latency** (the open decision) is **still open**: nothing has been measured on a real model.

## Commands for the human

These download weights. Run them only if you approve the download, about 2 to 3 GB each.

SemIf baseline on Qwen3 4B, which runs on the candle backend shipped here:

```sh
mkdir -p ~/models/qwen3-4b
curl -L -o ~/models/qwen3-4b/Qwen3-4B-Q4_K_M.gguf \
  https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf   # 2.5 GB
curl -L -o ~/models/qwen3-4b/tokenizer.json \
  https://huggingface.co/Qwen/Qwen3-4B/resolve/main/tokenizer.json

CARGO_TARGET_DIR=target/reflex-decide cargo run --release -p reflex-decide --features candle \
  --bin reflex-decide-bench -- \
  --model ~/models/qwen3-4b/Qwen3-4B-Q4_K_M.gguf \
  --tokenizer ~/models/qwen3-4b/tokenizer.json \
  --template chatml \
  --json target/reflex-decide/bench-qwen3-4b.json
```

The smaller variant is the same with `Qwen/Qwen3-1.7B-GGUF` / `Qwen3-1.7B-Q8_0.gguf` (1.83 GB) and the tokenizer from `Qwen/Qwen3-1.7B`. Add `--cpu` to compare CPU with Metal. Add `--repeat 5` for steadier latency percentiles.

Not yet runnable from this crate:

- SII-Decision-4B through llama.cpp. Weights: `https://huggingface.co/mradermacher/SII-Decision-4B-Full-GGUF/resolve/main/SII-Decision-4B-Full.Q4_K_M.gguf` (3.07 GB). It needs `cmake` and a llama.cpp backend.
- Strands Decider 2B, Kev 0.8B or 4B, and Clef. These need a hidden-state backend plus a port of each model's head.

## Recommendation (UNMEASURED)

**Nothing below has been measured. Treat it as a plan, not a result.**

1. Run the command above on Qwen3-1.7B and Qwen3-4B with the candle backend. That gives the first real accuracy and latency on our seed set: the SemIf baseline with no training.
2. Approve `cmake`, add a llama.cpp backend behind a second feature, and benchmark **SII-Decision-4B-Full (Q4_K_M)** and the stock **Qwen3.5-2B and 4B** on the same set. SII-Decision is the only 2B to 4B candidate whose interface is the LM-head answer slot this crate reads.
3. If those miss H6, port the **Strands Decider 2B** pointer head (an adapter and a small head on Qwen3.5-2B). It is the smallest candidate trained for exactly this kind of question, under Apache-2.0.
4. Label the seed set up to 300 decisions with the hosted Jev as an offline teacher, checked by a human. Only then judge H6: within 3 points of Jev and p50 under 150 ms on Apple Silicon (**target**).
