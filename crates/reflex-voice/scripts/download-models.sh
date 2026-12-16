#!/usr/bin/env bash
# Downloads the speech models for the reflex-voice benchmark.
#
# This is the only network access in reflex-voice, and it is a separate,
# explicit step: the library and the benchmark binary never download anything.
# Weights go OUTSIDE the repository, under ~/Library/Caches/Reflex/models/
# (override with REFLEX_MODELS_DIR). Nothing here is ever committed.
#
# Usage: scripts/download-models.sh [eou|tdt|unified|moonshine|all]
#
# Sources and licenses are recorded in ../MODELS.md. Read it before running.
set -euo pipefail

ROOT="${REFLEX_MODELS_DIR:-$HOME/Library/Caches/Reflex/models}"
HF="https://huggingface.co"
WHAT="${1:-all}"

fetch() { # fetch <url> <dest>
  local url="$1" dest="$2"
  if [[ -s "$dest" ]]; then return 0; fi
  mkdir -p "$(dirname "$dest")"
  echo "  $dest"
  curl -fL --retry 3 --silent --show-error -o "$dest.part" "$url"
  mv "$dest.part" "$dest"
}

# Core ML bundles (.mlmodelc) are directories; fetch each listed file.
mlmodelc() { # mlmodelc <repo> <revision> <subdir-in-repo> <bundle> <dest-dir> [has_metadata]
  local repo="$1" rev="$2" sub="$3" bundle="$4" dest="$5" meta="${6:-yes}"
  local files=(analytics/coremldata.bin coremldata.bin model.mil weights/weight.bin)
  [[ "$meta" == yes ]] && files+=(metadata.json)
  for f in "${files[@]}"; do
    fetch "$HF/$repo/resolve/$rev/${sub:+$sub/}$bundle/$f" "$dest/$bundle/$f"
  done
}

# Pinned revisions, so a later upload to the same repository cannot change
# what is benchmarked. Update deliberately and record it in MODELS.md.
EOU_REPO="FluidInference/parakeet-realtime-eou-120m-coreml"
EOU_REV="${EOU_REV:-40a23f4c0b333aa17ad8c0f2ea47ec2347f2f355}"
TDT_REPO="FluidInference/parakeet-tdt-0.6b-v2-coreml"
TDT_REV="${TDT_REV:-ee09c569f73759e6d44c9bd16766f477b2b36d39}"
UNI_REPO="FluidInference/parakeet-unified-en-0.6b-coreml"
UNI_REV="${UNI_REV:-d32e972dd4315f1dc3f6be28fb2aab0ab3e80358}"
MOON_BASE="https://download.moonshine.ai/model/medium-streaming-en/quantized_26_11_02"

eou() {
  echo "Parakeet realtime EOU 120M (Core ML, 160 ms chunks) from $EOU_REPO"
  local d="$ROOT/parakeet-eou-120m-coreml/160ms"
  for b in streaming_encoder.mlmodelc decoder.mlmodelc joint_decision.mlmodelc; do
    mlmodelc "$EOU_REPO" "$EOU_REV" 160ms "$b" "$d"
  done
  fetch "$HF/$EOU_REPO/resolve/$EOU_REV/160ms/vocab.json" "$d/vocab.json"
}

tdt() {
  echo "Parakeet TDT 0.6B v2 (Core ML) from $TDT_REPO"
  local d="$ROOT/parakeet-tdt-0.6b-v2-coreml"
  for b in Preprocessor.mlmodelc Encoder.mlmodelc Decoder.mlmodelc JointDecision.mlmodelc; do
    mlmodelc "$TDT_REPO" "$TDT_REV" "" "$b" "$d"
  done
  # Full joint log-probabilities (3.4 MB), for scoring the caller's phrases.
  mlmodelc "$TDT_REPO" "$TDT_REV" "" RNNTJoint.mlmodelc "$d" no
  fetch "$HF/$TDT_REPO/resolve/$TDT_REV/parakeet_vocab.json" "$d/parakeet_vocab.json"
}

unified() {
  echo "Parakeet Unified EN 0.6B (Core ML, int8 streaming encoder [70,2,2] = 320 ms) from $UNI_REPO"
  local d="$ROOT/parakeet-unified-en-0.6b-coreml"
  mlmodelc "$UNI_REPO" "$UNI_REV" "" parakeet_unified_encoder_streaming_70_2_2_int8.mlmodelc "$d" no
  mlmodelc "$UNI_REPO" "$UNI_REV" "" parakeet_unified_decoder.mlmodelc "$d" no
  mlmodelc "$UNI_REPO" "$UNI_REV" "" parakeet_unified_joint_decision_single_step.mlmodelc "$d" no
  fetch "$HF/$UNI_REPO/resolve/$UNI_REV/vocab.json" "$d/vocab.json"
  fetch "$HF/$UNI_REPO/resolve/$UNI_REV/metadata.json" "$d/metadata.json"
}

moonshine() {
  echo "Moonshine v2 Medium Streaming, English (ONNX Runtime .ort, quantized) from $MOON_BASE"
  local d="$ROOT/moonshine-medium-streaming-en"
  for f in adapter.ort cross_kv.ort decoder_kv.ort encoder.ort frontend.model.ort \
           frontend.weights.ort streaming_config.json tokenizer.bin; do
    fetch "$MOON_BASE/$f" "$d/$f"
  done
}

case "$WHAT" in
  eou) eou ;;
  tdt) tdt ;;
  unified) unified ;;
  moonshine) moonshine ;;
  all) eou; tdt; unified; moonshine ;;
  *) echo "usage: $0 [eou|tdt|unified|moonshine|all]" >&2; exit 2 ;;
esac
echo "Done. Models are in $ROOT"
du -sh "$ROOT"/* 2>/dev/null || true
