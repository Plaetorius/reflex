# Hotword and context biasing for our two Parakeet models

> **Update:** route 5 below now exists in a narrower form. It does not
> decode. It scores the caller's phrase list against each final with
> `RNNTJoint.mlmodelc`, using a constrained Viterbi over a phrase trie. See
> README, "Preferring known phrases". The rest of this page is the original
> investigation.

This page answers one question: can on-screen and project terms bias
recognition at decode time, for the two models we ship? The models are the
streaming `parakeet_realtime_eou_120m-v1` (partials and end of utterance) and
Parakeet TDT 0.6B v2 (the final). This is an investigation only. Nothing was
built, downloaded or benchmarked for it.

**Sources:**

- **FluidAudio:** the source of v0.18.7 at commit `a4a2679`, the version
  pinned in `swift/Package.resolved`. Paths below are relative to
  `Sources/FluidAudio/` unless they say otherwise.
- **The Core ML packages on disk:** their `metadata.json` files.
- **One Core ML package not downloaded:** for `RNNTJoint.mlmodelc`, only the
  file list and the `model.mil` text were read from Hugging Face. The weights
  were not fetched.
- **sherpa-onnx:** its `CHANGELOG.md` (master, read 2026-12-15), the
  documentation, and the pull requests and issues cited below. GitHub tags go
  up to `v2.0.4`.

"Unverified" marks anything I could not check against source or a primary
document.

## Summary

| | Streaming model (partials) | Final model (TDT 0.6B v2) |
|---|---|---|
| **Core ML, FluidAudio 0.18.7, as we use it** | No biasing. `StreamingEouAsrManager` has no vocabulary API. | No decode-time biasing: `setCustomVocabulary` ignores v2. Post-decode CTC rescoring (`VocabularyBoostingSession`) works with v2, but needs a second model. |
| **ONNX, sherpa-onnx** | No support for this model in a release. The request is open (issue #2805). | Hotwords with `modified_beam_search` for NeMo TDT, released in **1.12.24** (#3077) with fixes in 1.13.1 (#3589). Needs beam search, not greedy. Per-stream lists are supported. |

**Cheapest route for us:** keep greedy decoding. Then pick one of two options:

1. **Use FluidAudio's CTC rescoring on the final.** It is a public API in our
   pinned version and needs one extra model, Parakeet CTC 110M (about 97.5 MB
   by its docs).
2. **Fuzzy-match low-confidence words against our vocabulary as text.** It
   uses the per-token confidences we already get. It needs no model, but it
   is not acoustic.

Details and costs are below.

## (a) Core ML path: FluidAudio 0.18.7 and our model packages

### What the model packages expose

Output schemas from the `metadata.json` files in
`~/Library/Caches/Reflex/models`:

| Package | Outputs |
|---|---|
| TDT v2 `JointDecision.mlmodelc` (the one FluidAudio runs) | `token_id [1,1,1]`, `token_prob [1,1,1]`, `duration [1,1,1]`: **argmax only, no logits** |
| Streaming `160ms/joint_decision.mlmodelc` | `token_id`, `token_prob`, **`top_k_ids [1,1,1,64]`, `top_k_logits [1,1,1,64]`** |

A greedy decode can therefore only be biased where top-K logits exist. In
our setup, that is the streaming model and not the final.

The TDT v2 Hugging Face repository (`FluidInference/parakeet-tdt-0.6b-v2-coreml`,
at our pinned revision `ee09c569…`) also contains `RNNTJoint.mlmodelc`. Our
download script does not fetch it.

- **What it outputs:** its `model.mil` ends in
  `logits = cast(log(softmax(linear_2)))` with shape `[?, ?, ?, 1030]`. That
  is a full log-softmax over 1025 tokens (1024 plus blank) and 5 durations.
- **Caveat:** the softmax covers tokens and durations together. Whether it
  matches `JointDecision`'s greedy choices is unverified.
- **Use in FluidAudio:** none. A search for `RNNTJoint` in the 0.18.7 sources
  finds nothing.
- **Why it matters:** it is the only Core ML route to full logits for v2, and
  so to beam search or n-best for the final model.

### Final model (TDT 0.6B v2)

**1. Decode-time biasing: not available for v2.**

- **API:** `AsrManager.setCustomVocabulary(_ terms: [CustomVocabularyTerm])`
  in `ASR/Parakeet/SlidingWindow/TDT/AsrManager.swift`. Its doc comment says:
  "Configure decode-time hotword biasing for v3-family models … Other model
  versions ignore it." For a v2 model, `warnIfVocabularyUnsupported()` logs
  "Custom vocabulary needs a v3-family model".
- **Dispatch:** `case .v2, .tdtCtc110m:` runs `TdtDecoderV2`, which receives no
  terms. Only `case .v3, …` passes `vocabularyTerms: customVocabularyTerms` to
  `TdtDecoderV3`.
- **Method:** `NemotronVocabularyBias.pick(label:topKIds:topKLogits:…)` in
  `ASR/Parakeet/SlidingWindow/TDT/Decoder/TdtVocabularyBias.swift`. It is
  shallow fusion inside the **greedy** decode: a flat log-prob bonus
  (`defaultBoost = 4.5`, weights above `maxBoost` fall back to it) goes to
  tokens that extend a partially matched term. The match runs through a trie
  of term pieces, and only the joint's top-64 can win. No beam is involved.
- **The bias header's own caveat**
  (`ASR/Parakeet/Streaming/Nemotron/NemotronVocabularyBias.swift`): "once a
  boosted token wins it is committed — there is no beam to recover an
  over-fire."
- **Changing the list:** `setCustomVocabulary` only stores the list, and
  `TdtDecoderV3.decodeWithTimings` builds the bias again on every decode.
  The list can therefore change before each utterance without reloading
  anything. The doc comment says to set it "before transcribing, not during".
- **Size and term limits:** terms need at least 3 letters and a positive
  weight (`isUsable`). The bias header says the per-step cost depends on the
  live partial matches, not on the vocabulary size. I found no hard cap on
  the number of terms.
- **Released:** yes, in 0.18.7. But it applies only to v3-family models
  (`AsrModelVersion.isV3Family`: v3, redux, ultra, phonon2, phonon25, bark3,
  bark3Clean), which would mean changing our final model (D28).

**2. Post-decode CTC rescoring: available for v2, with an extra model.**

- **API:** `VocabularyBoostingSession`
  (`ASR/Parakeet/SlidingWindow/CustomVocabulary/VocabularyBoostingSession.swift`).
  Its public methods are `init(vocabulary:ctcModels:config:thresholds:)` and
  `rescore(text:tokenTimings:audioSamples:) -> VocabularyRescorer.RescoreOutput?`.
  The type is engine-independent. It needs the transcript, the token timings
  (we already get them from `ASRResult.tokenTimings`) and the audio.
- **How it works:** a separate CTC model (Parakeet CTC 110M, or the CTC 0.6B
  variant, `CtcModelVariant` in `WordSpotting/CtcModels.swift`) runs on the
  audio. A dynamic-programming keyword spotter scores each term against the
  CTC log-probabilities (`WordSpotting/CtcDPAlgorithm.swift`). Then
  `VocabularyRescorer.ctcTokenRescore` swaps transcript spans for a term when
  string similarity and acoustic score both pass. It also returns
  `detectedTerms`.
- **Category:** vocabulary-constrained rescoring after greedy decoding. It is
  not a beam search and not shallow fusion.
- **Compatibility:** `Documentation/ASR/CustomVocabulary.md` says "Approach 2
  (Separate CTC Encoder) … Works with any TDT model (TDT-CTC-110M, Parakeet
  TDT 0.6B v2/v3)" and marks it "Stable".
- **Cost:** the CTC model is an extra download and must be loaded. The doc
  gives "97.5MB Parakeet CTC 110M encoder", peak memory "~130 MB" against
  "~66 MB" without it (measured by them on iPhone 17 Pro), and RTFx 25.98 on
  their earnings benchmark. **Not measured by us.**
  - To change the Final, the CTC pass must run before the Final is sent, so
    it adds to key-up-to-final. The cost is one CTC encoder pass over the
    utterance plus the dynamic programming. Unmeasured.
  - Alternatively, it could run after the Final as a "detected terms" signal,
    without changing the Final.
- **Changing the list per utterance:** create a new `VocabularyBoostingSession`
  with the already loaded `CtcModels`; the models do not reload. Each `init`
  reads `tokenizer.json` again (`CtcTokenizer.load(from:)`) when terms are
  not pre-tokenized, and builds a new rescorer. That init cost is unmeasured.
  To avoid the file read, pre-tokenize the terms (`ctcTokenIds`) once.
- **Size:** `ContextBiasingConstants.rescorerConfig(forVocabSize:)` tightens
  the similarity threshold above 10 terms (0.50, then 0.55) and above 100
  terms (0.60). The tuning comments cite tests up to "~670 terms/file". I
  found no hard cap. Terms shorter than `minTermLength` (3) are skipped.
- **Released:** yes, in 0.18.7.
- **License of the CTC 110M Core ML repo**
  (`FluidInference/parakeet-ctc-110m-coreml`): the card says `cc-by-4.0`,
  base model `nvidia/parakeet-tdt_ctc-110m`. Unverified against upstream, so
  MODELS.md would need an entry before use.

**3. N-best and token scores.** `TdtDecoderV2` with `JointDecision` gives one
hypothesis. `TokenTiming.confidence` gives a per-token probability, from
`token_prob`, which we already receive. There is no n-best and no beam search
for TDT in 0.18.7: no search for "beam" matches under
`ASR/Parakeet/SlidingWindow/TDT`.

### Streaming model (EOU 120M)

- **No API:** `ASR/Parakeet/Streaming/EOU/StreamingEouAsrManager.swift` has no
  vocabulary, bias or top-K code. A search for vocab, bias, boost, beam or
  topk finds only the tokenizer load.
- **A route exists through the logits:** its Core ML joint does output
  `top_k_ids` and `top_k_logits` (64). The same greedy shallow fusion
  (`NemotronVocabularyBias.pick`) could be applied in its decode loop. That
  needs a change to FluidAudio's source (a fork or an upstream contribution).
  It is not in any release.
- **What it would affect:** the partials only, which decide what PREPARE may
  do early.

## (b) ONNX path: sherpa-onnx and onnxruntime

### Final model (Parakeet TDT 0.6B v2, `sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-*` exports)

- **Hotwords for NeMo transducers, TDT included:** added by PR #3077, "Add
  modified beam search and hotwords support for NeMo transducer models",
  merged 2026-02-05. `CHANGELOG.md` lists it under **1.12.24**. It added
  `sherpa-onnx/csrc/offline-transducer-modified-beam-search-nemo-decoder.{h,cc}`
  (`OfflineTransducerModifiedBeamSearchNeMoDecoder`), with frame skipping
  driven by TDT durations. Its test command uses
  `sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8`.
- **Bugs after the first release:**
  - 1.13.1 has "Fix bugs in NeMo transducer modified beam search (#3589)",
    merged 2026-05-08.
  - Issue #3267, "modified_beam_search with NeMo TDT (Parakeet) hallucinates
    or returns empty text ~20% of the time; greedy_search works", is closed.
  - PR #3657, which also targets it, is **still open**.
  - Whether #3589 fully fixed #3267 is unverified.
- **Form:** a context graph (an Aho-Corasick automaton) inside **modified beam
  search**. Each matched token gets a boost (`hotwords_score`, default 1.5),
  and each line can set its own score (`WORD :3.5`). English needs
  `modeling_unit=bpe` and a `bpe_vocab`. The docs say: "Only transducer models
  support hotwords … you have to change the decoding method to
  `modified_beam_search`. The default decoding method `greedy_search` does not
  support hotwords" (https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html).
  `python/sherpa_onnx/offline_recognizer.py` raises an error when
  `hotwords_file` is used with any other decoding method.
- **Beam versus greedy:** beam search is required, and we decode greedily.
  - Latency on TDT 0.6B v2: unmeasured.
  - The only primary figure I found is in PR #3895, for a streaming Nemotron
    0.6B model, not our model: "Wall cost ~1.1× greedy … the encoder
    dominates", at beam 4. The same PR reports that the direct port showed a
    deletion bias (WER 35.8% against greedy's 23.2% on a 2-minute clip) until
    hypotheses were recombined. It says the offline decoder "has the same
    latent pruning bias". Whether that was later fixed offline is unverified.
- **Changing the list per utterance:** yes, without reloading.
  `OfflineRecognizer` can create a stream with its own hotwords, added in
  1.10.44 ("OfflineRecognizer supports create stream with hotwords (#1833)").
  Hotwords can also come from a buffer instead of a file (1.10.25, #1339).
- **Size limit:** none documented that I found (unverified). The automaton's
  cost grows with the number of tokens in the list.
- **N-best and token scores:** #3077 added `ys_log_probs` (per-token
  log-probabilities) to the output, and 2.0.4 exposes it in Rust (#4404). I
  found no n-best list in the offline result (unverified).

### Streaming model (`parakeet_realtime_eou_120m-v1`)

- **No release supports it.** Issue #2805, "add support for
  nvidia/parakeet_realtime_eou_120m-v1", is **open**. Its comments describe
  failed exports and decoder patches. No changelog entry mentions the model.
- **Streaming hotwords exist for other models:** they were added to streaming
  NeMo transducers by PR #3895, released in **2.0.0**, with per-stream lists
  through `CreateStream(hotwords)`. That would apply to this model only after
  sherpa-onnx supports it.
- **Community ONNX exports exist** (for example
  `imbcmdth/parakeet-realtime-eou-120m-onnx`, which runs greedy RNN-T decoding
  inside the graph, and `altunenes/parakeet-rs`). None provides biasing that
  I found.
- **ONNX Runtime alone:** onnxruntime has no decoder. Biasing would be our own
  decode loop over joint logits, like the Core ML route.

## The cheapest route for Reflex

Ranked by what it costs us. None of these is built.

| # | Route | What it needs | Effect on latency |
|---|---|---|---|
| 1 | **Text-level fuzzy matching of low-confidence words** against the current on-screen and project terms, using `TokenTiming.confidence`, which the helper already has | No model, no runtime change. The list changes freely. | None on the final; runs on the Final's text. Not acoustic: it can only fix near-misses in spelling. |
| 2 | **FluidAudio CTC rescoring** (`VocabularyBoostingSession`) on the final model's output | The Parakeet CTC 110M Core ML model (extra download, license check), plus about 64 MB of memory by their docs | One extra encoder pass per utterance before the Final. Unmeasured. Can run after the Final instead, as a detection signal only. |
| 3 | **Greedy shallow fusion on the streaming model's top-64 logits**, porting `NemotronVocabularyBias` into the EOU decode loop | A change to FluidAudio source (fork), our own maintenance | Probably small (a trie lookup per step), unmeasured. Biases partials only. |
| 4 | **Switch the final model to a v3-family TDT** to get the built-in `setCustomVocabulary` | A model change against D28, a new benchmark, and a check of English accuracy | Greedy, no beam. Unmeasured. |
| 5 | **Our own beam search or n-best for v2**, using the unused `RNNTJoint.mlmodelc` (full log-softmax, 1030 outputs) | Download that file, write a TDT beam decoder in the helper, check it matches greedy | Beam cost unmeasured. |
| 6 | **Move to sherpa-onnx** for the final model, with hotwords and modified beam search | ONNX Runtime on the CPU instead of Core ML on the Neural Engine. A reported TDT beam hallucination bug (PR #3657 still open). | Beam cost on this model unmeasured. |

Neither runtime exposes an n-best list for our models as we use them. Both
expose per-token scores: FluidAudio's `TokenTiming.confidence`, and
sherpa-onnx's `ys_log_probs` (beam search only).
