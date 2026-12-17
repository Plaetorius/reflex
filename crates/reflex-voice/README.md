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

**Status:** `LocalTranscriber` implements the trait with push-to-talk and the
two-model setup (decision D28, provisional): live partials and end of
utterance from a small streaming model, the final from a larger model run on
the whole utterance. The benchmark that is meant to confirm the choice on the
human's voice is in [BENCHMARK.md](BENCHMARK.md); the candidates are in
[MODELS.md](MODELS.md).

## Using it

```rust,ignore
use reflex_voice::{LocalTranscriber, Transcriber, TranscriberConfig};
// At app start: checks the helper and the models, returns at once, loads in the background.
let voice = LocalTranscriber::new(TranscriberConfig::default())?;
// Key down / key up:
let events = voice.start()?;   // mpsc::Receiver<TranscriptEvent>
voice.stop();
```

- **Push-to-talk.** The helper process opens the default input device
  (AVAudioEngine) at `start()` and closes it at `stop()`. If the app process
  dies, the helper sees its stdin close, closes the microphone and exits.
- **Key up ends the utterance at once.** `stop()` puts `EndOfUtterance` on the
  channel before it returns. If the streaming model already ended the
  utterance, its event is used. The `Final` follows when the large model is
  done, then the channel closes. While the key is held, a pause the model
  takes as the end of an utterance ends that utterance, and another may
  follow. `end_of_utterance_debounce_ms` sets how sure the model must be
  (default 320 ms).
- **Warm start.** `new()` returns at once and the models load in the
  background. `readiness()` and `wait_ready()` report when they are loaded.
  A `start()` before then already records, and the audio is transcribed when
  loading ends, so no speech is dropped.
- **Edge cases.** A tap with no speech gets `EndOfUtterance` and an empty
  `Final`. A `start()` while the previous press is still being finalized gets
  its own channel. Its audio is queued behind the earlier press, not lost.
  A `start()` without a `stop()` ends the earlier press first. If the helper
  dies (its pipe closes, or, at the latest, `start()` finds it exited even
  with its pipe still open), the open presses' channels close and it is
  restarted: at once, then after 0.5 s, then after 2 s
  (`RESTART_BACKOFF_MS`). A key press completed on a restarted helper
  starts the count again. After the third restart in a row the
  transcriber fails: `start()` returns `VoiceError::Runtime`. While a
  restart waits, `start()` returns `VoiceError::Runtime(SPEECH_RESTARTING)`
  at once. `take_error()` reports what happened, and
  `set_health_listener` is told `HelperHealth::Restarting`, `Ready` and
  `Failed` as they happen (the app shows them).
- **Missing pieces are clear errors.** A missing helper or model is a
  `VoiceError::Unavailable` that names the command to run. Nothing is ever
  downloaded by the library.
- **Other audio source.** `Input::Samples` plays 16 kHz samples in real time
  instead of the microphone. Tests use it, and so does the example with
  `--wav`.

### Sound vectors (for the deferred sound cache, D34)

After each key press's final, the helper runs the final model's own
preprocessor and encoder on the held clip. It mean-pools the encoder frames
(1024 values every 80 ms) over the whole utterance and over each word's time
span, then sends the vectors.

- **Where the word times come from:** the final model's per-token times
  (`ASRResult.tokenTimings`), merged into words by FluidAudio's public
  `buildWordTimings`. A word keeps its punctuation as transcribed, for
  example `Slack.`.
- **How to get them:** `last_utterance_sound()` returns them;
  `wait_utterance_sound(timeout)` waits for them. They are `None` until they
  arrive, for a tap with no speech, and as soon as the next press starts.
- **Cost:** they are computed after `done`, so the final is never delayed.
  They do occupy the helper for about 35 ms, and a key press that follows at
  once is processed after them.
- **Encoder name:** `encoder` names the model files at the pinned revision.
  Update the `ENCODER_ID` constant in `src/transcriber.rs` together with
  `TDT_REV` in `scripts/download-models.sh`.
- **Storage:** vectors only, in memory only. No audio is kept beyond the
  existing clip.

Measured once, on **synthetic speech (macOS `say`), not the human's voice**
(`cargo test --release -p reflex-voice --test real_models -- --ignored real_sound_vectors`,
network denied):

- **Timing and size:** the vectors were ready 32 to 37 ms after the final
  arrived, with dimension 1024.
- **Utterance-vector cosine, same phrase:** "message Jack on Slack" gave 0.979
  between Samantha at normal and fast rate, and 0.967 between Samantha and
  Daniel. "open System Settings" gave 0.962 between Samantha and Daniel.
- **Utterance-vector cosine, different phrases:** between 0.360 and 0.418.
- **First-word timing:** in each of the five runs, the first word started at
  80 ms although speech started at about 300 ms. Treat the first word's start
  as approximate.

### Where things are found

- The helper (`locate::locate_helper`): `$REFLEX_VOICE_COREML_HELPER`, then
  next to the running executable (an app bundle ships it in
  `Contents/MacOS/`), then `Contents/Helpers/`, then the development build at
  `target/reflex-voice/swift/release/reflex-voice-coreml`. Build it with
  `crates/reflex-voice/scripts/build-helper.sh`.
- The models: `$REFLEX_MODELS_DIR`, else `~/Library/Caches/Reflex/models`.
  Install them with `crates/reflex-voice/scripts/download-models.sh eou tdt`.

### Microphone permission

macOS asks for microphone permission the first time a key press opens the
microphone. It attributes the permission to the *responsible process*, which
is the app that launched the helper, not the helper itself:

- **Shipped app:** the permission belongs to Reflex.app. Its `Info.plist`
  must contain `NSMicrophoneUsageDescription`, a sentence that says why it
  listens. Apple documents that without the key the process is stopped when it
  touches the microphone; that case was not tested here. The user
  answers the prompt once. Afterwards the setting is under System Settings >
  Privacy & Security > Microphone > Reflex.
- **Development:** the permission belongs to the terminal or IDE that runs
  the binary (for example Terminal.app). It needs its own grant. In the runs
  recorded below, the host app had already been granted it, and the helper
  reported `authorized`.
- The helper reads the permission again at every key press, from a fresh
  process if this one does not see "authorized". A grant made in System
  Settings while Reflex runs therefore works at the next press, with no
  restart.
- **Never asked:** the first press shows the macOS prompt and fails at once.
  It does not wait for the answer. Its channel closes with no event, and
  `take_error()` gives `VoiceError::NotPermitted`. After the user clicks
  Allow, the next press records.
- **Denied or restricted:** each press closes its channel with no event, and
  `take_error()` gives `NotPermitted`. A press that could not record never
  produces an empty transcript. `mic_permission()` reports the last status
  the helper read: `Authorized`, `NotDetermined`, `Denied` or `Restricted`.
- `reflex-voice-coreml --check-mic` prints the status without prompting and
  without opening the microphone.

### Which microphone

`TranscriberConfig::mic_device: Option<String>` picks the input device: a
Core Audio device UID (the same string as `AVCaptureDevice.uniqueID`).
`None`, the default, records from the system default input. It reaches the
helper as `--mic-device <uid>`. The helper selects that device for its
engine, and checks at each key down that it is still the one to use, so a
device plugged in later is picked up at the next press. When the device is
not present (unplugged, or an id that records nothing), the helper records
from the system default input and writes one line to its stderr; the press
never fails for it.

### Hands-free and mute

Both are off by default.

- **Hands-free** (`TranscriberConfig::hands_free`, or
  `LocalTranscriber::set_hands_free`): the helper keeps one press open
  without the key, and the streaming model's own end of utterance cuts it
  into utterances, as it does in a long held press. It runs only while it
  is on, unmuted, and `hands_free_events()` was taken: that channel says
  `HandsFreeEvent::Listening(true/false)` (show the indicator while true;
  `is_listening()` says the same) and carries, as
  `HandsFreeEvent::Transcript`, the `EndOfUtterance`, optional `Heard` and
  `Final` of each utterance that said the wake phrase.
- **Wake phrase** (`TranscriberConfig::wake_phrase`, default "reflex",
  or `set_wake_phrase`): matched on the transcript on this machine,
  ignoring case and punctuation. The final is the text after it ("Reflex,
  open Slack." gives "open Slack."). An utterance without it, or with
  nothing after it, is dropped, and what came before it is never returned;
  partials are never returned. With a phrase list the decision uses what
  the recognizer heard, so a final replaced by a phrase still counts.
- **Key presses win.** A key down ends the run; the press works as without
  hands-free; listening resumes when the press is done. `stop` and `cancel`
  with no key press held leave the run alone. A run that cannot record (no
  permission, no input) turns hands-free off; the cause is in `take_error`.
- **Mute** (`set_muted`, `is_muted`): nothing is captured. A held press or
  a run ends at once (as a cancel, no tail). A press while muted tells the
  helper nothing and gives the result of a press with no speech: an end of
  utterance and an empty final at key up; `last_no_speech_reason()` says
  `NoSpeechReason::Muted` (`None` for a press that listened).
- Hands-free audio is the run's: `last_utterance_audio` and the sound
  vectors cover a whole run, not one utterance, and a run is never kept on
  disk (`keep_audio_dir` applies to key presses only).

### Key down and key up timing

- **Between presses** the helper keeps an audio engine allocated, with its
  tap installed and `prepare()` done, but not started. The input device is
  not running, so the microphone is closed and the indicator is off. A
  non-recording probe showed `prepare()` does not start the device. The
  engine is prepared at launch only if permission is already granted (no
  prompt). It is made again when the default input device or the engine's
  configuration changes.
- **Key down** only starts the engine. The utterance's start time is taken
  when `start()` returns.
- **Key up** does not cut the tail. The press ends when the buffer that holds
  the end instant arrives (300 ms at most after it), and the audio after
  that instant is trimmed. The end instant is key up plus the release tail
  (below), or key up itself when speech had already ended. This can add up
  to one buffer to the time before the final.
- **Timing per press.** The helper sends a `capture` line with:
  - the time from key down to the first captured sample;
  - the engine start time;
  - whether the engine was prepared ahead;
  - how the tail ended.
- **Where to read it.** `LocalTranscriber::last_capture()` returns it, and
  the library writes it to stderr as one line,
  `reflex-voice: capture: key down to first captured sample N ms …`. The
  `ptt` example and `--self-test` print it too.
- With file input (`Input::Samples`, the test WAVs), the helper gets
  `--no-mic` and prepares no engine.

### Release tail

Users often let go of the key while the last word is still being said
(cause (e) under "Short presses"). The release tail keeps capturing a
little after key up so that word is heard whole.

- **Setting.** `TranscriberConfig::release_tail_ms`, default 250, 0 to 500
  (`MAX_RELEASE_TAIL_MS`); change it with
  `LocalTranscriber::set_release_tail_ms`. 0 turns it off.
- **Only when speech is still going.** At key up the helper decides, from
  the press's own audio, whether speech had ended. If it had, there is no
  tail, so the final comes as soon as before. Speech has ended when:
  - the streaming model ended the utterance and heard nothing new since; or
  - the press is quiet (no 20 ms frame above -55 dBFS); or
  - the last 200 ms are all 30 dB or more below the loudest 20 ms of the
    press (`--tail-quiet-ms`, `--tail-quiet-db`).

  Anything else (a word still going, or a noisy room) gets the whole tail.
  A cut word costs more than a short wait.
- **Same press.** The tail's audio belongs to the press: the same clip,
  the same keep decision (a kept WAV includes the tail), and the same
  final. The 500 ms of silence appended before the final model is
  unchanged and comes after the tail.
- **The microphone indicator stays truthful.** The microphone is still
  recording during the tail. `LocalTranscriber::is_capturing()` stays true
  until capture really ends, and `wait_capture_ended(timeout)` waits for
  that. Keep the listening state until then. After key up, the press's
  final always comes after capture ended.
- **What the tail was.** `last_release_tail_ms()` gives the tail used at
  the latest key up (0: none). The `capture` line, `last_capture()` and a
  kept press's `capture` record carry it as `release_tail_ms`.
- **Cancel and key down.** A cancel (`cancel()`, Esc, practice cancel) never
  has a tail, and a cancel during a tail stops it at once. A key down during
  a tail ends the tail, and the earlier press with it, before the new press
  starts. The new press gets none of the old audio.
- **Protocol.** `MIC_STOP` carries the tail as a `u32` LE payload. The helper
  answers with a `tail` line giving the ms granted. With fed audio, the
  library sends a `T` frame with the tail and keeps feeding until the
  granted amount, then `E`. A `MIC_STOP` of 0 during a tail ends it.

**Measured** with `replay --tail-ms 0 --release-tail-ms 250` against
`--release-tail-ms 0`, on 55 kept presses. A kept file ends at its key up,
so its tail is silence: this measures the decision and the delay, not
words recovered.

| | Presses | Tail given | Key up to final, extra (median / max) |
|---|---|---|---|
| Speech still going at key up (speech energy within 40 ms of the end) | 10 | 10 | 213 / 268 ms |
| Speech had ended | 45 | 3 | 5 / 199 ms (no tail: 2.5 / 35 ms) |

- The 3 tails on ended speech come from the replay itself: it feeds 80 ms
  chunks, so up to 80 ms of a file is still unsent at key up. Live, the
  decision waits for the buffer that holds key up.
- Labelled presses right: 5 of 10 with the tail and without.
- A first rule (the last 200 ms all 30 dB under the press's peak) gave a
  tail to 38 of the 45, which added about 360 ms to them. The rule above
  replaced it.
- On kept presses, every press with speech at the end was quiet for at most
  20 ms at key up, and every other press for at least 60 ms (`replay
  --diag-only` prints it).
- Not measured: whether the tail brings back the cut words live. The kept
  files hold no audio after key up, so only new real presses can show it.

### Self-test (records the microphone)

```sh
reflex-voice-coreml --self-test             # in the app: Reflex.app/Contents/MacOS/reflex-voice-coreml
reflex-voice-coreml --self-test --seconds 5
```

The self-test records 3 seconds (or N) from the default input device. It
prints:

- the input device;
- the permission status, and the app it is probably attributed to;
- the model load time;
- each partial, with its time since the microphone was asked to open;
- the final, and the time from the end of recording to the final;
- how much of the held time was actually captured.

Nothing is written to disk.

Without permission it prints what to turn on, and exits with code 2. Other
exit codes:

| Code | Meaning |
|---|---|
| 3 | models missing |
| 4 | no input device |
| 5 | model load or speech failed |

Run from a terminal, it tests the terminal's microphone permission, not
Reflex's: macOS attributes the permission to the app that started the
process.

### Test audio instead of the microphone (end-to-end runs)

`LocalTranscriber::new` reads two environment variables when its input is the
microphone, so `reflex serve` (and anything else built on it) can run the
whole chain, speech to transcript to match to action, without a microphone:

| Variable | Each key press plays |
|---|---|
| `REFLEX_VOICE_TEST_WAV=<file.wav>` | this file, every time |
| `REFLEX_VOICE_TEST_DIR=<dir>` | the next `*.wav` of the directory, in file-name order |

- The file is played in real time through the same path as
  `Input::Samples`, then silence until key up. The real models run; the
  transcript events, the clip and the sound vectors are the same as for the
  microphone.
- The microphone is never opened and permission is never asked (the helper
  still reports the current status at start, without a prompt).
- When active, `new()` writes one line to stderr starting with
  `reflex-voice: test audio source active`.
- Any WAV is accepted; it is down-mixed and resampled to 16 kHz mono.
- If both are set, `REFLEX_VOICE_TEST_WAV` wins. Unset or empty: nothing
  changes.
- An unreadable `REFLEX_VOICE_TEST_WAV` makes `new()` fail with
  `VoiceError::Unavailable`. With `REFLEX_VOICE_TEST_DIR`, the directory is
  listed again at each press; a file that cannot be read, or a press after
  the last file, makes `start()` fail with `VoiceError::Unavailable` and
  nothing is sent.
- Keep the talk key held at least as long as the file: what the press does
  not cover is not heard.

```sh
say -o 1.wav --data-format=LEI16@16000 "open calendar"
REFLEX_VOICE_TEST_DIR=. cargo run --release -p reflex-voice --example ptt -- --seconds 2.6 --presses 3
```

### Preferring known phrases

**Two lists from the caller:**

- **Global list:** `TranscriberConfig::phrases: Vec<String>` at start, or
  `LocalTranscriber::set_phrases(Vec<String>)` at any time. This is for app
  names and routine triggers, spelled as the matcher knows them.
- **Context list:** `LocalTranscriber::set_context_phrases(Vec<String>)`.
  This is for words that make sense only now, such as yes/no/okay while a
  confirmation prompt is open. It is compared together with the global list
  until replaced; pass an empty list when the prompt closes.
- **Front-app list:** `LocalTranscriber::set_front_phrases(Vec<String>)`.
  The commands about the app in front now ("close Slack", "quit Slack",
  "hide Slack", its menu commands), spelled as the matcher knows them. Call
  it when the frontmost app changes, before the next press; an empty list
  clears it. At most 64 are used. They are always scored, and count 3
  (`frontBonus`, log-probability) higher when two or more words were heard.
  Bounded: an exact phrase heard wins, a front phrase scoring more than 11
  below what was heard is never taken, and every guard below applies.

Setting a list only normalises its strings, so it is in use at once and
never delays a press: 2000 phrases took 6 to 11 ms. `phrases_ready()`
confirms it. Then, in the background, the helper computes the prediction
network's state for every spelling of every phrase, so that a verb shortlist
of 200 phrases costs no more at its first press than later: 2000 phrases
(19,485 token prefixes) took 2.4 s of one core, and the helper grew from 89
to 291 MB (states kept in half precision, at most 30,000). Without that, the
first "close ..." press scored for 126 ms instead of 28 ms. A newer list
stops the work for the older one. Measured once with a throwaway script that
started the helper with `--no-mic` and sent one P frame.

**Each final, in order (helper, `Phrases.swift`):**

0. **Trailing silence.** The final model reads the segment with 500 ms
   of silence after it (`--final-tail-ms`). Without it, a word cut off by
   key up is read worse: on kept real presses, the audio as cut at key up
   gave a wrong word for the app name in "open T3" and an extra word in a
   "close slack", the same audio followed by silence gave "open T3" right
   and the extra word gone. This was the main reason the
   phrase preference did not fire live: `replay` used to add 600 ms of
   silence after each file and so did not reproduce what the app heard.
1. **Exact match.** A phrase equal to the heard text (letters and digits)
   replaces it. If another phrase of the global or front list differs from
   it by one word only, both words of 3 letters or more and at least 0.5
   alike ("open grave" and "open brave"), up to 8 such rivals are scored
   with the joint (step 3); one replaces the exact phrase only when it
   scores 3 higher. Context phrases (yes/no) have no rivals.
2. **Shortlist,** from three sources:
   - **by text:** each phrase is compared with what was heard (the final
     and the streaming model's last partial) by edit similarity over
     letters and digits. A phrase is kept if its similarity is at least
     0.5, or 0.75 for phrases of 5 letters or fewer (so "Yeah." is not
     "yes"). At most 16;
   - **by verb:** when two or more words were heard, every phrase whose
     first word is the heard first word, or starts with the same letter and
     is at least 0.35 alike ("clothes" and "close"), with at most one word
     more than was heard and a whole-text similarity of 0.3, up to 256. At
     2000 phrases about 180 begin with "close"; for a misheard "close slack" the text
     shortlist alone kept 16 of them ("close time", "close slides", ...)
     and not "close slack";
   - **the front-app phrases,** always.

   If none, nothing else runs.
3. **Joint scoring of the shortlist only.** The final model's encoder pass
   starts beside the final model at key up. The prediction network (an LSTM
   run in Swift with Accelerate, cached by token prefix across presses) and
   the full joint (`RNNTJoint.mlmodelc`, fetched by `download-models.sh tdt`)
   give each shortlisted phrase its best TDT alignment score, with a Viterbi
   search over a trie of a few spellings per phrase. The heard tokens are
   scored the same way.
4. **Replacement.** The best phrase replaces the transcript, exactly as the
   caller spelled it, when both hold:
   - it scores at most 8 below the heard tokens (`--phrase-margin`), or at
     most 3 below if it has fewer words than was heard ("Switch back to
     Safari" stays), or at most 5 below when only a verb was heard and the
     phrase adds its object ("Close." does not become "close time");
   - it is at least 3 above the next phrase (`--phrase-gap`; it was 1
     until real speech showed a misheard "close chrome" becoming another
     "close ..." phrase with a lead of 1.6, while every right replacement led by 3.3 or more. Three
     unlabelled "close chrome"-like presses with leads of 1.2 to 2.1 are no
     longer replaced; the exemplars below name two of them).

   A front-app phrase's score counts 3 higher in both tests when two or
   more words were heard.

5. **Last check, in the library (`phrase_guard`).** A phrase never replaces
   what was heard when either holds:
   - the heard final or the streaming partial contains a negation or
     correction marker that the phrase lacks ("don't confirm" stays). The
     marker list is `phrase_guard::MARKERS`; a test checks that it covers
     `reflex_match::normalize::NEGATIONS`;
   - the phrase has fewer words than was heard, not counting fillers
     (`phrase_guard::FILLERS`).

   The helper also chooses nothing when the heard transcript's own score is
   not finite.

**Reading what was heard.** `last_heard()` gives the raw transcript of the
latest final, before any phrase replaced it. Where only exact words may
count, for example answering a confirmation prompt, use it rather than the
final's text. `last_hypotheses()` gives what was heard, the phrase chosen
(or why it was refused), the shortlisted phrases with their scores, and the
time spent. If the final model returns
nothing while the streaming model heard words, the final is those words.

**Measured on synthetic speech only.** Source: `say`, 6 voices, every other
voice at rate 230. 180 target commands, of which 60 had the first 120 ms of
speech cut, plus 66 other utterances. A 2000-phrase list (commands over 170
app names, routine triggers and yes/no/okay) was set globally, the worst
case. Each press was held 300 ms past the file. Measured with
`replay --tail-ms 300`:

| | Without phrases | 2000 phrases |
|---|---|---|
| Exact command (180) | 109 (60.6%) | 162 (90.0%) |
| Onset-cut copies (60) | | 47 |
| A wrong phrase chosen | n/a | 1 (another app's phrase replaced the meant one) |
| Off-list utterances replaced (34) | n/a | 0 |
| Near commands that are in the list, replaced by the meant phrase | n/a | 16 of 16 |
| Key up to final, p50 / p95 / max | 81 / 90 / 95 ms | 91 / 121 / 183 ms |
| Added per press (paired), p50 / p95 / max | | 10 / 38 / 121 ms |
| Phrase work after the final model, p50 / p95 / max | | 0 / 30 / 55 ms (0 for 129 of 245 finals) |
| Lists ready after setting | | 1 ms |

The 34 off-list utterances were 30 sentences plus "open Slack now", "week
view please", "switch back to Safari" and a misheard "close Zoom". The
"open Obsidian" audio never became "okay": "okay" is never shortlisted for
it. Earlier, with an 81-phrase list and no shortlist, the same set gave
169/180, with 5 wrong phrases and 47 ms of scoring per final.

The synthetic numbers above predate the trailing silence, the verb and
front shortlists and the exact-match rivals, and were not measured again.

**Measured on real speech** (the human's voice and microphone, 30 kept
presses of which 10 labelled, the app's own 2000-phrase list, `replay
--phrases`, default `--tail-ms 100`):

| | Live (kept) | Replay, no phrases | Replay, 2000 phrases |
|---|---|---|---|
| Right, of the 10 labelled | 4 | 5 | 8 |

- The two still wrong: one "open brave" heard as another one-word-apart
  app phrase, where the audio itself favours what was heard (the joint
  scores "open brave" 1.1 lower), and a press cut short after "close",
  which stays as heard.
- None of the 20 unlabelled presses changed for the worse. One misheard
  single word became "chrome".
- With "close Slack" and 9 other Slack phrases as front phrases on all 30
  presses: the same results. The three misheard "close slack" presses were
  already right without them, and no other press was replaced.
- Phrase work per press, after the final model: 0 to 47 ms (28 to 47 ms for
  the verb shortlists of "close"). Key up to final p50 78 ms, p95 105 ms,
  max 135 ms.
- Two replays of the same audio can differ (one press gave two different
  single words); the audio is played in real time and chunked differently.

### Short presses

**Measured** with `replay --short-ms 1200 --diag --phrases`, on 34 kept
presses under 1.2 s (6 of them labelled), the app's 2000 phrases:

| Cause | Presses |
|---|---|
| (a) first sound clipped: speech energy in the first 20 ms of the clip | 1 (heard right) |
| (b) 2 encoder frames of speech or fewer | 6 (an empty tap, noise heard as a filler word, two "quit" heard as said, two unclear) |
| (c) a phrase chosen that was not said | 1 live (another "close ..." phrase; the exemplars say "close chrome"), 1 in replay before the lead of 3 |
| (d) empty transcript, live | 2 (both no speech: a 242 ms tap and noise) |
| (e) key released before the word ended: speech up to the last 40 ms | 9 (one labelled wrong: "close slack" cut to one word) |

Labelled short presses right: live 2 of 6, now 4 of 6. The capture starts
40 to 60 ms after key down and speech began 180 ms or more after the first
sample in every short press, so leading padding or a faster start would
change nothing here; the microphone stays closed until the key goes down.
A press released early (e) loses audio that was never captured. The
release tail (see "Release tail") now keeps capturing after key up for such
presses.

**Short-utterance mode** (`TranscriberConfig::short_mode_ms`, helper
`--short-mode-ms`, default 0, off): a segment with less audio than this
whose transcript is no phrase is also scored against every phrase of one or
two words (about 800 of the 2000), and a phrase must lead the next by 3
(`--short-gap`); otherwise the transcript stays and the hypotheses say
`low_confidence`. Off by default because, on the 34 short presses at 1200
ms, it replaced a bare "quit" by "stop", lost one "go back" (lead 0.84) and cost
about 110 ms per short press; it fixed no labelled press.

**Per press:** `Hypotheses` (`last_hypotheses()`) now has `lead` (how far
the best phrase led the next), `short` and `low_confidence`.

**Personal sound matching** ([`exemplars`](src/exemplars.rs)). The app
gives the transcriber pooled whole-clip vectors of the user's own confirmed
presses (vectors only, never audio) with their command; each short press
is compared with them, and a verdict combines that with the recognizer.

- Store: `Exemplars::new(encoder, dim, ExemplarConfig)`, `add(command,
  encoder, vector, PressOutcome, unix_ms)` (refused unless the action
  succeeded, or a practice take was heard right, and it was neither
  corrected nor undone), `forget`, `count`, `to_bytes` / `from_bytes` (about
  1 kB per exemplar, 8-bit vectors). At most 20 per command (oldest
  dropped) and 500 commands.
- Transcriber: `set_exemplars(Option<Exemplars>)`,
  `set_short_press_ms(ms)` (default 1200), and after each `Final`,
  `wait_press_verdict(timeout) -> Option<PressVerdict>` (waits for the
  sound vectors, about 35 ms). `PressVerdict { short, confidence (High or
  Low), score_lead, sound_lead, source (Agree, Score, Exemplars, Disagree),
  command, sound }`. The `Final` event carries the recognizer's part at
  once: `Final { text, info: FinalInfo { short, low_confidence, audio_ms }
  }`, `audio_ms` from the helper's `final` line (the press's audio up to
  that segment's end), `short` by the same limit, `low_confidence` from
  the hypotheses. A helper that sends no `audio_ms` gives 0 and `short`
  false (unknown).
- Rules: a command counts from 1 exemplar, and only if one of the phrase
  lists holds it. A match is clear at cosine 0.80 or more with a lead of
  0.10. Recognizer phrase and clear match agree (or the recognizer's
  best phrase, too thin to choose, and the match agree): High. They
  disagree: Low, the match's command given. Match alone: Low, suggested;
  High only with `ExemplarConfig::may_fire_alone` (default off) and 3
  exemplars or more. No clear match: the recognizer alone, as before.
- Choice of measure, leave-one-out with `replay --loo` on real presses
  (whole-clip vector, best exemplar per command): 7 of 7 with the 10
  labels (two commands with more than one example) and 27 of 27 with
  weak labels (34 presses where the kept transcript and the replay agree
  on a phrase; 16 commands with 1 to 5 examples). Mean per command and the
  words-only vector each got 1 to 3 wrong. Leads when right: 0.026 to
  0.41.
- Verdicts simulated on the 34 short presses, exemplars from every other
  labelled press: 11 Agree (10 right, 1 unlabelled), 0 Disagree, 5
  suggestions by sound alone (all unlabelled: "quit chrome" twice, "close
  chrome" twice, "go back"), 1 High wrong from the recognizer alone (the
  misheard "open brave" above, where the sound match was thin).
- Not known yet: how many exemplars a command needs (the data has 1 to 5
  per command), and whether sound alone is right: none of the 5
  suggestions is labelled. The weak labels come from the recognizer, so
  they favour presses it already got right.

**Empty finals and press length (synthetic):**

- **Where empty finals came from.** All 5 came from onset-cut copies. The
  final model returned nothing; in 3 of them, the streaming model had heard
  a word. Phrases, or the partial fallback, now fill them.
- **Pauses.** Leading silence of 0.3 to 1.5 s, with or without noise, and
  pauses of 0.3 to 1.2 s between words, gave one correct final each.
- **Press length.** There is no minimum length in the pipeline. "Today"
  (speech 0.47 s) worked with a 300 ms hold. "Open calendar" needed 600 to
  750 ms, which is about when its last syllable ends. A press released
  before the speech ends loses the rest ("Open cal").

### Keeping presses for development (opt-in)

`TranscriberConfig::keep_audio_dir: Option<PathBuf>`, or
`LocalTranscriber::set_keep_audio_dir(Option<PathBuf>)` at any time. `None`
is the default: nothing is written. With a directory, every microphone press
that produced audio adds:

- **One WAV:** `<UTC time>-<counter>.wav`, for example
  `20261215T212401.123Z-0001.wav`.
  - It holds exactly the audio the recognizer received, 16 kHz mono 16-bit.
  - The name contains no user text.
  - Name order is time order.
- **One line in `index.jsonl`,** with these fields:
  - `file`
  - `utc`
  - `started_unix_ms`
  - `duration_ms`
  - `transcript` (the press's finals, joined)
  - `capture` (the `CaptureTiming`, or null)
  - for a practice press only: `said` (the command the user was shown) and
    `practice: true`.

**Per press.** Whether a press is kept, and where, is decided when it
starts and stored on that press. Changing `set_keep_audio_dir` (the standing
`keep_audio` setting) mid-press does not affect the press under way; it
applies from the next press that starts.

**Practice mode.** `LocalTranscriber::set_practice_keep(Some(PracticeKeep {
dir, label }))` before a press keeps that press, and only that press, in
`dir` with `said` and `practice`, whatever the standing setting says. The
next `start()` takes the target even if it fails, so it never reaches a
later press; `set_practice_keep(None)` clears a target not yet taken. It
changes nothing in recognition. (`set_keep_label(Some(command))` still
labels the next press, but only when the standing setting keeps it.)

**Discard.** `LocalTranscriber::discard_live_keep()` drops the copy of the
live press (the latest started, held, finishing or done, until the next
`start()`): nothing more is written, and its WAV and index line are removed
if already written. `LocalTranscriber::cancel()` is key up plus that
discard, for a press that is dropped (the talk key was part of a shortcut).
A WAV whose index line could not be written is removed too.

Presses kept without a label can be labelled by hand in `labels.jsonl` in the same
folder, one `{"file": "...", "said": "..."}` per line; a `said` in the index
wins.

The directory is created with mode 0700 and the files with 0600. Nothing is
uploaded; the crate has no network code. The switch has no effect with file
or sample input (`REFLEX_VOICE_TEST_*`, `Input::Samples`).

Replay a kept directory in either of two ways:

- **Through the app:** `REFLEX_VOICE_TEST_DIR=<dir>` plays its WAVs in the
  order they were spoken. `index.jsonl` is ignored.
- **Through the recognizer only:**
  `cargo run --release -p reflex-voice --example replay -- --dir <dir>` plays
  every file in the index as a press, followed by 100 ms of silence
  (`--tail-ms`, about what a live press keeps after the last word; more
  silence changes what the final model hears). It prints the kept and new
  transcript, and the time from key up to the final, for each file, and the
  latency percentiles. With `--phrases FILE` it plays the folder twice,
  without and with the phrases; `--front FILE [--front-presses 7,8,9]` adds
  front-app phrases. For labelled presses it ends with right or wrong for
  the kept transcript and each replay (case, punctuation and filler words
  ignored), and the totals. `--short-ms N` keeps the presses of N ms or
  less; `--diag` prints each press's capture timing, where speech starts
  and ends in the clip and its encoder frames; `--short-mode-ms N` turns
  short-utterance mode on; `--loo` adds the leave-one-out comparison of
  the sound vectors and the press verdicts above; `--release-tail-ms N`
  (default 0) turns the release tail on and prints the tail each press got.
  A kept file ends at key up, so `--tail-ms 0` shows the helper what it had
  at key up live.

### Input probe (does not record)

`reflex-voice-coreml --probe-input [--runs N]` times each step a key press
takes before the microphone starts (permission check, engine, input node,
converter, tap, `prepare()`), and reports whether the input device is running
before and after `prepare()`. It never starts the engine.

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
- **Nothing is written to disk by the library unless `keep_audio_dir` is
  set.** The utterance clip is kept in
  memory only and replaced at the next key press. The helper writes nothing
  either. It cuts FluidAudio's logging to warnings, so no transcript text
  reaches the system log. The benchmark binary writes only to paths you give
  it: recordings and results, both outside the repository. (Core ML may keep
  its own compiled-model cache in the system cache folders. That cache holds
  no audio and no text.)

## What is in the crate

| Path | What |
|---|---|
| `src/transcriber.rs` | `LocalTranscriber`: helper process, readiness, restart, key presses, real-time sample input |
| `src/session.rs` | Keeps each key press's events in the promised order (key-up end of utterance, dropped late partials, empty final on a tap). Pure, unit tested. |
| `src/protocol.rs` | The pipe protocol: frames out, JSON lines in |
| `src/locate.rs` | Finds the helper and the models |
| `src/bin/reflex-voice-fake-helper.rs` | A test double that speaks the protocol with no model and no microphone. It can fake slow loading, a denied microphone, crashes and model ends of utterance. |
| `examples/ptt.rs` | Push-to-talk in the terminal: prints partials, the end-of-utterance mark and the final, with timings |
| `scripts/build-helper.sh` | Builds the Swift helper in release |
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

The default tests need no model, audio, Swift or network. They cover:

- `LocalTranscriber` against the fake helper (`tests/transcriber.rs`): event
  order, key-up end of utterance, a tap with no speech, a second press while
  the first is being finalized, a press before the models are loaded, a model
  end of utterance while the key is held, helper death (three restarts with backoff,
  then an error; an idle death; a dead helper whose pipe stays open), a denied or refused microphone, missing models and a missing helper;
- sound vectors from the fake helper (deterministic, `reflex_voice::fake`),
  cleared at the next press, and none for a tap with no speech;
- the session state machine and the protocol;
- keeping per press: a practice press kept with `keep_audio` off and the
  next press not kept; a cancelled take leaves no file and no index line;
  turning `keep_audio` off mid-press leaves that press whole; a discard
  after the write removes the WAV and its line;
- practice labels in the kept index and `labels.jsonl`; front phrases sent
  to the helper and again after a restart;
- the helper's shortlist and choice rules (`tests/phrase_shortlist.rs`,
  through `reflex-voice-coreml --shortlist-check`: text and given scores,
  no model): at 2000 phrases a heard verb keeps every phrase of that verb,
  one heard word does not, front phrases are always in, an exact phrase's
  one-word rivals and the margin a rival needs, the front bonus and its
  bounds, no guessed object after a lone verb. These need the built
  helper; without it they say "skipped" and pass;

- scoring: WER with substitutions, deletions, insertions and an empty
  hypothesis; normalization; trigger match; percentiles;
- the 100-line command file;
- audio: resampling, speech detection, WAV round trip;
- the helper protocol parser;
- the manifest;
- an end-to-end runner test on the fake option whose JSON is parsed back.

With the real models and helper (ignored by default; the input is synthetic
speech from `say`, not the microphone):

```sh
CARGO_TARGET_DIR=target/reflex-voice cargo test --release -p reflex-voice --test real_models -- --ignored --nocapture
```

Results from one run, on 10 of the commands. **Synthetic speech (macOS `say`,
voice Samantha), not the human's voice:**

| Measure | p50 | p95 |
|---|---|---|
| first partial, from speech start | 513 ms | 674 ms |
| first partial, from key down (300 ms of silence before speech) | 813 ms | 974 ms |
| key up to final | 79 ms | 102 ms |
| helper load, warm cache | 190 ms | |

WER was 12.5%. The tests ran under `sandbox-exec` with the network denied.

Microphone, run once with `ptt --seconds 6` while `say` played "message Jack
on Slack" through the speakers. The partials and the final arrived (final
"Message Jack on Slack.", 78 ms after key up). The clip held 5.70 s of a
6.01 s press, so about 0.3 s was lost. That run predates the prepared
engine and the key-up tail wait below; the gap with them has not been
measured with a microphone yet.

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
