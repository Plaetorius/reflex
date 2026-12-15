#!/bin/sh
# Runs the WP5 benchmark matrix: every (runtime, model, prompt style, prefix
# cache) pair, on the question set built into the crate, each twice:
# unrestricted and restricted to the verb frame. Writes one JSON report per
# run to crates/reflex-decide/results/ (the restricted run is nested under
# "restricted"). Needs the weights from
# scripts/download-models.sh. Run from the workspace root.
#
#   sh crates/reflex-decide/scripts/run-benchmarks.sh          # all runs
#   sh crates/reflex-decide/scripts/run-benchmarks.sh qwen3-1.7b-llama  # one
set -eu

M="${REFLEX_MODEL_DIR:-$HOME/Library/Caches/Reflex/models/decide}"
OUT=crates/reflex-decide/results
ONLY="${1:-all}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/reflex-decide}"
mkdir -p "$OUT"

cargo build --release -p reflex-decide --features llama,candle --bin reflex-decide-bench
BIN="$CARGO_TARGET_DIR/release/reflex-decide-bench"

Q17="$M/qwen3-1.7b/Qwen3-1.7B-Q8_0.gguf"
TOK17="$M/qwen3-1.7b/tokenizer.json"
Q2="$M/qwen3.5-2b/Qwen_Qwen3.5-2B-Q4_K_M.gguf"
Q4="$M/qwen3.5-4b/Qwen_Qwen3.5-4B-Q4_K_M.gguf"
SII="$M/sii-decision-4b/SII-Decision-4B-Full.Q4_K_M.gguf"

run() {
  name="$1"; shift
  [ "$ONLY" != "all" ] && [ "$ONLY" != "$name" ] && return 0
  echo "== $name"
  # llama.cpp prints Metal setup to stderr; keep it out of the table.
  # Print the frame statistics and the side-by-side summary only.
  "$BIN" "$@" --json "$OUT/$name.json" 2>"$OUT/.$name.stderr" \
    | awk '/^frame /{print} /^ +unrestricted +restricted/{p=1} p&&!/^json report/{print}'
  rm -f "$OUT/.$name.stderr"
}

run fake
run qwen3-1.7b-q8-llama --runtime llama --model "$Q17"
run qwen3-1.7b-q8-llama-cache --runtime llama --model "$Q17" --prefix-cache
run qwen3-1.7b-q8-llama-cpu-cache --runtime llama --model "$Q17" --prefix-cache --cpu
run qwen3-1.7b-q8-candle --runtime candle --model "$Q17" --tokenizer "$TOK17"
run qwen3.5-2b-q4km-llama --runtime llama --model "$Q2"
run qwen3.5-2b-q4km-llama-cache --runtime llama --model "$Q2" --prefix-cache
run qwen3.5-2b-q4km-llama-cache-slot --runtime llama --model "$Q2" --prefix-cache --style slot
run qwen3.5-4b-q4km-llama --runtime llama --model "$Q4"
run qwen3.5-4b-q4km-llama-cache --runtime llama --model "$Q4" --prefix-cache
run sii-4b-q4km-llama-slot --runtime llama --model "$SII" --style slot
run sii-4b-q4km-llama-cache-slot --runtime llama --model "$SII" --prefix-cache --style slot
run sii-4b-q4km-llama-cache-letter --runtime llama --model "$SII" --prefix-cache --style letter
