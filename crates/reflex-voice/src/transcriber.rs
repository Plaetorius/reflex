//! [`LocalTranscriber`]: push-to-talk speech-to-text behind
//! [`reflex_types::Transcriber`], served by a helper process on this machine.
//!
//! The helper loads the models once, in the background, when the transcriber
//! is made. It captures the microphone itself (AVAudioEngine), only between
//! `start` (key down) and `stop` (key up), so audio crosses one pipe, from the
//! helper to this process, once per utterance (for
//! [`Transcriber::last_utterance_audio`]). Nothing leaves the machine: this
//! module has no network code. Nothing is written to disk unless a press was
//! given a keep target when it started (see [`crate::keep`]).

use crate::hands_free::{HandsFreeEvent, NoSpeechReason, DEFAULT_WAKE_PHRASE};
use crate::locate::{self, ModelDirs};
use crate::protocol::{self, CaptureTiming, HelperLine, Hypotheses, MicPermission};
use crate::session::Session;
use reflex_types::{
    AudioClip, FinalInfo, Transcriber, TranscriptEvent, UtteranceSound, VoiceError,
};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where the audio comes from.
#[derive(Debug, Clone)]
pub enum Input {
    /// The default input device, captured by the helper while the key is held.
    Microphone,
    /// These 16 kHz mono samples, played in real time from each `start()`,
    /// then silence until `stop()`. For tests and for running without a
    /// microphone.
    Samples(Arc<[f32]>),
    /// WAV files, one per press, played like [`Input::Samples`]. `new` uses
    /// this instead of the microphone when `REFLEX_VOICE_TEST_WAV` or
    /// `REFLEX_VOICE_TEST_DIR` is set (see [`crate::test_audio`]).
    Wavs(crate::test_audio::TestWavs),
}

/// How to build a [`LocalTranscriber`].
#[derive(Debug, Clone)]
pub struct TranscriberConfig {
    /// Audio source.
    pub input: Input,
    /// Models directory. `None`: [`locate::models_dir`].
    pub models_dir: Option<PathBuf>,
    /// Helper executable. `None`: [`locate::locate_helper`].
    pub helper: Option<PathBuf>,
    /// How long the speech model must hear silence after the end of speech
    /// before it ends an utterance while the key is still held. Key up always
    /// ends the utterance at once.
    pub end_of_utterance_debounce_ms: u32,
    /// Chunk size for [`Input::Samples`].
    pub chunk_ms: u32,
    /// Keep a local copy of each microphone press in this directory: a WAV
    /// of the audio the recognizer received and a line in `index.jsonl`
    /// (see [`crate::keep`]). `None` (the default): nothing is written.
    /// Ignored for file or sample input.
    pub keep_audio_dir: Option<PathBuf>,
    /// Phrases the recognizer should prefer (app names, routine triggers),
    /// as the matcher knows them. Empty: none. Change them later with
    /// [`LocalTranscriber::set_phrases`].
    pub phrases: Vec<String>,
    /// Short-utterance mode (README, "Short presses"): a press segment with
    /// less audio than this, whose transcript is no phrase, is also scored
    /// against every phrase of one or two words, and a phrase replaces it
    /// only with a clear lead; otherwise the final is marked low confidence
    /// in [`LocalTranscriber::last_hypotheses`]. 0: off.
    pub short_mode_ms: u32,
    /// Release tail (README, "Release tail"): after key up, keep capturing
    /// this long so a word still being said when the key goes up is heard
    /// whole, unless speech had already ended at key up (then no tail, and
    /// the final comes as soon as without one). Same press: same clip, same
    /// keep decision. 0 to 500; more is taken as 500. A cancel never has a
    /// tail. Change it later with [`LocalTranscriber::set_release_tail_ms`].
    pub release_tail_ms: u32,
    /// The input device to record from: a Core Audio device UID (the same
    /// as `AVCaptureDevice.uniqueID`). `None` (the default): the system
    /// default input. Passed to the helper as `--mic-device`; when that
    /// device is not present, the helper records from the system default
    /// and says so once on its stderr, and the press goes on. Ignored for
    /// file or sample input.
    pub mic_device: Option<String>,
    /// Hands-free listening (README, "Hands-free and mute"), off by
    /// default: the microphone stays open without the key and the speech
    /// model cuts utterances; only those that say [`wake_phrase`](Self::wake_phrase)
    /// reach [`LocalTranscriber::hands_free_events`]. It starts once that
    /// channel is taken. Change it with [`LocalTranscriber::set_hands_free`].
    pub hands_free: bool,
    /// The words an utterance must say for hands-free listening to return
    /// it (default "reflex"), matched on the transcript on this machine.
    pub wake_phrase: String,
}

/// Longest release tail, in ms.
pub const MAX_RELEASE_TAIL_MS: u32 = 500;

impl Default for TranscriberConfig {
    fn default() -> Self {
        Self {
            input: Input::Microphone,
            models_dir: None,
            helper: None,
            end_of_utterance_debounce_ms: 320,
            chunk_ms: 80,
            keep_audio_dir: None,
            phrases: Vec::new(),
            short_mode_ms: 0,
            release_tail_ms: 250,
            mic_device: None,
            hands_free: false,
            wake_phrase: DEFAULT_WAKE_PHRASE.into(),
        }
    }
}

/// The helper program and its arguments. [`LocalTranscriber::with_command`]
/// takes one to run a different helper that speaks the same protocol (the
/// fake helper in tests).
#[derive(Debug, Clone)]
pub struct HelperCommand {
    /// Executable.
    pub program: PathBuf,
    /// Arguments. `--live` is added.
    pub args: Vec<OsString>,
}

/// Whether the transcriber can transcribe yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// Models are loading. `start()` already records; transcription follows
    /// when loading ends.
    Loading,
    /// Models are loaded.
    Ready {
        /// How long the helper took to load them.
        load_ms: u64,
    },
    /// The transcriber cannot work; `start()` returns this error.
    Failed(VoiceError),
}

/// Push-to-talk speech-to-text on this machine. See the module docs.
pub struct LocalTranscriber {
    inner: Arc<Inner>,
}

struct Inner {
    command: HelperCommand,
    input: Input,
    chunk: Duration,
    st: Mutex<State>,
    ready_cv: Condvar,
    sound_cv: Condvar,
    /// Notified when a capture ends (see [`LocalTranscriber::is_capturing`]).
    capture_cv: Condvar,
}

/// Names the encoder behind the sound vectors: the final model's Core ML
/// encoder at the revision `scripts/download-models.sh` pins (update both
/// together), mean-pooled over 80 ms frames. Vectors with another name are
/// never compared with these.
const ENCODER_ID: &str =
    "parakeet-tdt-0.6b-v2-coreml@ee09c569f73759e6d44c9bd16766f477b2b36d39/Encoder/mean-80ms";

struct State {
    generation: u64,
    proc: Option<Proc>,
    readiness: Readiness,
    mic: MicPermission,
    /// Key presses whose events are still coming, oldest first. The helper
    /// handles them in order, so its events always belong to the front one.
    sessions: VecDeque<Live>,
    holding: bool,
    /// Hands-free listening is on, and where its events go (none: it waits
    /// for [`LocalTranscriber::hands_free_events`]).
    hands_free: bool,
    hands_free_tx: Option<Sender<HandsFreeEvent>>,
    wake_phrase: Arc<Mutex<String>>,
    /// Muted: nothing is captured. A press while muted is held here, sent
    /// nowhere, until its key up gives it its empty final.
    muted: bool,
    muted_press: Option<(Sender<TranscriptEvent>, Session)>,
    no_speech: Option<NoSpeechReason>,
    /// Restarts in a row with no key press completed in between (see
    /// [`RESTART_BACKOFF_MS`]).
    restart_attempts: u32,
    restarted: bool,
    /// A restart waits for its backoff: no helper runs, a key down is
    /// refused with [`SPEECH_RESTARTING`].
    restart_pending: bool,
    /// Tell the health listener when the restarted helper is ready.
    announce_ready: bool,
    /// Told when the helper dies, restarts and is ready again.
    health: Option<HealthListener>,
    last_clip: Option<AudioClip>,
    /// Sound vectors of the latest key press, once they arrived.
    last_sound: Option<UtteranceSound>,
    last_capture: Option<CaptureTiming>,
    /// The standing setting: where to keep each microphone press, if
    /// anywhere. Read only when a press starts.
    keep_dir: Option<PathBuf>,
    /// A label for the next press, kept only if the standing setting keeps
    /// it ([`LocalTranscriber::set_keep_label`]). Taken at its key down.
    keep_label: Option<String>,
    /// A one-press practice target ([`LocalTranscriber::set_practice_keep`]).
    /// Taken at the next key down, whether that start succeeds or not.
    practice_keep: Option<crate::keep::PracticeKeep>,
    /// Number of the latest press started (never reset): the live press.
    press_seq: u64,
    /// What was written for the live press, once written.
    live_written: Option<(u64, PathBuf, String)>,
    /// The caller's phrases and context phrases, sent again to a restarted
    /// helper.
    phrases: Vec<String>,
    context: Vec<String>,
    front: Vec<String>,
    last_hypotheses: Option<Hypotheses>,
    /// What the models heard for the latest final, before any phrase.
    last_heard: Option<String>,
    /// The text of the latest final, as sent.
    last_final: Option<String>,
    /// The user's own presses, as vectors (see [`crate::exemplars`]).
    exemplars: Option<crate::exemplars::Exemplars>,
    /// A press with less audio than this is short (verdicts).
    short_press_ms: u32,
    /// The streaming model's last partial of the current utterance.
    last_partial: Option<String>,
    /// The helper's last "phrases ready" report: count and build time.
    phrases_ready: Option<(usize, f64)>,
    /// Key presses started on the current helper, and sound lines received
    /// from it (one per press, in order). The latest press's sound is in when
    /// they are equal.
    presses: u64,
    sounds: u64,
    last_error: Option<VoiceError>,
    shutting_down: bool,
    /// Release tail asked for at each key up, in ms (0: none).
    release_tail_ms: u32,
    /// Test support: fed presses advance only on
    /// [`LocalTranscriber::step_feed`], not in real time.
    stepped_feed: bool,
    /// The tail the helper granted at the latest key up.
    last_release_tail_ms: Option<u32>,
    /// Microphone presses started and whose capture ended, on this helper:
    /// capture is running while `mic_started > mic_ended`.
    mic_started: u64,
    mic_ended: u64,
    /// Release tails asked of the helper for fed audio, and answers read.
    tails_asked: u64,
    tails_answered: u64,
}

struct Proc {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    log_tail: Arc<Mutex<VecDeque<String>>>,
    /// The press being fed ([`Input::Samples`], [`Input::Wavs`]), until its
    /// end frame is sent.
    feed: Option<Arc<Feed>>,
}

/// One fed press: the feeder thread plays its audio until `end_at`
/// samples, then sends the end frame. Its fields change under the stdin
/// lock, so no audio ever follows the end frame.
struct Feed {
    stdin: Arc<Mutex<ChildStdin>>,
    /// The end frame was sent, or the press was abandoned.
    ended: AtomicBool,
    /// Samples sent so far.
    fed: AtomicU64,
    /// Samples sent at key up; `u64::MAX` while held.
    up_at: AtomicU64,
    /// End after this many samples; `u64::MAX` while held.
    end_at: AtomicU64,
    /// Which release tail answer belongs to this press (0: none asked).
    tail_no: AtomicU64,
    /// Test support: with a step gate, samples may be fed only up to the
    /// count it holds ([`LocalTranscriber::step_feed`]); `None`: real time.
    step: Option<(Mutex<u64>, Condvar)>,
}

impl Feed {
    fn new(stdin: Arc<Mutex<ChildStdin>>, stepped: bool) -> Self {
        Self {
            step: stepped.then(|| (Mutex::new(0), Condvar::new())),
            stdin,
            ended: AtomicBool::new(false),
            fed: AtomicU64::new(0),
            up_at: AtomicU64::new(u64::MAX),
            end_at: AtomicU64::new(u64::MAX),
            tail_no: AtomicU64::new(0),
        }
    }

    fn capturing(&self) -> bool {
        !self.ended.load(Ordering::SeqCst)
    }

    /// Ends the press: the end frame unless already sent. With `w`, the
    /// stdin lock already held.
    fn end_locked(&self, w: &mut ChildStdin) -> Result<(), VoiceError> {
        if self.ended.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        w.write_all(&protocol::frame(protocol::END, &[]))
            .and_then(|_| w.flush())
            .map_err(|e| VoiceError::Runtime(format!("speech helper pipe closed: {e}")))
    }

    fn end(&self) -> Result<(), VoiceError> {
        let mut w = lock(&self.stdin);
        self.end_locked(&mut w)
    }

    /// Stops feeding without an end frame (the helper is gone or quitting).
    fn abandon(&self) {
        let _w = lock(&self.stdin);
        self.ended.store(true, Ordering::SeqCst);
    }
}

struct Live {
    /// The press's number ([`State::press_seq`] at its start).
    id: u64,
    tx: Sender<TranscriptEvent>,
    session: Session,
    /// Where this press is kept, decided at its start; `None`: not kept.
    keep: Option<Keep>,
    /// Finals of this press so far, for its kept index line.
    finals: Vec<String>,
    /// Whether this press's clip arrived.
    clip: bool,
    /// A hands-free run, not a key press.
    hands_free: bool,
}

/// A press's keep decision.
struct Keep {
    dir: PathBuf,
    /// What the user was asked to say (practice mode).
    label: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock leaves plain data behind; keep going.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl LocalTranscriber {
    /// Checks that the helper and the models are installed, starts the helper
    /// and returns at once; the models load in the background (see
    /// [`readiness`](Self::readiness)). Missing models are a
    /// [`VoiceError::Unavailable`] that names the download command; nothing is
    /// downloaded.
    pub fn new(mut config: TranscriberConfig) -> Result<Self, VoiceError> {
        if matches!(config.input, Input::Microphone) {
            if let Some(t) = crate::test_audio::TestWavs::from_env() {
                // A single test file must be readable now, not at the first press.
                if let crate::test_audio::TestSource::File(_) = t.source() {
                    t.next_press()?;
                }
                eprintln!("{}", t.banner());
                config.input = Input::Wavs(t);
            }
        }
        let helper = match config.helper {
            Some(h) if h.is_file() => h,
            Some(h) => {
                return Err(VoiceError::Unavailable(format!(
                    "the speech helper was not found at {}. Build it with {}",
                    h.display(),
                    locate::BUILD_HELPER_COMMAND
                )));
            }
            None => locate::locate_helper()?,
        };
        let root = match config.models_dir {
            Some(d) => d,
            None => locate::models_dir()?,
        };
        let dirs = ModelDirs::find(&root)?;
        let mut args: Vec<std::ffi::OsString> = vec![
            "--mode".into(),
            "two-model".into(),
            "--eou-dir".into(),
            dirs.streaming.into_os_string(),
            "--tdt-dir".into(),
            dirs.offline.into_os_string(),
            "--eou-debounce-ms".into(),
            config.end_of_utterance_debounce_ms.to_string().into(),
            "--encoder-id".into(),
            ENCODER_ID.into(),
        ];
        if config.short_mode_ms > 0 {
            args.push("--short-mode-ms".into());
            args.push(config.short_mode_ms.to_string().into());
        }
        if let Some(uid) = config.mic_device.filter(|u| !u.is_empty()) {
            args.push("--mic-device".into());
            args.push(uid.into());
        }
        let t = Self::start_helper(
            HelperCommand {
                program: helper,
                args,
            },
            config.input,
            config.chunk_ms,
        )?;
        t.set_keep_audio_dir(config.keep_audio_dir);
        t.set_release_tail_ms(config.release_tail_ms);
        t.set_wake_phrase(&config.wake_phrase);
        t.set_hands_free(config.hands_free);
        if !config.phrases.is_empty() {
            t.set_phrases(config.phrases);
        }
        Ok(t)
    }

    /// Runs `command` as the helper instead of the installed one. For tests
    /// and diagnostics.
    pub fn with_command(
        command: HelperCommand,
        input: Input,
        chunk_ms: u32,
    ) -> Result<Self, VoiceError> {
        Self::start_helper(command, input, chunk_ms)
    }

    fn start_helper(
        mut command: HelperCommand,
        input: Input,
        chunk_ms: u32,
    ) -> Result<Self, VoiceError> {
        command.args.push("--live".into());
        if !matches!(input, Input::Microphone) {
            // Audio comes from the caller: the helper does not prepare the
            // audio engine ahead.
            command.args.push("--no-mic".into());
        }
        let inner = Arc::new(Inner {
            command,
            input,
            chunk: Duration::from_millis(u64::from(chunk_ms.max(10))),
            st: Mutex::new(State {
                generation: 0,
                proc: None,
                readiness: Readiness::Loading,
                mic: MicPermission::Unknown,
                sessions: VecDeque::new(),
                holding: false,
                hands_free: false,
                hands_free_tx: None,
                wake_phrase: Arc::new(Mutex::new(DEFAULT_WAKE_PHRASE.into())),
                muted: false,
                muted_press: None,
                no_speech: None,
                restart_attempts: 0,
                restarted: false,
                restart_pending: false,
                announce_ready: false,
                health: None,
                last_clip: None,
                last_sound: None,
                last_capture: None,
                keep_dir: None,
                keep_label: None,
                practice_keep: None,
                press_seq: 0,
                live_written: None,
                phrases: Vec::new(),
                context: Vec::new(),
                front: Vec::new(),
                last_hypotheses: None,
                last_heard: None,
                last_final: None,
                exemplars: None,
                short_press_ms: 1200,
                last_partial: None,
                phrases_ready: None,
                presses: 0,
                sounds: 0,
                last_error: None,
                shutting_down: false,
                release_tail_ms: 0,
                stepped_feed: false,
                last_release_tail_ms: None,
                mic_started: 0,
                mic_ended: 0,
                tails_asked: 0,
                tails_answered: 0,
            }),
            ready_cv: Condvar::new(),
            sound_cv: Condvar::new(),
            capture_cv: Condvar::new(),
        });
        {
            let mut st = lock(&inner.st);
            spawn(&inner, &mut st)?;
        }
        Ok(Self { inner })
    }

    /// Whether the models are loaded.
    pub fn readiness(&self) -> Readiness {
        lock(&self.inner.st).readiness.clone()
    }

    /// Waits until the models are loaded or loading failed. Returns the load
    /// time the helper measured.
    pub fn wait_ready(&self, timeout: Duration) -> Result<u64, VoiceError> {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.inner.st);
        loop {
            match &st.readiness {
                Readiness::Ready { load_ms } => return Ok(*load_ms),
                Readiness::Failed(e) => return Err(e.clone()),
                Readiness::Loading => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(VoiceError::Runtime(format!(
                    "speech models still loading after {} s",
                    timeout.as_secs()
                )));
            }
            st = self
                .inner
                .ready_cv
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// The standing setting (the user's `keep_audio`): keep a local copy of
    /// each microphone press in `dir` (see [`crate::keep`] and
    /// [`TranscriberConfig::keep_audio_dir`]), or of none with `None`. Read
    /// when a press starts: it applies from the next press that starts, and
    /// a press already under way stays as it was decided. Has no effect with
    /// file or sample input.
    pub fn set_keep_audio_dir(&self, dir: Option<PathBuf>) {
        lock(&self.inner.st).keep_dir = dir;
    }

    /// Keeps the next press, and that press only, in `target.dir` with
    /// `target.label` as its `said`, whatever the standing setting says
    /// (practice mode: starting practice is the consent). The next
    /// `start()` takes it, whether it succeeds or not, so it never reaches a
    /// later press; `None` clears a target not yet taken. Presses with no
    /// practice target follow only [`set_keep_audio_dir`](Self::set_keep_audio_dir).
    /// It changes nothing in recognition. Has no effect with file or sample
    /// input. Undo a take with [`discard_live_keep`](Self::discard_live_keep)
    /// or [`cancel`](Self::cancel).
    pub fn set_practice_keep(&self, target: Option<crate::keep::PracticeKeep>) {
        lock(&self.inner.st).practice_keep = target;
    }

    /// Drops the local copy of the live press: the latest press started,
    /// held or still being transcribed or already done, until the next
    /// `start()`. Nothing more of it is written, and what was already
    /// written for it (its WAV and its index line) is removed. Recognition
    /// of the press goes on. Does nothing when that press is not kept.
    pub fn discard_live_keep(&self) {
        let mut st = lock(&self.inner.st);
        discard_live(&mut st);
    }

    /// Aborts the live press: key up, as [`Transcriber::stop`], and
    /// [`discard_live_keep`](Self::discard_live_keep). Use it when the press
    /// is dropped (the talk key was part of a shortcut). The channel still
    /// closes as after `stop`.
    pub fn cancel(&self) {
        let mut st = lock(&self.inner.st);
        end_muted_press(&mut st);
        if hands_free_live(&st) {
            return;
        }
        let held = st.holding;
        self.inner.key_up(&mut st, false);
        if !held {
            // Released already: a release tail still running stops now.
            self.inner.cut_tail(&mut st);
        }
        discard_live(&mut st);
    }

    /// Test support, not for the app: the helper's latest stderr lines (at
    /// most 40), oldest first.
    #[doc(hidden)]
    pub fn helper_log(&self) -> Vec<String> {
        let st = lock(&self.inner.st);
        st.proc
            .as_ref()
            .map(|p| lock(&p.log_tail).iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Test support, not for the app: with `true`, presses of fed input
    /// ([`Input::Samples`], [`Input::Wavs`]) started from now on feed no
    /// audio in real time but only as [`step_feed`](Self::step_feed) allows,
    /// so tests decide exactly how much was fed at key up, in a release
    /// tail, or at a cancel. No effect on the microphone.
    #[doc(hidden)]
    pub fn set_stepped_feed(&self, on: bool) {
        lock(&self.inner.st).stepped_feed = on;
    }

    /// Test support, not for the app: lets the live fed press (stepped, see
    /// [`set_stepped_feed`](Self::set_stepped_feed)) feed `ms` more of its
    /// audio, and waits, at most `timeout`, until it did, reached its end
    /// (key up plus the tail), or stopped capturing. Returns the samples
    /// fed so far in that press; 0 without a stepped fed press.
    #[doc(hidden)]
    pub fn step_feed(&self, ms: u32, timeout: Duration) -> u64 {
        let f = {
            let st = lock(&self.inner.st);
            st.proc.as_ref().and_then(|p| p.feed.clone())
        };
        let Some(f) = f else { return 0 };
        let Some((allowed, cv)) = &f.step else {
            return 0;
        };
        let target = {
            let mut a = lock(allowed);
            *a += samples_of(ms);
            cv.notify_all();
            *a
        };
        let deadline = Instant::now() + timeout;
        loop {
            let fed = f.fed.load(Ordering::SeqCst);
            let end_at = f.end_at.load(Ordering::SeqCst);
            if fed >= target.min(end_at) || !f.capturing() || Instant::now() >= deadline {
                return fed;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The hands-free channel (README, "Hands-free and mute"): whether
    /// hands-free capture runs ([`HandsFreeEvent::Listening`], for the
    /// indicator) and the utterances that said the wake phrase. Hands-free
    /// listening runs only while it is on and this channel is read; taking
    /// it again replaces the earlier one.
    pub fn hands_free_events(&self) -> Receiver<HandsFreeEvent> {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut st = lock(&self.inner.st);
        st.hands_free_tx = Some(tx);
        if hands_free_live(&st) {
            // The run in progress reports to the old channel: end it; the
            // next one starts on the new channel once it is done.
            self.inner.key_up(&mut st, false);
        } else {
            resume_hands_free(&self.inner, &mut st);
        }
        rx
    }

    /// Turns hands-free listening on or off ([`TranscriberConfig::hands_free`]).
    /// Off ends a run at once (an utterance being said still gets its final
    /// if it said the wake phrase). A key press always wins: it ends the run,
    /// and the run starts again when the press is done.
    pub fn set_hands_free(&self, on: bool) {
        let mut st = lock(&self.inner.st);
        st.hands_free = on;
        if on {
            resume_hands_free(&self.inner, &mut st);
        } else if hands_free_live(&st) {
            self.inner.key_up(&mut st, false);
        }
    }

    /// Whether hands-free capture is running now: the microphone is open
    /// without the key.
    pub fn is_listening(&self) -> bool {
        hands_free_live(&lock(&self.inner.st))
    }

    /// Sets the wake phrase ([`TranscriberConfig::wake_phrase`]); it applies
    /// from the next utterance.
    pub fn set_wake_phrase(&self, phrase: &str) {
        let st = lock(&self.inner.st);
        *lock(&st.wake_phrase) = phrase.to_string();
    }

    /// Mutes or unmutes. Muted, nothing is captured: a press in progress or
    /// a hands-free run ends at once (as a cancel, without its tail), a new
    /// press tells the helper nothing and gives the result of a press with
    /// no speech (an end of utterance and an empty final at key up), and
    /// [`last_no_speech_reason`](Self::last_no_speech_reason) says
    /// [`NoSpeechReason::Muted`]. Unmuted, hands-free listening resumes if on.
    pub fn set_muted(&self, muted: bool) {
        let mut st = lock(&self.inner.st);
        st.muted = muted;
        if muted {
            self.inner.key_up(&mut st, false);
            self.inner.cut_tail(&mut st);
        } else {
            resume_hands_free(&self.inner, &mut st);
        }
    }

    /// Told when the helper dies, while it restarts (with backoff,
    /// [`RESTART_BACKOFF_MS`]), when it is ready again, and when speech is
    /// off for good. Called with the state lock held: the listener must not
    /// call back into the transcriber (send on a channel).
    pub fn set_health_listener(&self, listener: Option<HealthListener>) {
        lock(&self.inner.st).health = listener;
    }

    /// True while the helper is dead and a restart waits or loads.
    pub fn is_restarting(&self) -> bool {
        let st = lock(&self.inner.st);
        st.restart_pending || (st.announce_ready && st.readiness == Readiness::Loading)
    }

    /// Whether the microphone is muted ([`set_muted`](Self::set_muted)).
    pub fn is_muted(&self) -> bool {
        lock(&self.inner.st).muted
    }

    /// Why the latest key press gave no speech without listening:
    /// [`NoSpeechReason::Muted`] for a press taken while muted; `None` for
    /// a press that listened.
    pub fn last_no_speech_reason(&self) -> Option<NoSpeechReason> {
        lock(&self.inner.st).no_speech
    }

    /// Sets the release tail ([`TranscriberConfig::release_tail_ms`]), from
    /// the next key up. 0 to [`MAX_RELEASE_TAIL_MS`]; more is taken as that.
    pub fn set_release_tail_ms(&self, ms: u32) {
        lock(&self.inner.st).release_tail_ms = ms.min(MAX_RELEASE_TAIL_MS);
    }

    /// Whether the latest press is still capturing audio: from key down
    /// until capture really ends, which after key up includes the release
    /// tail. The microphone is in use while this is true, so keep showing
    /// the listening state until it turns false (or the press's channel
    /// closes); after key up the press's final always comes after it.
    pub fn is_capturing(&self) -> bool {
        capturing(&self.inner, &lock(&self.inner.st))
    }

    /// Waits until [`is_capturing`](Self::is_capturing) is false, at most
    /// `timeout`. Returns whether capture ended.
    pub fn wait_capture_ended(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.inner.st);
        loop {
            if !capturing(&self.inner, &st) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            st = self
                .inner
                .capture_cv
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// The release tail given at the latest key up, in ms: 0 when speech
    /// had already ended (or for a cancel, or with the tail off), else the
    /// tail set. `None` before the helper said (or while the key is held).
    pub fn last_release_tail_ms(&self) -> Option<u32> {
        lock(&self.inner.st).last_release_tail_ms
    }

    /// Replaces the phrases the recognizer should prefer: app names and
    /// routine triggers, spelled as the matcher knows them. A final close to
    /// one of them in text, whose audio fits it about as well as what the
    /// model heard, becomes that phrase, exactly as given here. Setting a
    /// list only normalises its strings (no model), so it is in use at once
    /// and never delays a press; the cost per final does not grow with the
    /// list beyond a text comparison. Empty: none.
    pub fn set_phrases(&self, phrases: Vec<String>) {
        let mut st = lock(&self.inner.st);
        st.phrases = phrases;
        st.phrases_ready = None;
        if let Some(p) = &st.proc {
            let body = serde_json::to_vec(&st.phrases).unwrap_or_default();
            let _ = write_frame(&p.stdin, &protocol::frame(protocol::PHRASES, &body));
        }
    }

    /// Labels the next key press with the command the user was shown, for
    /// a press the standing setting keeps: when
    /// [`LocalTranscriber::set_keep_audio_dir`] has a directory as the press
    /// starts, its `index.jsonl` line gets `"said": <label>` and
    /// `"practice": true`. The label is taken by the next `start()` and used
    /// for that press only; `None` clears a label not yet taken. It never
    /// makes a press kept: for practice whatever the setting, use
    /// [`LocalTranscriber::set_practice_keep`]. Changes nothing in recognition.
    pub fn set_keep_label(&self, label: Option<String>) {
        lock(&self.inner.st).keep_label = label;
    }

    /// Replaces the front-app phrases: the commands about the app that is
    /// in front now ("close Slack", "quit Slack", "hide Slack", its menu
    /// commands), spelled as the matcher knows them. Call it when the
    /// frontmost app changes, before the next press; pass an empty list
    /// when no app is in front or it has no phrases. They are compared
    /// together with the other lists and are preferred a little more
    /// (README, "Preferring known phrases"): each final scores all of them,
    /// whatever the text similarity, and one may replace what was heard
    /// with a smaller acoustic lead than other phrases need. Bounded: an
    /// exact phrase heard wins, and every guard of [`crate::phrase_guard`]
    /// applies as for any phrase. At most 64 are used.
    pub fn set_front_phrases(&self, phrases: Vec<String>) {
        let mut st = lock(&self.inner.st);
        st.front = phrases;
        if let Some(p) = &st.proc {
            let body = serde_json::to_vec(&st.front).unwrap_or_default();
            let _ = write_frame(&p.stdin, &protocol::frame(protocol::FRONT, &body));
        }
    }

    /// Replaces the context phrases: words that make sense only now, such
    /// as yes/no/okay while a confirmation prompt is open. They are compared
    /// together with [`LocalTranscriber::set_phrases`]'s list, from the next
    /// final on, until replaced; pass an empty list when the prompt closes.
    pub fn set_context_phrases(&self, phrases: Vec<String>) {
        let mut st = lock(&self.inner.st);
        st.context = phrases;
        if let Some(p) = &st.proc {
            let body = serde_json::to_vec(&st.context).unwrap_or_default();
            let _ = write_frame(&p.stdin, &protocol::frame(protocol::CONTEXT, &body));
        }
    }

    /// The number of phrases in use and the time the helper took to prepare
    /// them, once the last list set is in use. `None` before.
    pub fn phrases_ready(&self) -> Option<(usize, f64)> {
        lock(&self.inner.st).phrases_ready
    }

    /// What the models heard for the latest final, before any phrase of the
    /// caller's replaced it: the raw transcript. Equal to the final's text
    /// when no phrase replaced it. Use it where only exact words may count,
    /// such as answering a confirmation prompt. `None` before the current
    /// press's first final, or when the helper did not report it. With a
    /// phrase list set, the same text also arrives on the channel as
    /// `TranscriptUpdate::Heard` just before each `Final`.
    pub fn last_heard(&self) -> Option<String> {
        lock(&self.inner.st).last_heard.clone()
    }

    /// How the last final compared with the phrases: what the model heard,
    /// the phrase that replaced it, and the best phrases with scores. `None`
    /// without phrases, or before the current press's final.
    pub fn last_hypotheses(&self) -> Option<Hypotheses> {
        lock(&self.inner.st).last_hypotheses.clone()
    }

    /// Capture timing of the last microphone press: time from key down to
    /// the first captured sample, and how the tail at key up went. `None`
    /// until the helper reported it for the current press (it comes before
    /// the final), and for file or sample input.
    pub fn last_capture(&self) -> Option<CaptureTiming> {
        lock(&self.inner.st).last_capture.clone()
    }

    /// Microphone permission as the helper last read it. `Unknown` until the
    /// helper reported it, and always for [`Input::Samples`] helpers that do
    /// not report it.
    pub fn mic_permission(&self) -> MicPermission {
        lock(&self.inner.st).mic
    }

    /// The last error that did not stop the transcriber (the helper exited and
    /// was restarted, microphone refused, no input device). Cleared on read.
    pub fn take_error(&self) -> Option<VoiceError> {
        lock(&self.inner.st).last_error.take()
    }

    /// Waits until the sound vectors of the latest key press were computed
    /// (they follow its final, off the final's path), then returns them, as
    /// [`Transcriber::last_utterance_sound`] does. `None` on timeout, when the
    /// press had no audio, or when computing them failed.
    pub fn wait_utterance_sound(&self, timeout: Duration) -> Option<UtteranceSound> {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.inner.st);
        while st.sounds < st.presses {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || st.proc.is_none() {
                return None;
            }
            st = self
                .inner
                .sound_cv
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        st.last_sound.clone()
    }

    /// Hands over the user's exemplars (see [`crate::exemplars`]), or
    /// `None` to stop comparing. The app owns them and their storage; it
    /// adds to its copy and sets it again (setting is a move, no I/O).
    pub fn set_exemplars(&self, exemplars: Option<crate::exemplars::Exemplars>) {
        lock(&self.inner.st).exemplars = exemplars;
    }

    /// Presses with less audio than this are short (default 1200 ms): only
    /// short presses are compared with the exemplars.
    pub fn set_short_press_ms(&self, ms: u32) {
        lock(&self.inner.st).short_press_ms = ms;
    }

    /// The latest press's verdict: how sure the recognizer and the
    /// exemplars are of its command ([`crate::exemplars::PressVerdict`]:
    /// `short`, `confidence`, `score_lead`, `sound_lead`, `source`,
    /// `command`). Waits for the press's sound vectors (about 35 ms after
    /// its final) up to `timeout`; without them, or without exemplars, the
    /// verdict rests on the recognizer alone. `None` before the press's
    /// first final. The `Final` event already carries the recognizer's part
    /// ([`FinalInfo`]); this adds the sound match, which comes later.
    pub fn wait_press_verdict(&self, timeout: Duration) -> Option<crate::exemplars::PressVerdict> {
        let sound = self.wait_utterance_sound(timeout);
        let st = lock(&self.inner.st);
        let text = st.last_final.clone()?;
        let short = st.last_clip.as_ref().is_some_and(|c| {
            (c.samples.len() as u64) * 1000
                < u64::from(st.short_press_ms) * u64::from(c.sample_rate)
        });
        let listed: std::collections::HashSet<String> = st
            .phrases
            .iter()
            .chain(&st.context)
            .chain(&st.front)
            .map(|p| crate::exemplars::normalize(p))
            .collect();
        let key = crate::exemplars::normalize(&text);
        let h = st.last_hypotheses.as_ref();
        let side = crate::exemplars::RecognizerSide {
            text: &text,
            is_phrase: !key.is_empty() && listed.contains(&key),
            low_confidence: h.is_some_and(|h| h.low_confidence),
            lead: h.and_then(|h| h.lead),
            short,
            best_candidate: h
                .filter(|h| h.chosen.is_none())
                .and_then(|h| h.candidates.first())
                .filter(|(_, score)| *score >= -PHRASE_MARGIN)
                .map(|(p, _)| p.as_str()),
        };
        let store = st.exemplars.as_ref();
        let sound_match = match (short, store, &sound) {
            (true, Some(e), Some(s)) if s.encoder == e.encoder() => {
                e.nearest(&s.utterance, |c| listed.contains(c))
            }
            _ => None,
        };
        Some(crate::exemplars::verdict(&side, sound_match, store))
    }
}

/// The helper's default phrase margin (`--phrase-margin`): a best phrase
/// scoring further below what was heard is no candidate for a verdict.
const PHRASE_MARGIN: f32 = 8.0;

/// Starts a helper process and its reader threads. Called with the state lock.
fn spawn(inner: &Arc<Inner>, st: &mut State) -> Result<(), VoiceError> {
    let mut child = Command::new(&inner.command.program)
        .args(&inner.command.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            VoiceError::Unavailable(format!(
                "cannot start the speech helper {}: {e}",
                inner.command.program.display()
            ))
        })?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        return Err(VoiceError::Runtime("speech helper has no pipes".into()));
    };
    st.generation += 1;
    let generation = st.generation;
    let log_tail = Arc::new(Mutex::new(VecDeque::new()));
    let tail = Arc::clone(&log_tail);
    std::thread::spawn(move || keep_tail(stderr, &tail));
    let inner2 = Arc::clone(inner);
    std::thread::spawn(move || read_events(&inner2, generation, stdout));
    st.proc = Some(Proc {
        child,
        stdin: Arc::new(Mutex::new(stdin)),
        log_tail,
        feed: None,
    });
    if let Some(p) = &st.proc {
        for (tag, list) in [
            (protocol::PHRASES, &st.phrases),
            (protocol::CONTEXT, &st.context),
            (protocol::FRONT, &st.front),
        ] {
            if !list.is_empty() {
                let body = serde_json::to_vec(list).unwrap_or_default();
                let _ = write_frame(&p.stdin, &protocol::frame(tag, &body));
            }
        }
    }
    st.readiness = Readiness::Loading;
    st.presses = 0;
    st.sounds = 0;
    st.mic_started = 0;
    st.mic_ended = 0;
    st.tails_asked = 0;
    st.tails_answered = 0;
    Ok(())
}

/// Keeps the last 40 lines of helper stderr in memory, for error messages.
fn keep_tail(stderr: impl Read, tail: &Mutex<VecDeque<String>>) {
    let mut r = BufReader::new(stderr);
    let mut line = String::new();
    while r.read_line(&mut line).unwrap_or(0) > 0 {
        let mut t = lock(tail);
        t.push_back(line.trim_end().to_string());
        if t.len() > 40 {
            t.pop_front();
        }
        line.clear();
    }
}

fn tail_text(p: &Proc) -> String {
    let t = lock(&p.log_tail);
    if t.is_empty() {
        String::new()
    } else {
        format!(
            "; helper log: {}",
            t.iter().cloned().collect::<Vec<_>>().join(" | ")
        )
    }
}

fn write_frame(stdin: &Mutex<ChildStdin>, bytes: &[u8]) -> Result<(), VoiceError> {
    let mut w = lock(stdin);
    w.write_all(bytes)
        .and_then(|_| w.flush())
        .map_err(|e| VoiceError::Runtime(format!("speech helper pipe closed: {e}")))
}

fn read_events(inner: &Arc<Inner>, generation: u64, stdout: impl Read) {
    let mut r = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut st = lock(&inner.st);
        if st.generation != generation {
            return;
        }
        match protocol::parse_line(trimmed) {
            Ok(l) => handle_line(inner, &mut st, l),
            Err(e) => st.last_error = Some(VoiceError::Runtime(e)),
        }
    }
    helper_exited(inner, generation);
}

fn send_all(live: &Live, events: Vec<TranscriptEvent>) {
    for e in events {
        // The caller may have dropped the receiver; that is fine.
        let _ = live.tx.send(e);
    }
}

/// What a final carries of the press verdict's recognizer side: short by
/// the same limit as [`LocalTranscriber::wait_press_verdict`] (but from the
/// helper's audio length, known at the final, where the verdict waits for
/// the clip), and the hypotheses' low confidence.
fn final_info(audio_ms: Option<u32>, short_press_ms: u32, h: Option<&Hypotheses>) -> FinalInfo {
    let audio_ms = audio_ms.unwrap_or(0);
    FinalInfo {
        short: audio_ms > 0 && audio_ms < short_press_ms,
        low_confidence: h.is_some_and(|h| h.low_confidence),
        audio_ms,
    }
}

fn handle_line(inner: &Arc<Inner>, st: &mut State, l: HelperLine) {
    let now = now_ms();
    match l {
        HelperLine::Ready { load_ms } => {
            st.readiness = Readiness::Ready { load_ms };
            if std::mem::take(&mut st.announce_ready) {
                tell(st, HelperHealth::Ready);
            }
            inner.ready_cv.notify_all();
            resume_hands_free(inner, st);
        }
        HelperLine::Mic(p) => st.mic = p,
        HelperLine::Hypotheses(h) => st.last_hypotheses = Some(h),
        HelperLine::PhrasesReady { count, build_ms } => st.phrases_ready = Some((count, build_ms)),
        HelperLine::Capture(c) => {
            // One line per microphone press, so a real press shows where its
            // first audio went. No transcript in it.
            eprintln!("reflex-voice: capture: {c}");
            st.last_capture = Some(c);
            st.mic_ended = (st.mic_ended + 1).min(st.mic_started);
            inner.capture_cv.notify_all();
        }
        HelperLine::Tail { ms } => {
            st.last_release_tail_ms = Some(ms);
            if !matches!(inner.input, Input::Microphone) {
                st.tails_answered += 1;
                let no = st.tails_answered;
                if let Some(f) = st.proc.as_ref().and_then(|p| p.feed.clone()) {
                    let mut w = lock(&f.stdin);
                    if f.capturing() && f.tail_no.load(Ordering::SeqCst) == no {
                        let end_at = f.up_at.load(Ordering::SeqCst) + samples_of(ms);
                        f.end_at.fetch_min(end_at, Ordering::SeqCst);
                        if f.fed.load(Ordering::SeqCst) >= end_at {
                            if let Err(e) = f.end_locked(&mut w) {
                                st.last_error = Some(e);
                            }
                        }
                    }
                }
                inner.capture_cv.notify_all();
            }
        }
        HelperLine::Partial { text, at_unix_ms } => {
            st.last_partial = Some(text.clone());
            if let Some(live) = st.sessions.front_mut() {
                let evs = live.session.partial(text, at_unix_ms.unwrap_or(now));
                send_all(live, evs);
            }
        }
        HelperLine::Eou { at_unix_ms } => {
            if let Some(live) = st.sessions.front_mut() {
                let evs = live.session.end_of_utterance(at_unix_ms.unwrap_or(now));
                send_all(live, evs);
            }
        }
        HelperLine::Final {
            text,
            at_unix_ms,
            heard,
            partial,
            audio_ms,
        } => {
            let mut reported = heard;
            let mut heard = reported.clone().unwrap_or_else(|| text.clone());
            let partial = partial
                .or_else(|| st.last_partial.take())
                .unwrap_or_default();
            st.last_partial = None;
            let mut text = text;
            // The two models can disagree: a negation or correction the
            // streaming partial heard and the final model dropped wins,
            // phrase list or not ("don't confirm" never becomes "Confirm.").
            if let Some(why) = crate::phrase_guard::partial_wins(&heard, &partial) {
                let h = st.last_hypotheses.get_or_insert_with(|| Hypotheses {
                    heard: heard.clone(),
                    chosen: None,
                    candidates: Vec::new(),
                    compute_ms: 0.0,
                    encode_ms: 0.0,
                    search_ms: 0.0,
                    refused: None,
                    lead: None,
                    short: false,
                    low_confidence: false,
                });
                h.chosen = None;
                h.refused = Some(why);
                text = partial.clone();
                heard = partial.clone();
                reported = Some(partial.clone());
            }
            // The last word on a phrase replacing what was heard: never
            // when it could change the meaning (crate::phrase_guard).
            if text != heard {
                if let Some(why) = crate::phrase_guard::refuse(&text, &heard, &partial) {
                    if let Some(h) = st.last_hypotheses.as_mut() {
                        h.chosen = None;
                        h.refused = Some(why);
                    }
                    text = heard.clone();
                }
            }
            st.last_heard = reported.clone();
            st.last_final = Some(text.clone());
            // With a phrase list set, what was heard goes just before the
            // final; unreported, nothing (the consumer treats it as unknown).
            let lists = !st.phrases.is_empty() || !st.context.is_empty() || !st.front.is_empty();
            let heard_event = if lists { reported } else { None };
            let info = final_info(audio_ms, st.short_press_ms, st.last_hypotheses.as_ref());
            if let Some(live) = st.sessions.front_mut() {
                if live.keep.is_some() && !text.is_empty() {
                    live.finals.push(text.clone());
                }
                let evs =
                    live.session
                        .final_heard(text, heard_event, info, at_unix_ms.unwrap_or(now));
                send_all(live, evs);
            }
        }
        HelperLine::Clip {
            started_unix_ms,
            samples,
        } => {
            if let Some(live) = st.sessions.front_mut() {
                live.clip = true;
            }
            st.last_clip = Some(AudioClip {
                started_unix_ms,
                sample_rate: crate::audio::SAMPLE_RATE,
                samples,
            });
        }
        HelperLine::Done => {
            if st.sessions.len() <= 1 {
                // Nothing is open after this press: no capture either.
                st.mic_ended = st.mic_started;
                inner.capture_cv.notify_all();
            }
            if let Some(mut live) = st.sessions.pop_front() {
                // Written before the channel closes, so a caller that saw it
                // close finds the file; a discard after that removes it.
                if let (Some(keep), true, Input::Microphone, Some(clip)) =
                    (live.keep.take(), live.clip, &inner.input, &st.last_clip)
                {
                    match crate::keep::write_press(
                        &keep.dir,
                        clip,
                        &live.finals.join(" "),
                        st.last_capture.as_ref(),
                        keep.label.as_deref(),
                    ) {
                        Ok(file) => st.live_written = Some((live.id, keep.dir, file)),
                        Err(e) => eprintln!("reflex-voice: keep audio: {e}"),
                    }
                }
                let evs = live.session.done(now);
                send_all(&live, evs);
                if live.hands_free && live.session.is_failed() {
                    // It could not record (permission, no input): no retry
                    // loop; the cause is in take_error.
                    st.hands_free = false;
                }
                // Dropping `live` closes the caller's channel.
            }
            resume_hands_free(inner, st);
            if st.restarted {
                // The restarted helper finished a key press: it may restart
                // again, from the first attempt.
                st.restarted = false;
                st.restart_attempts = 0;
            }
        }
        HelperLine::Error { kind, message } => {
            // These end a key press that recorded nothing: its channel closes
            // without a final and the caller reads the cause from take_error.
            let press_failed = match kind.as_str() {
                "not_permitted" | "permission_requested" => {
                    st.last_error = Some(VoiceError::NotPermitted);
                    true
                }
                "no_input" => {
                    st.last_error = Some(VoiceError::Unavailable(message));
                    true
                }
                "load" => {
                    let e = VoiceError::Unavailable(message);
                    st.last_error = Some(e.clone());
                    st.readiness = Readiness::Failed(e);
                    inner.ready_cv.notify_all();
                    false
                }
                _ => {
                    st.last_error = Some(VoiceError::Runtime(message));
                    false
                }
            };
            if press_failed {
                if let Some(live) = st.sessions.front_mut() {
                    live.session.fail();
                }
                st.mic_ended = (st.mic_ended + 1).min(st.mic_started);
                inner.capture_cv.notify_all();
            }
        }
        HelperLine::Sound { sound, error, .. } => {
            st.sounds += 1;
            // A late line for an earlier press is not the latest press's sound.
            if st.sounds == st.presses {
                st.last_sound = sound;
            }
            if let Some(e) = error {
                st.last_error = Some(VoiceError::Runtime(format!("sound vectors: {e}")));
            }
            inner.sound_cv.notify_all();
        }
        HelperLine::Other(_) => {}
    }
}

fn helper_exited(inner: &Arc<Inner>, generation: u64) {
    let mut st = lock(&inner.st);
    if st.generation != generation || st.shutting_down {
        return;
    }
    let Some(mut p) = st.proc.take() else { return };
    // Give the exit status a moment to be collected for the message.
    let status = (0..50)
        .find_map(|_| match p.child.try_wait() {
            Ok(Some(s)) => Some(s.to_string()),
            _ => {
                std::thread::sleep(Duration::from_millis(10));
                None
            }
        })
        .unwrap_or_else(|| {
            let _ = p.child.kill();
            let _ = p.child.wait();
            "killed".into()
        });
    exit_locked(inner, &mut st, p, &status);
}

/// The helper of `st.proc` is found dead at a key down (its pipe may still
/// be open): handled as its exit. True when it was dead.
fn reap_if_dead(inner: &Arc<Inner>, st: &mut State) -> bool {
    let status = match st.proc.as_mut().map(|p| p.child.try_wait()) {
        Some(Ok(Some(s))) => s.to_string(),
        _ => return false,
    };
    let Some(p) = st.proc.take() else {
        return false;
    };
    // Its reader thread's late report is for an old helper: ignored.
    st.generation += 1;
    exit_locked(inner, st, p, &status);
    true
}

/// How long each restart in a row waits after the helper died, in ms:
/// the first at once, then with backoff. After the last, speech is off
/// until the app restarts. A key press completed on a restarted helper
/// starts the count again.
pub const RESTART_BACKOFF_MS: [u64; 3] = [0, 500, 2000];

/// The error of a key down while the helper is restarting.
pub const SPEECH_RESTARTING: &str = "speech is restarting";

/// What the health listener is told ([`LocalTranscriber::set_health_listener`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperHealth {
    /// The helper died and is being restarted: attempt `attempt` of `of`.
    Restarting {
        /// This attempt, from 1.
        attempt: u32,
        /// How many are allowed in a row.
        of: u32,
    },
    /// A restarted helper is ready again.
    Ready,
    /// Speech is off until the app restarts, and why.
    Failed(String),
}

/// Called with the transcriber's state lock held: it must not call back
/// into the transcriber.
pub type HealthListener = Arc<dyn Fn(HelperHealth) + Send + Sync>;

fn tell(st: &State, h: HelperHealth) {
    if let Some(f) = &st.health {
        f(h);
    }
}

/// The helper `p` is gone: its presses end, and it is restarted with
/// backoff ([`RESTART_BACKOFF_MS`]) or speech is off.
fn exit_locked(inner: &Arc<Inner>, st: &mut State, mut p: Proc, status: &str) {
    if let Some(f) = p.feed.take() {
        f.abandon();
    }
    // Audio of the open key presses was in the helper and is lost: close
    // their channels.
    st.sessions.clear();
    st.holding = false;
    st.mic_ended = st.mic_started;
    let why = format!("speech helper exited ({status}){}", tail_text(&p));
    if matches!(st.readiness, Readiness::Failed(_)) {
        return;
    }
    let of = RESTART_BACKOFF_MS.len() as u32;
    if st.restart_attempts < of {
        let delay = RESTART_BACKOFF_MS[st.restart_attempts as usize];
        st.restart_attempts += 1;
        let attempt = st.restart_attempts;
        st.restarted = true;
        st.announce_ready = true;
        st.readiness = Readiness::Loading;
        st.last_error = Some(VoiceError::Runtime(format!(
            "{why}; restarted (attempt {attempt} of {of})"
        )));
        tell(st, HelperHealth::Restarting { attempt, of });
        if delay == 0 {
            restart_now(inner, st);
        } else {
            st.restart_pending = true;
            let weak = Arc::downgrade(inner);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(delay));
                let Some(inner) = weak.upgrade() else { return };
                let mut st = lock(&inner.st);
                if st.restart_pending && !st.shutting_down && st.proc.is_none() {
                    restart_now(&inner, &mut st);
                }
            });
        }
    } else {
        let e =
            format!("{why}, after {of} restarts in a row; speech is off until the app restarts");
        st.readiness = Readiness::Failed(VoiceError::Runtime(e.clone()));
        tell(st, HelperHealth::Failed(e));
    }
    inner.ready_cv.notify_all();
    inner.sound_cv.notify_all();
    inner.capture_cv.notify_all();
}

fn restart_now(inner: &Arc<Inner>, st: &mut State) {
    st.restart_pending = false;
    if let Err(e) = spawn(inner, st) {
        tell(st, HelperHealth::Failed(e.to_string()));
        st.readiness = Readiness::Failed(e);
    }
    inner.ready_cv.notify_all();
}

/// Plays `samples` then silence in real time, one chunk per period, until
/// `feed.end_at` samples (set at key up), then sends the end frame at once;
/// stops at once when the press ends otherwise. Each chunk goes out when
/// its last sample would have been said, and the last one stops exactly at
/// `end_at`. The checks run under the stdin lock, so no audio follows the
/// end frame.
fn feed(samples: Arc<[f32]>, chunk: Duration, feed: Arc<Feed>, inner: Weak<Inner>) {
    let rate = f64::from(crate::audio::SAMPLE_RATE);
    let n = (chunk.as_secs_f64() * rate).round().max(1.0) as u64;
    let t0 = Instant::now();
    loop {
        let fed = feed.fed.load(Ordering::SeqCst);
        let mut len = n.min(feed.end_at.load(Ordering::SeqCst).saturating_sub(fed));
        if let Some((allowed, cv)) = &feed.step {
            // Test support: no further than the steps allow.
            let mut a = lock(allowed);
            while *a <= fed && feed.capturing() {
                a = cv
                    .wait_timeout(a, Duration::from_millis(10))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            len = len.min(a.saturating_sub(fed));
        } else {
            let due = t0 + Duration::from_secs_f64((fed + len) as f64 / rate);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        let mut w = lock(&feed.stdin);
        if !feed.capturing() {
            break;
        }
        // The tail may have been shortened meanwhile.
        let end_at = feed.end_at.load(Ordering::SeqCst);
        let len = len.min(end_at.saturating_sub(fed)) as usize;
        if len > 0 {
            let from = (fed as usize).min(samples.len());
            let mut part = samples[from..(from + len).min(samples.len())].to_vec();
            part.resize(len, 0.0);
            if w.write_all(&protocol::audio_frame(&part)).is_err() || w.flush().is_err() {
                feed.ended.store(true, Ordering::SeqCst);
                break;
            }
            feed.fed.fetch_add(len as u64, Ordering::SeqCst);
        }
        if fed + len as u64 >= end_at {
            let _ = feed.end_locked(&mut w);
            break;
        }
    }
    if let Some(inner) = inner.upgrade() {
        let _st = lock(&inner.st);
        inner.capture_cv.notify_all();
    }
}

fn capturing(inner: &Inner, st: &State) -> bool {
    match &inner.input {
        Input::Microphone => st.mic_started > st.mic_ended,
        Input::Samples(_) | Input::Wavs(_) => st
            .proc
            .as_ref()
            .and_then(|p| p.feed.as_ref())
            .is_some_and(|f| f.capturing()),
    }
}

/// Forgets the live press's keep decision and removes what was written for
/// it. Called with the state lock, so it never runs during a write.
fn discard_live(st: &mut State) {
    let id = st.press_seq;
    if let Some(live) = st.sessions.iter_mut().find(|l| l.id == id) {
        live.keep = None;
        live.finals.clear();
    }
    if st.live_written.as_ref().is_some_and(|(w, _, _)| *w == id) {
        if let Some((_, dir, file)) = st.live_written.take() {
            if let Err(e) = crate::keep::remove_press(&dir, &file) {
                eprintln!("reflex-voice: discard kept press: {e}");
            }
        }
    }
}

impl Inner {
    /// Key up. With `tail`, capture may go on for the release tail (the
    /// helper decides); without it (a cancel), capture stops at once.
    fn key_up(&self, st: &mut State, tail: bool) {
        if !st.holding {
            return;
        }
        st.holding = false;
        let now = now_ms();
        if let Some(live) = st.sessions.back_mut() {
            let evs = live.session.key_up(now);
            send_all(live, evs);
        }
        let tail_ms = if tail { st.release_tail_ms } else { 0 };
        if tail_ms == 0 {
            st.last_release_tail_ms = Some(0);
        }
        let Some(p) = st.proc.as_mut() else { return };
        let result = match &self.input {
            Input::Microphone => write_frame(
                &p.stdin,
                &protocol::frame(protocol::MIC_STOP, &tail_ms.to_le_bytes()),
            ),
            Input::Samples(_) | Input::Wavs(_) => match p.feed.clone() {
                None => write_frame(&p.stdin, &protocol::frame(protocol::END, &[])),
                Some(f) if tail_ms == 0 => f.end(),
                Some(f) => {
                    // Feed on for at most the tail asked; the helper's
                    // answer may shorten it (speech had ended: none).
                    let mut w = lock(&p.stdin);
                    if f.capturing() {
                        st.tails_asked += 1;
                        let fed = f.fed.load(Ordering::SeqCst);
                        f.up_at.store(fed, Ordering::SeqCst);
                        f.end_at.store(fed + samples_of(tail_ms), Ordering::SeqCst);
                        f.tail_no.store(st.tails_asked, Ordering::SeqCst);
                        w.write_all(&protocol::frame(protocol::TAIL, &tail_ms.to_le_bytes()))
                            .and_then(|_| w.flush())
                            .map_err(|e| {
                                VoiceError::Runtime(format!("speech helper pipe closed: {e}"))
                            })
                    } else {
                        Ok(())
                    }
                }
            },
        };
        if let Err(e) = result {
            st.last_error = Some(e);
        }
    }

    /// Ends a release tail in progress at once (cancel, or a new key down).
    fn cut_tail(&self, st: &mut State) {
        let Some(p) = st.proc.as_mut() else { return };
        let result = match &self.input {
            Input::Microphone if st.mic_started > st.mic_ended => write_frame(
                &p.stdin,
                &protocol::frame(protocol::MIC_STOP, &0u32.to_le_bytes()),
            ),
            Input::Microphone => Ok(()),
            Input::Samples(_) | Input::Wavs(_) => match p.feed.take() {
                Some(f) => f.end(),
                None => Ok(()),
            },
        };
        if let Err(e) = result {
            st.last_error = Some(e);
        }
    }
}

/// Samples in `ms` milliseconds of 16 kHz audio.
fn samples_of(ms: u32) -> u64 {
    u64::from(ms) * u64::from(crate::audio::SAMPLE_RATE) / 1000
}

/// Starts a press (a key press or a hands-free run) on the helper: the
/// press before it, held or in its tail, ends first. `live` is queued only
/// once the helper was told.
fn begin(inner: &Arc<Inner>, st: &mut State, live: Live) -> Result<(), VoiceError> {
    // A refused microphone is not refused here from what the helper said
    // before: the user may have granted it since. The helper reads the
    // permission again at each press; a refused press closes its channel
    // without a final and `take_error` says `NotPermitted`.
    // A second key down without a key up ends the first press, and a
    // key down during a release tail ends the tail: the new press
    // starts clean.
    inner.key_up(st, false);
    inner.cut_tail(st);
    let stepped = st.stepped_feed;
    let Some(p) = st.proc.as_mut() else {
        return Err(VoiceError::Runtime("speech helper is not running".into()));
    };
    // The test files are read before anything is sent, so a bad file
    // fails this press cleanly.
    let played: Option<Arc<[f32]>> = match &inner.input {
        Input::Microphone => None,
        Input::Samples(samples) => Some(Arc::clone(samples)),
        Input::Wavs(w) => Some(Arc::from(w.next_press()?.1)),
    };
    match played {
        None => {
            write_frame(&p.stdin, &protocol::frame(protocol::MIC_START, &[]))?;
            st.mic_started += 1;
        }
        Some(samples) => {
            write_frame(
                &p.stdin,
                &protocol::frame(protocol::BEGIN, &now_ms().to_le_bytes()),
            )?;
            let f = Arc::new(Feed::new(Arc::clone(&p.stdin), stepped));
            p.feed = Some(Arc::clone(&f));
            let (chunk, weak) = (inner.chunk, Arc::downgrade(inner));
            std::thread::spawn(move || feed(samples, chunk, f, weak));
        }
    }
    st.sessions.push_back(live);
    st.holding = true;
    st.presses += 1;
    st.last_partial = None;
    Ok(())
}

/// Whether the press held now is a hands-free run.
fn hands_free_live(st: &State) -> bool {
    st.holding && st.sessions.back().is_some_and(|l| l.hands_free)
}

/// Key up for a press taken while muted: its end of utterance and empty
/// final, then its channel closes.
fn end_muted_press(st: &mut State) {
    if let Some((tx, mut session)) = st.muted_press.take() {
        let now = now_ms();
        for e in session.key_up(now).into_iter().chain(session.done(now)) {
            let _ = tx.send(e);
        }
    }
}

/// Starts a hands-free run when it should run and nothing else is on the
/// helper: on, unmuted, its channel taken, the helper ready and idle.
fn resume_hands_free(inner: &Arc<Inner>, st: &mut State) {
    let idle = st.sessions.is_empty() && !st.holding && st.muted_press.is_none();
    let ready = matches!(st.readiness, Readiness::Ready { .. }) && st.proc.is_some();
    if !st.hands_free || st.muted || !idle || !ready || st.shutting_down {
        return;
    }
    let Some(out) = st.hands_free_tx.clone() else {
        return;
    };
    if out.send(HandsFreeEvent::Listening(true)).is_err() {
        // Nobody reads it any more: do not listen for nobody.
        st.hands_free_tx = None;
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let wake = Arc::clone(&st.wake_phrase);
    std::thread::spawn(move || crate::hands_free::forward(rx, out, wake));
    let live = Live {
        id: 0,
        tx,
        session: Session::new(),
        keep: None,
        finals: Vec::new(),
        clip: false,
        hands_free: true,
    };
    // On failure `live` is dropped: the forwarder says Listening(false).
    if let Err(e) = begin(inner, st, live) {
        st.last_error = Some(e);
    }
}

impl Transcriber for LocalTranscriber {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        let inner = &self.inner;
        let mut st = lock(&inner.st);
        // The keep decision for this press, taken first so a one-press
        // target never outlives this call, even when it fails.
        let practice = st.practice_keep.take();
        let label = st.keep_label.take();
        // This call is the live press from now on, even if it fails: a
        // discard never reaches an earlier one.
        st.press_seq += 1;
        st.live_written = None;
        let keep = match (&inner.input, practice) {
            (Input::Microphone, Some(p)) => Some(Keep {
                dir: p.dir,
                label: Some(p.label),
            }),
            (Input::Microphone, None) => st.keep_dir.clone().map(|dir| Keep { dir, label }),
            _ => None,
        };
        // A helper that died without its pipe closing is found here, at
        // the latest.
        reap_if_dead(inner, &mut st);
        if let Readiness::Failed(e) = &st.readiness {
            return Err(e.clone());
        }
        if st.restart_pending || st.proc.is_none() {
            return Err(VoiceError::Runtime(SPEECH_RESTARTING.into()));
        }
        end_muted_press(&mut st);
        let (tx, rx) = std::sync::mpsc::channel();
        if st.muted {
            // Nothing is captured: the helper is not even told. The key up
            // gives the press its empty final, as for a press with no speech.
            inner.key_up(&mut st, false);
            inner.cut_tail(&mut st);
            st.no_speech = Some(NoSpeechReason::Muted);
            st.last_clip = None;
            st.muted_press = Some((tx, Session::new()));
            return Ok(rx);
        }
        st.no_speech = None;
        let live = Live {
            id: st.press_seq,
            tx,
            session: Session::new(),
            keep,
            finals: Vec::new(),
            clip: false,
            hands_free: false,
        };
        begin(inner, &mut st, live)?;
        st.last_sound = None;
        st.last_capture = None;
        st.last_hypotheses = None;
        st.last_heard = None;
        st.last_final = None;
        st.last_release_tail_ms = None;
        Ok(rx)
    }

    fn stop(&self) {
        let mut st = lock(&self.inner.st);
        end_muted_press(&mut st);
        if !hands_free_live(&st) {
            self.inner.key_up(&mut st, true);
        }
    }

    fn last_utterance_audio(&self) -> Option<AudioClip> {
        lock(&self.inner.st).last_clip.clone()
    }

    /// The final model's encoder output, mean-pooled over the latest press
    /// and over each word it recognized. Computed in the helper after the
    /// final; `None` until then (see
    /// [`LocalTranscriber::wait_utterance_sound`]).
    fn last_utterance_sound(&self) -> Option<UtteranceSound> {
        lock(&self.inner.st).last_sound.clone()
    }
}

impl Drop for LocalTranscriber {
    fn drop(&mut self) {
        let proc = {
            let mut st = lock(&self.inner.st);
            st.shutting_down = true;
            self.inner.key_up(&mut st, false);
            st.sessions.clear();
            st.proc.take()
        };
        let Some(mut p) = proc else { return };
        if let Some(f) = p.feed.take() {
            f.abandon();
        }
        let _ = write_frame(&p.stdin, &protocol::frame(protocol::QUIT, &[]));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = p.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = p.child.kill();
        let _ = p.child.wait();
    }
}

#[cfg(test)]
mod final_info_tests {
    use super::*;

    fn hypotheses(low_confidence: bool) -> Hypotheses {
        Hypotheses {
            heard: "back".into(),
            chosen: None,
            candidates: Vec::new(),
            compute_ms: 0.0,
            encode_ms: 0.0,
            search_ms: 0.0,
            refused: None,
            lead: None,
            short: true,
            low_confidence,
        }
    }

    #[test]
    fn a_final_is_short_only_when_its_length_is_known_and_under_the_limit() {
        let h = hypotheses(true);
        let i = final_info(Some(640), 1200, Some(&h));
        assert_eq!(
            i,
            FinalInfo {
                short: true,
                low_confidence: true,
                audio_ms: 640
            }
        );
        assert!(!final_info(Some(1200), 1200, None).short);
        // A helper that gives no length: unknown, never short.
        assert_eq!(
            final_info(None, 1200, Some(&hypotheses(false))),
            FinalInfo::default()
        );
    }
}
