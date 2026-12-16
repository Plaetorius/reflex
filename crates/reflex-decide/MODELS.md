# Decision model and runtime survey (WP5)

Surveyed on 2026-12-15. This field moves monthly, so check again before acting on it.

Every number for a real model in this file is either measured by our benchmark (with the command, model, quantization, runtime and question count, in "State when paused") or quoted from a vendor and labeled vendor-reported. Anything else is a **target**.

## How the survey was done

- Web search for each name in the specification.
- The Hugging Face model API (`https://huggingface.co/api/models/<repo>?blobs=true`) for each repository found. That gave the existence, license tag, base model, file list and file sizes. Sizes below are the sum of the weight files listed by that API, in GB (10^9 bytes).
- The GitHub API for the code repositories, and the model cards (`README.md`) on the Hub for how each model produces its answer.
- crates.io for the Rust runtimes, and an actual build of each runtime on this machine (Apple M4, 24 GB, macOS, rustc 1.93.0; `cmake` installed later for llama.cpp and MLX).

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
2. **Custom head** (Strands pointer head, Kev pointer head, Clef joint head). These **cannot** be read through the output logits: the answer comes from a head over hidden states. Porting one head (not started): convert the PEFT LoRA to GGUF with llama.cpp's `convert_lora_to_gguf.py` and load it with `lora_adapter_init`; read per-token hidden states through llama.cpp embeddings (`with_embeddings(true)`, no pooling, `embeddings_ith`) at each option's closing token and the question's final token; convert `head.pt` / `head.safetensors` and implement the projections, dot product, softmax and stored temperature in Rust; validate against the Python reference. Estimate: a few days per head, plus validation.

## Runtimes

| Runtime | Binding | State | Result here |
|---|---|---|---|
| llama.cpp | `llama-cpp-2` 0.1.161, `metal` | Supports Qwen3 and Qwen3.5 (`qwen35` arch) GGUF | **Implemented**, feature `llama` (`LlamaCppBackend`). Builds with `cmake`. Optional prefix KV-cache reuse. |
| candle | `candle-core` / `candle-transformers` 0.11.1, `metal` | Pure Rust; quantized `qwen3`, `llama`; **no Qwen3.5** | **Implemented**, feature `candle` (`CandleBackend`). |
| MLX | `mlx-rs` 0.34.0 | Builds with `cmake` (2m53s), but there is no maintained Rust Qwen3/Qwen3.5 model (`mlx-lm` 0.0.1 is a stub, `mlx-models` 0.1.3 covers Qwen2/3 only) | Not implemented: it would need a hand-written model, not a small step. |

Runtime decision, on measured latency (same Qwen3-1.7B Q8_0 weights, same 326 questions, Metal): llama.cpp p50 169 ms without and 101 ms with the prefix cache, load 0.45 to 1.3 s; candle p50 215 ms, load 1.45 s. Same accuracy within 0.3 points. **llama.cpp**, and it is also the only one of the two that runs the Qwen3.5-based candidates.

## State when paused (2026-12-15)

Tier 2 is deferred by "MVP first" (docs/PLAN.md, D30). This is where it stands.

**What runs.** Default features need no native toolchain and no weights. `--features llama` (needs `cmake`) and `--features candle` both build and run local GGUF files. `scripts/download-models.sh` fetches five pinned, SHA-256-checked, Apache-2.0, ungated files (about 9.3 GB) to `~/Library/Caches/Reflex/models/decide/`. `scripts/run-benchmarks.sh` runs the matrix into `results/`. The verb-frame restriction (amendment 2) is implemented (`frame.rs`, `Shortlist::top_k_in`) with its fallback to the unrestricted question.

**Safety fixes in this state.** Prompts are tokenized in segments: special-token parsing is on only for the fixed chat-template pieces; request, routine and screen text are tokenized with it off, and a backend refuses any untrusted segment that still yields a control or added token (Qwen's `<think>`/`<tool_call>` are matched as plain text by both llama.cpp and tokenizers otherwise). `neutralize()` also breaks up `<|`, `|>` and every `<tag` / `</tag`. Result files and printed paths hold no absolute path (`~` or the file name; the model is recorded as file, repo and revision). All runs below were made after these fixes.

**Measured.** Apple M4, 24 GB, macOS; the machine was shared with other workers (load average about 8 to 9 during the runs). Set: 326 questions (130 intent, 80 slot, 116 confirm) over 46 routines, **all written by one author**, who also wrote the fake's heuristic. Every number is one run, after 3 untimed warm-up calls. "Frame restriction on" asks intent and slot questions restricted to the request's verb frame, with the fallback; latency is of the whole decision, fallback included. Command per run: `sh crates/reflex-decide/scripts/run-benchmarks.sh <run name>`; the exact binary command is in each JSON's `command`.

| Model | Quant | Runtime | Prompt | Prefix cache | Frame restriction | Questions | Accuracy % | Intent % | Slot % | Confirm % | Wrong fires | False yes | p50 / p95 ms, all | p50 / p95 ms, intent | p50 / p95 ms, slot | Load s |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| fake (keyword heuristic) | - | - | - | - | off | 326 | 81.3 | 84.6 | 55.0 | 95.7 | 5/130 | 1/68 | 0 / 0 | 0 / 0 | 0 / 0 | - |
| fake (keyword heuristic) | - | - | - | - | on | 326 | 84.4 | 86.2 | 65.0 | 95.7 | 6/130 | 1/68 | 0 / 0 | 0 / 0 | 0 / 0 | - |
| Qwen3-1.7B | Q8_0 | llama.cpp Metal | letter | off | off | 326 | 85.3 | 77.7 | 82.5 | 95.7 | 21/130 | 5/68 | 169 / 222 | 217 / 273 | 130 / 192 | 1.29 |
| Qwen3-1.7B | Q8_0 | llama.cpp Metal | letter | off | on | 326 | 84.7 | 76.9 | 81.2 | 95.7 | 22/130 | 5/68 | 164 / 235 | 221 / 356 | 133 / 195 | 1.29 |
| Qwen3-1.7B | Q8_0 | llama.cpp Metal | letter | on | off | 326 | 85.3 | 77.7 | 82.5 | 95.7 | 21/130 | 5/68 | 101 / 157 | 105 / 165 | 80 / 157 | 0.45 |
| Qwen3-1.7B | Q8_0 | llama.cpp Metal | letter | on | on | 326 | 84.7 | 76.9 | 81.2 | 95.7 | 22/130 | 5/68 | 99 / 158 | 101 / 172 | 73 / 156 | 0.45 |
| Qwen3-1.7B | Q8_0 | llama.cpp CPU | letter | on | off | 326 | 84.7 | 77.7 | 81.2 | 94.8 | 19/130 | 5/68 | 267 / 433 | 290 / 467 | 194 / 407 | 1.29 |
| Qwen3-1.7B | Q8_0 | llama.cpp CPU | letter | on | on | 326 | 83.7 | 76.9 | 78.8 | 94.8 | 20/130 | 5/68 | 268 / 607 | 275 / 640 | 265 / 746 | 1.29 |
| Qwen3-1.7B | Q8_0 | candle Metal | letter | - | off | 326 | 85.6 | 77.7 | 83.8 | 95.7 | 21/130 | 5/68 | 215 / 304 | 277 / 357 | 162 / 264 | 1.45 |
| Qwen3-1.7B | Q8_0 | candle Metal | letter | - | on | 326 | 84.7 | 76.9 | 81.2 | 95.7 | 22/130 | 5/68 | 214 / 300 | 273 / 446 | 157 / 251 | 1.45 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | letter | off | off | 326 | 87.1 | 82.3 | 91.2 | 89.7 | 4/130 | 2/68 | 198 / 276 | 251 / 312 | 149 / 250 | 0.96 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | letter | off | on | 326 | 86.8 | 82.3 | 90.0 | 89.7 | 4/130 | 2/68 | 213 / 318 | 249 / 469 | 148 / 293 | 0.96 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | letter | on | off | 326 | 87.1 | 82.3 | 91.2 | 89.7 | 4/130 | 2/68 | 183 / 254 | 249 / 316 | 147 / 248 | 0.36 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | letter | on | on | 326 | 86.8 | 82.3 | 90.0 | 89.7 | 4/130 | 2/68 | 213 / 327 | 251 / 474 | 153 / 297 | 0.36 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | answer slot | on | off | 326 | 68.7 | 80.8 | 88.8 | 41.4 | 0/130 | 0/68 | 200 / 268 | 251 / 320 | 149 / 251 | 0.42 |
| Qwen3.5-2B | Q4_K_M | llama.cpp Metal | answer slot | on | on | 326 | 68.7 | 81.5 | 87.5 | 41.4 | 0/130 | 0/68 | 201 / 310 | 252 / 433 | 149 / 248 | 0.42 |

What the frame restriction did (the same for every model): 47 of 130 intent questions have a frame, all 47 narrowed, mean options 4.28 → 2.60; 71 of 80 slot questions have a frame, 20 narrowed, mean options 2.80 → 2.65. The frame removed the right answer on 9 intent and 6 slot questions (wrong frame or a routine without that verb).

| Model | Runtime | Prompt | Prefix cache | Intent: said none | Intent: fallbacks / framed | Intent: hidden answers recovered | Intent: model calls | Slot: said none | Slot: fallbacks / framed | Slot: hidden recovered | Slot: model calls |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fake | - | - | - | 7 | 14/47 | 6/9 | 54 | 0 | 3/71 | 1/6 | 71 |
| Qwen3-1.7B | llama.cpp Metal | letter | off | 7 | 14/47 | 7/9 | 54 | 1 | 4/71 | 3/6 | 72 |
| Qwen3-1.7B | llama.cpp Metal | letter | on | 7 | 14/47 | 7/9 | 54 | 1 | 4/71 | 3/6 | 72 |
| Qwen3-1.7B | llama.cpp CPU | letter | on | 6 | 13/47 | 7/9 | 53 | 1 | 4/71 | 3/6 | 72 |
| Qwen3-1.7B | candle Metal | letter | - | 7 | 14/47 | 7/9 | 54 | 1 | 4/71 | 3/6 | 72 |
| Qwen3.5-2B | llama.cpp Metal | letter | off | 15 | 22/47 | 9/9 | 62 | 11 | 14/71 | 5/6 | 82 |
| Qwen3.5-2B | llama.cpp Metal | letter | on | 15 | 22/47 | 9/9 | 62 | 11 | 14/71 | 5/6 | 82 |
| Qwen3.5-2B | llama.cpp Metal | answer slot | on | 10 | 17/47 | 9/9 | 57 | 2 | 5/71 | 3/6 | 73 |

Reading so far: the restriction cuts intent options by 40% but has not improved accuracy on these models (−0.3 to −1.0 points), and the fallback's second call raises intent p95. Qwen3.5-2B with the letter prompt is the best measured (87.1%, 4/130 wrong fires); the prefix cache helps Qwen3 a lot and Qwen3.5 little (its recurrent layers cannot drop a suffix). The fake scoring near the models says the set is too easy or too close to its author's heuristic.

**Not measured.** Qwen3.5-4B Q4_K_M and SII-Decision-4B-Full Q4_K_M (weights downloaded, runs in the script, stopped at the pause; the pre-fix 75-question SII run, 94.7% at p50 538 ms, is superseded and not comparable). **No Jev baseline was run** (hosted, needs an account and key not provided). **H6 is NOT decided.**

**In progress at the pause.** The full matrix (`scripts/run-benchmarks.sh`): 8 of 13 runs done, the Qwen3.5-4B and SII runs remain.

**First steps on resume.**

1. Finish the matrix: `sh crates/reflex-decide/scripts/run-benchmarks.sh qwen3.5-4b-q4km-llama` and the four other remaining run names, then the frame-restricted accuracy report for every pair.
2. Make the 326-question set independent: label at least 300 real or second-author decisions, with Jev as an offline teacher checked by a human.
3. Run the Jev baseline on that set and decide H6 (within 3 points of Jev, p50 under 150 ms on Apple Silicon: **target**).
4. If no LM-head model meets H6, port one custom head (Strands Decider 2B) as estimated above.

Provisional model recommendation (not an H6 result): Qwen3.5-2B Q4_K_M on llama.cpp with the letter prompt, pending the 4B and SII runs.

## Since the pause (2026-12-16)

- The four GGUF files of `scripts/download-models.sh` are pinned in Rust (`src/manifest.rs`, same revisions, checksums and folders). `reflex-decide fetch` shows what it would download and needs `--yes-download`; `load_tier2` refuses a file whose size or SHA-256 differs.
- The copies downloaded on 2026-12-15 still match their pinned size and SHA-256 (`reflex-decide verify --all`, release build, 2026-12-16): with the system SHA-256 (CommonCrypto), full hashing took 0.53 s for the 1.40 GB file and 1.17 s for the 3.07 GB file, about 2.6 GB/s (shared machine, load average about 4 to 6; the files had been read minutes before, so part may have come from the page cache). A first hand-written version took 4.2 s and 8.6 s (about 0.34 GB/s) and was replaced. The app's loader keeps a stamp after one full check so later starts skip it.
- No model was run in this pass. H6 is still not decided.
