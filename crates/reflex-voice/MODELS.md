# Speech model survey for reflex-voice

Checked on 2026-12-15 against the Hugging Face model API
(`https://huggingface.co/api/models/<repo>`), each model card (repository
`README.md`), GitHub (`gh api`) and the license pages linked below. Sizes are the
byte counts the Hugging Face API reports for the files. "Gated" is the API's
`gated` field. Revisions are the repository commit at the time of the check.

Nothing here is legal advice. The commercial-use flags at the end are a first
pass by an engineer and **need a check by a human, ideally counsel**, before
Reflex ships.

## The four options the human named

### 1. `nvidia/parakeet_realtime_eou_120m-v1` (streaming partials and end of utterance)

| | |
|---|---|
| Repository | https://huggingface.co/nvidia/parakeet_realtime_eou_120m-v1 (exists under exactly this name) |
| Revision checked | `a7e2b4629593dce0ec19f600e00e9904353fda2d` (last modified 2025-12-03) |
| Gated | No. Weights download without login. |
| Files | `parakeet_realtime_eou_120m-v1.nemo`, 460,062,720 bytes (NeMo format only; NVIDIA publishes no Core ML or ONNX build) |
| Size | 120M parameters; cache-aware streaming FastConformer, 17 layers, RNNT decoder |
| License on card | `license: other`, `license_name: nvidia-open-model-license`, linked to the NVIDIA Open Model License. Card text: "This model is ready for commercial/non-commercial use." |
| What it does | English only, no punctuation or capitalization. Emits an `<EOU>` token at the end of each utterance. The card states 80 to 160 ms latency, and EOU latency p50 160 ms, p90 280 ms, p95 320 ms on TTS audio with 3 s of appended silence (NVIDIA's numbers, not measured here). |
| Runtime on card | NeMo 2.5.3+, NVIDIA GPUs, Linux. Nothing about Apple hardware. |

### 2. NVIDIA Parakeet TDT 0.6B v2 (final transcript)

| | |
|---|---|
| Repository | https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2 |
| Revision checked | `c00e38779b028d48624b08ab3d9909952db43901` (last modified 2026-11-19) |
| Gated | No |
| Files | `parakeet-tdt-0.6b-v2.nemo`, 2,472,222,720 bytes |
| Size | 600M parameters, FastConformer-TDT, English, punctuation and capitalization |
| License on card | `cc-by-4.0`. Card text: "GOVERNING TERMS: Use of this model is governed by the CC-BY-4.0 license." and "This model is ready for commercial/non-commercial use." |
| Note | A newer `nvidia/parakeet-tdt-0.6b-v3` (CC BY 4.0, 25 languages) exists. The human named v2, so v2 is what is benchmarked. |

### 3. "Parakeet Unified 0.6B"

| | |
|---|---|
| Repository | https://huggingface.co/nvidia/parakeet-unified-en-0.6b. "Parakeet Unified 0.6B" is not a repository id; this is the model it refers to. |
| Revision checked | `fe53cd885760c96b6a5f51a0bfd362cb4584a98b` (last modified 2026-06-09; release date on the card 2026-04-07) |
| Gated | No |
| Files | `parakeet-unified-en-0.6b.nemo`, 2,474,055,680 bytes |
| Size | 600M parameters, 24-layer FastConformer encoder, RNNT decoder. One checkpoint for offline and streaming; streaming latency selectable from 2080 ms down to 160 ms in 80 ms steps. Punctuation and capitalization. |
| License on card | `license: other`, `nvidia-open-model-license`. Card text: "Governing Terms: Use of the model is governed by the NVIDIA Open Model License Agreement." and "ready for commercial/non-commercial use." |
| Note | The card says the current pipeline supports only buffered streaming (left context recomputed for each chunk), which "can be longer than cache-aware streaming". |

### 4. Moonshine v2 Medium

| | |
|---|---|
| Name | "Moonshine v2" is the paper name (arXiv 2602.12241, "Moonshine v2: Ergodic Streaming Encoder ASR for Latency-Critical Speech Applications", 2026-02-12) of the family Moonshine AI ships as **Moonshine Streaming**. Medium: 245M parameters, English. |
| Weights on Hugging Face | https://huggingface.co/moonshine-ai/moonshine-streaming-medium, revision `57b843633a8c183cadf6699ffa761377a933a866` (last modified 2026-02-11). Not gated. `model.safetensors` 1,063,634,564 bytes (Transformers format, no ONNX in this repository). |
| ONNX build used | The official runtime does not use the Hugging Face files. Its model catalog (`core/moonshine-model-catalog.cpp` in https://github.com/moonshine-ai/moonshine, release v0.1.6) downloads quantized ONNX Runtime `.ort` files from `https://download.moonshine.ai/model/medium-streaming-en/quantized_26_11_02/`: `adapter.ort` 3,651,256, `cross_kv.ort` 11,643,720, `decoder_kv.ort` 147,137,432, `encoder.ort` 94,705,336, `frontend.model.ort` 28,768, `frontend.weights.ort` 11,889,512, `streaming_config.json` 513, `tokenizer.bin` 249,974 bytes (269 MB in total). These are what was benchmarked. |
| Runtime | Moonshine Voice C library, the prebuilt `moonshine-voice-macos-arm64.tar.gz` from GitHub release v0.1.6 (static `libmoonshine.a`, ONNX Runtime inside, CPU provider by default). `nm -u` shows no socket or URL-session imports in it. |
| License | Card: `license: mit`. Repository `LICENSE`: code MIT except `core/third-party`; "Moonshine models are released under the MIT License by default ... This includes all streaming speech-to-text models and all English-language models." The only non-MIT speech models are legacy non-streaming non-English ones (Moonshine Community License, non-commercial); none of them is used here. |

## Core ML conversions and the Swift runtime (what the Parakeet options run)

NVIDIA publishes the Parakeet models only as `.nemo` (PyTorch). Running them on
the Neural Engine needs a Core ML conversion. Community conversions exist, so
this package did no conversion of its own.

| Repository | Derived from | License on its card | Revision used | Files used |
|---|---|---|---|---|
| https://huggingface.co/FluidInference/parakeet-realtime-eou-120m-coreml | `nvidia/parakeet_realtime_eou_120m-v1` (card `base_model`) | NVIDIA Open Model License | `40a23f4c0b333aa17ad8c0f2ea47ec2347f2f355` | `160ms/streaming_encoder.mlmodelc`, `160ms/decoder.mlmodelc`, `160ms/joint_decision.mlmodelc`, `160ms/vocab.json` (220 MB on disk) |
| https://huggingface.co/FluidInference/parakeet-tdt-0.6b-v2-coreml | `nvidia/parakeet-tdt-0.6b-v2` | CC BY 4.0 | `ee09c569f73759e6d44c9bd16766f477b2b36d39` | `Preprocessor.mlmodelc`, `Encoder.mlmodelc`, `Decoder.mlmodelc`, `JointDecision.mlmodelc`, `RNNTJoint.mlmodelc` (3.4 MB, full joint log-probabilities, for scoring phrases), `parakeet_vocab.json` (451 MB on disk) |
| https://huggingface.co/FluidInference/parakeet-unified-en-0.6b-coreml | `nvidia/parakeet-unified-en-0.6b` | **CC BY 4.0 on the card, but the upstream model is under the NVIDIA Open Model License** (see flags) | `d32e972dd4315f1dc3f6be28fb2aab0ab3e80358` | `parakeet_unified_encoder_streaming_70_2_2_int8.mlmodelc`, `parakeet_unified_decoder.mlmodelc`, `parakeet_unified_joint_decision_single_step.mlmodelc`, `vocab.json`, `metadata.json` (595 MB on disk) |

All three are ungated. The full repositories are larger (EOU 1.3 GB with every
chunk size and the `.mlpackage` copies; TDT v2 2.6 GB; Unified 11.2 GB with
every latency tier in fp16 and int8). `scripts/download-models.sh` fetches only
the files above, pinned to the revisions above. Total download for all four
options: about 1.5 GB.

Other conversions seen and not used (licenses not reviewed):
`aufklarer/Parakeet-EOU-120M-CoreML-INT8`,
`OpenVoiceOS-Model-Exports/parakeet-rnnt-120m-eou-coreml*`,
`BuilderHelm/Parakeet-Unified-EN-0.6B-CoreML`,
`OpenVoiceOS-Model-Exports/parakeet-unified-en-0.6b-coreml*`,
`DictionLabs/parakeet-tdt-0.6b-v2-coreml`, MLX ports under `mlx-community/`,
and many GGUF ports.

Swift runtime: **FluidAudio**, https://github.com/FluidInference/FluidAudio,
Apache-2.0, tag `v0.18.7` (commit `a4a2679591e9c9c2fa73c417f60c5cdc1930bdfb`,
pinned in `swift/Package.resolved`). SwiftPM also fetches a prebuilt binary
target, `NemoTextProcessing.xcframework` from
https://github.com/FluidInference/text-processing-rs (Apache-2.0), at build time.
FluidAudio contains Hugging Face download code and links CFNetwork; the shim
never calls that code and loads only from local directories. Every smoke run
was done under `sandbox-exec` with all network operations denied, and each one
completed (see BENCHMARK.md).

## Commercial-use flags (NEEDS A HUMAN OR LEGAL CHECK)

None of the four models is gated, and every card says commercial use is allowed.
Nothing found **blocks** commercial use outright. These conditions and open
questions apply:

1. **NVIDIA Open Model License** (EOU 120M, Unified 0.6B; version of
   2025-10-24, read on 2026-12-15 at
   https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/):
   - Commercial use and derivative models are allowed; NVIDIA claims no rights
     in outputs.
   - **Redistribution duty.** If Reflex ships the model, or a Core ML
     conversion (a "Derivative Model"), it must give recipients a copy of the
     agreement and include a "Notice" text file with: "Licensed by NVIDIA
     Corporation under the NVIDIA Open Model License". Check whether the duty
     changes if each user downloads the weights themselves.
   - **Termination triggers.** Rights end automatically if you sue anyone
     claiming the model infringes copyright or patents, or if you bypass or
     weaken a "Guardrail" in the model without an equivalent one.
   - **AI ethics clause.** Use must be consistent with NVIDIA's Trustworthy AI
     terms (https://www.nvidia.com/en-us/agreements/trustworthy-ai/terms/),
     which were not read in this pass.
   - **NVIDIA may update the agreement** "to comply with legal and regulatory
     requirements"; you must comply or stop using the model.
   - You indemnify NVIDIA for third-party claims arising from your use or
     distribution; Delaware law, Santa Clara courts; export-control compliance;
     revocable as stated in section 2.1.
2. **CC BY 4.0** (TDT 0.6B v2): commercial use, modification and redistribution
   allowed. **Attribution is required** when the model, or its Core ML
   conversion (an adapted work), is shared: credit NVIDIA, link the license,
   say whether it was modified. Output transcripts are not the licensed
   material. No extra restrictions may be put on recipients of the weights.
3. **License mismatch on the Unified Core ML conversion.** The
   `FluidInference/parakeet-unified-en-0.6b-coreml` card declares CC BY 4.0,
   but it derives from `nvidia/parakeet-unified-en-0.6b`, which is under the
   NVIDIA Open Model License. A converter cannot relax NVIDIA's terms, so treat
   it as NVIDIA Open Model License (plus anything FluidInference adds). The EOU
   conversion's card correctly keeps the NVIDIA license.
4. **Moonshine** (MIT): only the copyright and permission notice must be kept in
   copies. The weights used come from Moonshine's CDN, not from Hugging Face;
   the repository `LICENSE` covers "all streaming speech-to-text models". The
   `core/third-party` code inside `libmoonshine.a` (ONNX Runtime and others) has
   its own licenses, not reviewed here.
5. **FluidAudio and NemoTextProcessing** (Apache-2.0): keep the license and any
   NOTICE files when shipping the helper binary.
6. **Not checked:** training-data provenance claims on the cards; the
   Trustworthy AI terms; licenses of the third-party code bundled in
   `libmoonshine.a`.
