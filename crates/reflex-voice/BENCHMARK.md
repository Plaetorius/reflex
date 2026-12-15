# reflex-voice speech benchmark

The first task of WP11: on this Mac, compare three speech-to-text options on 100
spoken commands of the kind Reflex targets, then pick by the numbers. The
decision is **open**. It is made from the human's own recordings, not from
anything in this file. The rule from the specification: keep the two-model setup
unless another option wins on trigger exact match and latency together.

| Option | Models | Runs where |
|---|---|---|
| `two-model` | Partials and end of utterance from `nvidia/parakeet_realtime_eou_120m-v1` (Core ML, 160 ms chunks). Each final from Parakeet TDT 0.6B v2 (Core ML), run on the whole segment once the end-of-utterance token fires or the key is released. | Swift helper `reflex-voice-coreml`, FluidAudio 0.18.7, Core ML asked for CPU + Neural Engine |
| `unified` | Parakeet Unified 0.6B streaming encoder [70,2,2] int8 (320 ms tier). Partials and final come from one streaming session, flushed at key up. | Same helper |
| `moonshine` | Moonshine v2 Medium Streaming, quantized `.ort` | In-process, Moonshine Voice C library v0.1.6, ONNX Runtime CPU |
| `fake` | Scripted, no model | For tests and dry runs |

Model sources, revisions and licenses are in [MODELS.md](MODELS.md).

## What the human does

From the workspace root. Models, the helper and the Moonshine library are
already in place on this Mac; the first three steps are only needed on a fresh
machine.

```sh
# 1. models (outside the repo, ~/Library/Caches/Reflex/models, about 1.5 GB)
crates/reflex-voice/scripts/download-models.sh all

# 2. the Core ML helper
swift build -c release --package-path crates/reflex-voice/swift --scratch-path target/reflex-voice/swift

# 3. the Moonshine library
mkdir -p ~/Library/Caches/Reflex/src/moonshine-voice && cd ~/Library/Caches/Reflex/src/moonshine-voice \
  && gh release download v0.1.6 -R moonshine-ai/moonshine -p moonshine-voice-macos-arm64.tar.gz \
  && tar xzf moonshine-voice-macos-arm64.tar.gz && cd -

# 4. the benchmark binary, with microphone and Moonshine support
CARGO_TARGET_DIR=target/reflex-voice cargo build --release -p reflex-voice --features record,moonshine
B=target/reflex-voice/release/reflex-voice-bench

# 5. record the 100 commands
$B record
```

Recording:

- Each command is shown in turn. Press Enter, say it the way you would say it
  to your Mac, then press Enter. The microphone is open only between the two
  presses.
- After each take the tool shows its length, its peak level and where it found
  speech. Enter keeps the take, `r` records it again, `q` stops.
- It is resumable: run `$B record` again to continue. `$B record --only c012,c040`
  re-records chosen commands.
- Audio goes to `~/Library/Application Support/Reflex/voice-bench/` (16 kHz
  mono WAV per command plus `manifest.jsonl`). `--out DIR` picks another place.
  The tool refuses a directory inside the repository. Never commit audio.
- The terminal needs microphone permission. If the take is pure digital
  silence, the tool stops and explains how to grant it (System Settings >
  Privacy & Security > Microphone, then restart the terminal).

```sh
# 6. run each option over the recordings, in real time, and compare
A="$HOME/Library/Application Support/Reflex/voice-bench"
R="$HOME/Library/Caches/Reflex/voice-bench-results"; mkdir -p "$R"
for o in two-model unified moonshine; do $B run --audio "$A" --option $o --out "$R/$o.json"; done
$B compare "$R/two-model.json" "$R/unified.json" "$R/moonshine.json"

# optional: how the end-of-utterance silence window changes two-model
for d in 0 320 1280; do $B run --audio "$A" --option two-model --eou-debounce-ms $d --out "$R/two-model-eou$d.json"; done
```

Each run takes about the length of the audio, roughly 5 minutes for 100
commands. Results hold transcripts of your voice, so keep them outside the
repository too.

## How a run works

- Each WAV is read as 16 kHz mono. `begin` (key down) is called, then the audio
  is pushed in **80 ms chunks** (`--chunk-ms`). Chunk k is pushed at
  `t0 + (k+1) x 80 ms`, the moment a live microphone would have delivered it.
  `--speed 1.0` (the default) is real time; latencies are only meaningful at
  1.0. After the last chunk, `end` (key up) is called and events are read until
  the option says it is done.
- Every event is stamped when the benchmark process receives it. For the Core ML
  options this includes the pipe to the helper (measured at about 10 to 40 ms
  including compute, see the findings below).
- **Start and end of speech** come from an energy detector on the recording.
  It uses 20 ms frames. The noise floor is the 10th percentile of frame
  levels. A frame is speech when it is at least 12 dB above the floor and at
  least -50 dBFS. Speech starts at the first run of 3 speech frames (60 ms) and
  ends at the end of the last speech frame.

## Metrics

Per utterance (in `RESULTS.utterances.jsonl`, one line per recording, with every
partial, end-of-utterance and final and its time) and per option (in
`RESULTS.json` and the table):

| Metric | Definition |
|---|---|
| WER (corpus) | Word edits (substitutions + deletions + insertions, minimum edit distance) summed over all utterances / reference words summed. The hypothesis is all finals of the utterance joined. |
| WER (mean per utterance) | Mean of per-utterance WER |
| Trigger exact match (final) | Share of utterances whose final contains the trigger phrase as a contiguous run of whole words, after normalization |
| Trigger exact match (any partial) | Same, for any partial. This is what tier 1 sees. |
| Sentence exact match | Final equals the whole reference after normalization |
| EOU before key up | Share where the first end-of-utterance event came before key up, meaning the model's own detection fired |
| Split into >1 final | Share with more than one non-empty final, meaning end of utterance fired inside the command |
| First partial | First non-empty partial minus start of speech, p50 and p95 |
| Trigger in partial | First partial containing the trigger minus start of speech |
| Speech end to final | Last final minus end of speech. Includes however long the key is held after the last word. |
| Key up to final | Last final minus key up: how long the option takes to finish once the key is released. Negative when the final came before key up. |
| Model load | Wall time to load the models. The first load after install also compiles for the Neural Engine and is much slower. |
| Peak footprint / peak RSS | Of the process running the models (the helper for the Core ML options, the benchmark itself for Moonshine), since it started, load included. Footprint is what Activity Monitor shows as Memory. Core ML weights are memory-mapped files, so footprint can be far below RSS. |
| CPU s, avg CPU % | User + system CPU seconds of that process during the run, load excluded, and that divided by wall time (100% = one core). Neural Engine time is not CPU time. |

**Normalization** before any comparison:

1. Lowercase.
2. Fold common Latin accents (Zoë -> zoe).
3. Delete apostrophes (don't -> dont); contractions are not expanded.
4. `&` becomes `and`, `%` becomes `percent`.
5. Every other non-alphanumeric character becomes a space.
6. Whole numbers 0 to 999 are written as words (2 -> two).

**Percentiles** use the nearest-rank method (sorted, value at rank
ceil(p/100 x n)).

**The commands** are in `bench/commands.txt`, one per line. The trigger phrase is
marked inline with brackets, e.g. `[open Slack] and message Jack`.

## Which options run today

All three run end to end on the synthetic set, under `sandbox-exec` with all
network operations denied, so none of them reaches the network at runtime.
`record` builds and passes clippy but **has not been run against a microphone**.
The worker cannot speak and must not answer the macOS permission prompt.

## Smoke test

> **Synthetic speech, smoke test only — not the benchmark, must not be used to pick a winner.**

Audio: 10 of the commands spoken by macOS `say -v Samantha`, with 300 ms of
silence before and 500 ms after. Apple M4, macOS 27.2, 2026-12-15. Core ML
model cache warm.

```sh
B=target/reflex-voice/release/reflex-voice-bench
$B synth --out ~/Library/Caches/Reflex/voice-bench-synthetic --count 10
for o in two-model unified moonshine; do
  sandbox-exec -p '(version 1)(allow default)(deny network*)' \
    $B run --audio ~/Library/Caches/Reflex/voice-bench-synthetic --option $o \
    --out ~/Library/Caches/Reflex/voice-bench-results/smoke-$o.json
done
```

| synthetic speech, smoke test only | two-model | unified | moonshine |
|---|---|---|---|
| WER (corpus) | 12.5% | 12.5% | 15.6% |
| trigger exact match (final) | 70% | 70% | 80% |
| trigger exact match (any partial) | 60% | 70% | 80% |
| sentence exact match | 60% | 60% | 70% |
| EOU before key up | 0% | 0% | 100% |
| split into >1 final | 0% | 0% | 0% |
| first partial p50 / p95 ms | 448 / 677 | 843 / 852 | 961 / 1357 |
| trigger in partial p50 / p95 ms | 995 / 1483 | 1164 / 1651 | 1794 / 2046 |
| speech end to final p50 / p95 ms | 777 / 812 | 733 / 753 | 748 / 1055 |
| key up to final p50 / p95 ms | 62 / 110 | 14 / 35 | 0 / 0 |
| model load ms (warm cache) | 256 | 119 | 820 |
| peak footprint / RSS MiB | 73 / 112 | 41 / 57 | 608 / 869 |
| CPU s / avg CPU % | 1.47 / 6.8 | 0.61 / 2.9 | 16.46 / 75.7 |

The first ever load, with a cold Core ML cache, was slower: 21.7 s for
two-model and 9.5 s for unified, with RSS of 512 and 627 MiB. Example errors on
all options: "Niamh" heard as "Neve"/"Nev", "Wei" as "way", "Zoë" as "Zada".

### Finding 1: where time to first partial goes

> **Synthetic speech, smoke test only — not the benchmark, must not be used to pick a winner.**

The helper sends a diagnostic line before each partial: audio received so far,
compute time of the step, and where FluidAudio aligned its tokens in the audio.
Breakdown of the two-model first partial, medians over the 10 commands:

```sh
$B run --audio ~/Library/Caches/Reflex/voice-bench-synthetic --option two-model \
  --out ~/Library/Caches/Reflex/voice-bench-results/diag-two-model.json
# the "traces" field of each line of diag-two-model.utterances.jsonl holds the breakdown
```

| Part | Median | What it is |
|---|---|---|
| start of speech -> frame the model aligned the first token to | 320 ms | The first subword ("op", "mess", "clos") is only emitted once enough of it has been heard; 260 to 500 ms here |
| that frame -> audio received when it was emitted | 160 ms | The model's 160 ms chunk / lookahead: the "80 to 160 ms" on the model card |
| chunk pushed -> partial received by the benchmark | 12 ms | Compute (about 8 ms) plus the pipe |

- **Mostly inherent.** The card's 80 to 160 ms is the per-frame lookahead, not
  the time from start of speech to the first word.
- **The tooling's share is small:** about 12 ms of compute plus pipe, and about
  20 ms from the 80 ms push size. `--chunk-ms 20` gave a p50 of 435 ms against
  448 ms.
- **Resolution caveat:** FluidAudio's token timestamps have 40 ms resolution
  and mark the start of the 160 ms window, so the 320/160 split may be off by up
  to 160 ms.
- **Unified, about 840 ms, is also inherent to how FluidAudio streams it.** The
  first partial always appears once 1120 ms of audio has been received (once
  660 ms). FluidAudio's buffered streaming
  (`UnifiedStreamingWindower`, [70,2,2]) runs a step every 160 ms after an
  initial 320 ms, and never decodes the last 160 ms of each window. So a word
  is decoded only about 820 ms after it starts. Compute plus pipe is 20 to
  40 ms.

### Finding 2: does the end-of-utterance token fire with a shorter debounce?

> **Synthetic speech, smoke test only — not the benchmark, must not be used to pick a winner.**

FluidAudio confirms an end of utterance only after the `<EOU>` token has fired
and then a further window of silence has passed (the "debounce", default
1280 ms). Swept with `--eou-debounce-ms N` on three sets:

```sh
$B synth --out ~/Library/Caches/Reflex/voice-bench-synthetic-tail3s --count 10 --tail-ms 3000
$B synth --out ~/Library/Caches/Reflex/voice-bench-synthetic-tail3s-noise --count 10 --tail-ms 3000 --noise-dbfs -55
for d in 0 160 320 640 1280; do
  $B run --audio <set> --option two-model --eou-debounce-ms $d --out <results>/diag-...-$d.json
done
```

| Set | Debounce | EOU before key up | Speech end -> EOU, median (min-max) |
|---|---|---|---|
| ~0.7 s held after speech | 0 / 160 ms | 1 of 10 | 451 / 620 ms |
| ~0.7 s held after speech | 320 to 1280 ms | 0 of 10 | - |
| 3 s silence after speech | 0 | 10 of 10 | 1143 ms (456-2515) |
| 3 s silence after speech | 320 ms | 10 of 10 | 1458 ms |
| 3 s silence after speech | 1280 ms | 8 of 10 | 2291 ms |
| 3 s, -55 dBFS noise | 0 | 10 of 10 | 1384 ms |

- **The debounce adds roughly its own length.** No command was split. Synthetic
  speech has no pauses, though, so the risk of cutting a real command in two is
  not measured. The "split into >1 final" rate will show it on real recordings.
- **The token itself is the main delay.** It arrives about 1.1 to 1.4 s after
  speech ends, not the 160 ms p50 on NVIDIA's card. Adding noise does not
  change this, so it is not an artifact of digital silence.
- **Hypothesis (not verified):** FluidAudio's decoder stops on `<EOU>`. When the
  token falls in the same chunk as the last word, the debounce rule treats the
  chunk as speech and does not start its timer. It then waits for the model to
  emit `<EOU>` again on a later silent chunk. The relevant code is
  `RnntDecoder.decodeWithEOU` and `StreamingEouAsrManager.evaluateEouDebounce`.
  Checking this needs a FluidAudio fork that reports the raw token per chunk,
  or a comparison with NVIDIA's NeMo pipeline offline.
- **The benchmark default is now 320 ms**, down from FluidAudio's 1280 ms.
- **In push-to-talk this matters little today:** releasing the key finalizes,
  and two-model needs 62 ms (p50) from key up to final.

## Known gaps

- **Neural Engine use is requested, not verified.** The helper sets Core ML
  compute units to CPU + Neural Engine; low CPU use is consistent with that but
  is not proof. `powermetrics` (needs sudo) would confirm it.
- **End-of-utterance timing.** The token arrives late and the debounce adds to
  it (finding 2). The FluidAudio hypothesis above is unverified.
- **High partial latency** compared with the model cards, explained above as
  mostly inherent. It still needs confirming on real speech.
- **Recording** has not been tested against a microphone.
- **Usage scope differs by option.** CPU and memory are for one process per
  option: the helper for the Parakeet options, the benchmark process itself for
  Moonshine (which includes the benchmark's own small overhead).
- **Not built yet:** the push-to-talk integration and the `Transcriber`
  implementation. They follow the decision.
