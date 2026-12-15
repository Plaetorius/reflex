#!/bin/sh
# Downloads the weights benchmarked by WP5 into a cache directory OUTSIDE the
# repository. Never commit these files.
#
# Every file is pinned to a Hub revision and checked against its SHA-256.
# All repositories are public and ungated (no login, no license click-through),
# all Apache-2.0. Total download: about 9.3 GB.
#
#   sh crates/reflex-decide/scripts/download-models.sh            # everything
#   sh crates/reflex-decide/scripts/download-models.sh qwen3-1.7b # one model
#
# REFLEX_MODEL_DIR overrides the target directory.
set -eu

DIR="${REFLEX_MODEL_DIR:-$HOME/Library/Caches/Reflex/models/decide}"
ONLY="${1:-all}"
mkdir -p "$DIR"

# name | repo | revision | file | sha256
MODELS="
qwen3-1.7b|Qwen/Qwen3-1.7B-GGUF|90862c4b9d2787eaed51d12237eafdfe7c5f6077|Qwen3-1.7B-Q8_0.gguf|061b54daade076b5d3362dac252678d17da8c68f07560be70818cace6590cb1a
qwen3-1.7b|Qwen/Qwen3-1.7B|70d244cc86ccca08cf5af4e1e306ecf908b1ad5e|tokenizer.json|aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4
qwen3.5-2b|bartowski/Qwen_Qwen3.5-2B-GGUF|7d26695454df6de5fbcce2e58681e62dae06ce43|Qwen_Qwen3.5-2B-Q4_K_M.gguf|57a1085840f497d764a7fc5d346922dbde961efb54cc792ea81d694fd846a1d8
qwen3.5-4b|bartowski/Qwen_Qwen3.5-4B-GGUF|4168f45a16a1290d65a4ec0fa312ae917a4c15d6|Qwen_Qwen3.5-4B-Q4_K_M.gguf|13c16f426047e2de38cd075bdade4a7bcbc8c774384876f677740cda65f8a983
sii-decision-4b|mradermacher/SII-Decision-4B-Full-GGUF|ef17512f06fc0c753f1c32128b91406b3100f4ec|SII-Decision-4B-Full.Q4_K_M.gguf|209b38b068b2c562616d753ca185a7530e7a4207cb07811204e7e97e18c2bda0
"

echo "$MODELS" | while IFS='|' read -r name repo rev file sha; do
  [ -z "$name" ] && continue
  [ "$ONLY" != "all" ] && [ "$ONLY" != "$name" ] && continue
  mkdir -p "$DIR/$name"
  out="$DIR/$name/$file"
  if [ -f "$out" ] && [ "$(shasum -a 256 "$out" | cut -d' ' -f1)" = "$sha" ]; then
    echo "ok (cached) $out"
    continue
  fi
  echo "downloading $repo@$rev/$file"
  curl -fL --progress-bar --retry 3 -C - -o "$out.part" "https://huggingface.co/$repo/resolve/$rev/$file"
  got="$(shasum -a 256 "$out.part" | cut -d' ' -f1)"
  if [ "$got" != "$sha" ]; then
    echo "SHA-256 mismatch for $file: got $got, want $sha" >&2
    exit 1
  fi
  mv "$out.part" "$out"
  echo "ok $out"
done
