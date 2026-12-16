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
# Repository and revision of each file, as pinned in download-models.sh. The
# report records these and the file name, never the path.
R17="--model-repo Qwen/Qwen3-1.7B-GGUF --model-revision 90862c4b9d2787eaed51d12237eafdfe7c5f6077"
R2="--model-repo bartowski/Qwen_Qwen3.5-2B-GGUF --model-revision 7d26695454df6de5fbcce2e58681e62dae06ce43"
R4="--model-repo bartowski/Qwen_Qwen3.5-4B-GGUF --model-revision 4168f45a16a1290d65a4ec0fa312ae917a4c15d6"
RSII="--model-repo mradermacher/SII-Decision-4B-Full-GGUF --model-revision ef17512f06fc0c753f1c32128b91406b3100f4ec"

# llama.cpp prints Metal setup and file paths to stderr. Keep it outside the
# repository, show its tail with the home directory as ~ when a run fails,
# and delete it.
ERR="$(mktemp "${TMPDIR:-/tmp}/reflex-decide-bench.XXXXXX")"
trap 'rm -f "$ERR"' EXIT

run() {
  name="$1"; shift
  [ "$ONLY" != "all" ] && [ "$ONLY" != "$name" ] && return 0
  echo "== $name"
  # Print the frame statistics and the side-by-side summary only.
  if ! "$BIN" "$@" --json "$OUT/$name.json" 2>"$ERR" >"$ERR.out"; then
    tail -n 5 "$ERR" | sed "s|$HOME|~|g"
    rm -f "$ERR.out"
    return 1
  fi
  awk '/^frame /{print} /^ +unrestricted +restricted/{p=1} p&&!/^json report/{print}' "$ERR.out"
  rm -f "$ERR.out"
}

# shellcheck disable=SC2086 # the R* variables are lists of arguments
{
run fake
run qwen3-1.7b-q8-llama --runtime llama --model "$Q17" $R17
run qwen3-1.7b-q8-llama-cache --runtime llama --model "$Q17" $R17 --prefix-cache
run qwen3-1.7b-q8-llama-cpu-cache --runtime llama --model "$Q17" $R17 --prefix-cache --cpu
run qwen3-1.7b-q8-candle --runtime candle --model "$Q17" $R17 --tokenizer "$TOK17"
run qwen3.5-2b-q4km-llama --runtime llama --model "$Q2" $R2
run qwen3.5-2b-q4km-llama-cache --runtime llama --model "$Q2" $R2 --prefix-cache
run qwen3.5-2b-q4km-llama-cache-slot --runtime llama --model "$Q2" $R2 --prefix-cache --style slot
run qwen3.5-4b-q4km-llama --runtime llama --model "$Q4" $R4
run qwen3.5-4b-q4km-llama-cache --runtime llama --model "$Q4" $R4 --prefix-cache
run sii-4b-q4km-llama-slot --runtime llama --model "$SII" $RSII --style slot
run sii-4b-q4km-llama-cache-slot --runtime llama --model "$SII" $RSII --prefix-cache --style slot
run sii-4b-q4km-llama-cache-letter --runtime llama --model "$SII" $RSII --prefix-cache --style letter
}
# Nothing written may hold the home directory.
if grep -rl "$HOME" "$OUT"; then
  echo "error: a result file holds the home directory" >&2
  exit 1
fi
