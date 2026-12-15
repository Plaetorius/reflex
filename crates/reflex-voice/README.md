# reflex-voice

Local speech-to-text for Reflex (work package WP11). English only, on macOS,
Apple Silicon.

## What it is

The rest of Reflex knows speech only through the `reflex_types::Transcriber`
trait. Push-to-talk down calls `start()`, which returns a channel of
`TranscriptEvent`s. Each event carries a time and a `TranscriptUpdate`:
`Partial(text)` (zero or more), then `EndOfUtterance`, then `Final(text)`, for
each utterance. Push-to-talk up calls `stop()`. Partials may only trigger
reversible actions; irreversible ones wait for the final. Which models sit
behind the trait is private to this crate.

**Status:** the `Transcriber` implementation and the push-to-talk integration
are not built yet. The first task was the benchmark that picks the models
(see [BENCHMARK.md](BENCHMARK.md)); they follow the human's recordings and the
decision. The candidate models are surveyed in [MODELS.md](MODELS.md).

## Privacy

- **Speech-to-text is fully local.** This crate has no network code. No audio
  and no transcript leaves the machine through it. Model weights are downloaded
  once, by hand, with `scripts/download-models.sh`.
- **The held utterance's audio is handed over in memory only.**
  `Transcriber::last_utterance_audio()` gives the caller an `AudioClip` of the
  most recent held utterance and nothing else. The crate does not send it
  anywhere. Per the human's amendment 1 and decision D22 in
  `docs/DECISIONS.md`, the caller may pass that clip to tier 3 only inside a
  realtime session the user has turned on. That setting is off by default.
  Tiers 1 and 2 stay local.
- **Nothing is written to disk by the library.** The benchmark binary writes
  only to paths you give it: recordings and results, both outside the
  repository.

## What is in the crate

| Path | What |
|---|---|
| `src/score.rs` | Text normalization, word error rate, trigger-phrase exact match, percentiles. Pure, unit tested. |
| `src/commands.rs`, `bench/commands.txt` | The 100 benchmark commands with their trigger phrases, marked `[like this]` |
| `src/audio.rs` | WAV input and output, resampling to 16 kHz mono, the start/end-of-speech detector |
| `src/bin/reflex-voice-bench/` | The benchmark binary: `record`, `synth`, `run`, `compare`, `commands`. Holds the private `SpeechOption` abstraction and its options: `two-model`, `unified`, `moonshine`, `fake`. |
| `swift/` | `reflex-voice-coreml`, a small Swift helper process that runs the Parakeet models with Core ML (CPU + Neural Engine) through FluidAudio. It reads binary audio frames on stdin and writes JSON events on stdout; the protocol is at the top of `swift/Sources/ReflexVoiceCoreML.swift`. |
| `scripts/download-models.sh` | Fetches the pinned model files into `~/Library/Caches/Reflex/models` |

Cargo features, all off by default (the default build needs no model, no Swift
and no ONNX Runtime):

- `record`: microphone capture for `reflex-voice-bench record` (cpal).
- `moonshine`: links the Moonshine Voice v0.1.6 static library (ONNX Runtime,
  CPU). It needs `libmoonshine.a` in
  `~/Library/Caches/Reflex/src/moonshine-voice/moonshine-voice-macos-arm64/lib`,
  or set `MOONSHINE_DIR`.

The Core ML options need no Cargo feature. They need the Swift helper, which
is built separately (below).

## Running the tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-voice cargo test -p reflex-voice
CARGO_TARGET_DIR=target/reflex-voice cargo clippy -p reflex-voice --all-targets -- -D warnings
cargo fmt -p reflex-voice -- --check
```

The tests need no model, audio, Swift or network. They cover:

- scoring: WER with substitutions, deletions, insertions and an empty
  hypothesis; normalization; trigger match; percentiles;
- the 100-line command file;
- audio: resampling, speech detection, WAV round trip;
- the helper protocol parser;
- the manifest;
- an end-to-end runner test on the fake option whose JSON is parsed back.

## Running the benchmark

```sh
crates/reflex-voice/scripts/download-models.sh all
swift build -c release --package-path crates/reflex-voice/swift --scratch-path target/reflex-voice/swift
CARGO_TARGET_DIR=target/reflex-voice cargo build --release -p reflex-voice --features record,moonshine
B=target/reflex-voice/release/reflex-voice-bench
$B record
A="$HOME/Library/Application Support/Reflex/voice-bench"; R="$HOME/Library/Caches/Reflex/voice-bench-results"
for o in two-model unified moonshine; do $B run --audio "$A" --option $o --out "$R/$o.json"; done
$B compare "$R/two-model.json" "$R/unified.json" "$R/moonshine.json"
```

The full procedure, the metric definitions, the synthetic smoke-test results
and the known gaps are in [BENCHMARK.md](BENCHMARK.md).
