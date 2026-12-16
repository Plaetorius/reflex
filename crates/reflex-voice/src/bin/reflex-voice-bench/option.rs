//! `SpeechOption`: one speech-to-text setup under test. Private to the
//! benchmark binary. The future `Transcriber` implementation will wrap
//! whichever option wins; nothing outside this crate sees this trait.

use reflex_types::TranscriptUpdate;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Something an option reports, stamped with the instant the benchmark
/// process received it.
#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    /// A partial, end of utterance or final: the `update` of the
    /// `TranscriptEvent` the `Transcriber` will emit. The benchmark stamps
    /// it with the instant it was received instead of `at_unix_ms`.
    Transcript(TranscriptUpdate),
    /// Every event for the current utterance has been sent.
    Done,
    /// Diagnostics from the option (where latency goes), kept verbatim in
    /// the per-utterance results.
    Trace(serde_json::Value),
    /// Resource usage of the process that runs the models.
    Usage(Usage),
    /// The option failed. The text is shown to the human.
    Error(String),
}

/// Resource usage of a process, cumulative since it started.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    /// User CPU seconds.
    pub user_s: f64,
    /// System CPU seconds.
    pub sys_s: f64,
    /// Peak resident set size in bytes (`ru_maxrss`).
    pub max_rss_bytes: u64,
    /// Peak physical footprint in bytes, the figure Activity Monitor shows as
    /// "Memory". Includes memory Core ML maps for the Neural Engine that RSS
    /// can miss. `None` if the platform did not report it.
    pub peak_phys_footprint_bytes: Option<u64>,
}

/// A speech-to-text setup under test.
///
/// The runner calls `begin`, then `push_audio` with consecutive chunks paced
/// like a live microphone, then `end` (key up), and reads events from the
/// receiver returned by `events` until `Ev::Done`.
pub trait SpeechOption {
    /// Short name used on the command line and in results.
    fn name(&self) -> &str;
    /// Human description: models, files, compute units, chunking.
    fn detail(&self) -> String;
    /// Wall time to load the models, in milliseconds.
    fn load_ms(&self) -> f64;
    /// The receiver for this option's events. Called once.
    fn events(&mut self) -> Receiver<(Instant, Ev)>;
    /// Key down: a new utterance starts.
    fn begin(&mut self) -> Result<(), String>;
    /// More audio, 16 kHz mono f32.
    fn push_audio(&mut self, samples: &[f32]) -> Result<(), String>;
    /// Key up: flush, emit what is left, then `Ev::Done`.
    fn end(&mut self) -> Result<(), String>;
    /// Asks for an `Ev::Usage` of the process running the models. Returns
    /// `false` if the option cannot report usage.
    fn request_usage(&mut self) -> bool;
    /// Which process `Ev::Usage` describes, for the results.
    fn usage_scope(&self) -> &'static str;
}

/// Waits for the next event matching `pred`, keeping the others in `seen`.
pub fn wait_for(
    rx: &Receiver<(Instant, Ev)>,
    timeout: Duration,
    seen: &mut Vec<(Instant, Ev)>,
    pred: impl Fn(&Ev) -> bool,
) -> Result<(Instant, Ev), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((t, ev)) => {
                if pred(&ev) {
                    return Ok((t, ev));
                }
                if let Ev::Error(e) = &ev {
                    return Err(e.clone());
                }
                seen.push((t, ev));
            }
            Err(RecvTimeoutError::Timeout) => return Err(format!("timed out after {timeout:?}")),
            Err(RecvTimeoutError::Disconnected) => return Err("option stopped responding".into()),
        }
    }
}

/// A scripted option for tests and dry runs. It needs no model.
///
/// For each utterance it takes the next script line. While audio arrives it
/// emits a partial with one more word of the line per `ms_per_word` of audio,
/// and at key up it emits end of utterance and the whole line as the final,
/// after `final_delay`.
pub struct FakeOption {
    script: std::collections::VecDeque<String>,
    current: Vec<String>,
    samples_seen: usize,
    words_sent: usize,
    ms_per_word: u32,
    final_delay: Duration,
    tx: Sender<(Instant, Ev)>,
    rx: Option<Receiver<(Instant, Ev)>>,
}

impl FakeOption {
    /// A fake that answers the given lines in order.
    pub fn new(script: Vec<String>, ms_per_word: u32, final_delay: Duration) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        FakeOption {
            script: script.into(),
            current: Vec::new(),
            samples_seen: 0,
            words_sent: 0,
            ms_per_word: ms_per_word.max(1),
            final_delay,
            tx,
            rx: Some(rx),
        }
    }

    fn send(&self, ev: Ev) {
        let _ = self.tx.send((Instant::now(), ev));
    }
}

impl SpeechOption for FakeOption {
    fn name(&self) -> &str {
        "fake"
    }
    fn detail(&self) -> String {
        format!(
            "scripted fake, one partial word per {} ms of audio, final after {:?}",
            self.ms_per_word, self.final_delay
        )
    }
    fn load_ms(&self) -> f64 {
        0.0
    }
    fn events(&mut self) -> Receiver<(Instant, Ev)> {
        self.rx.take().expect("events() is called once")
    }
    fn begin(&mut self) -> Result<(), String> {
        let line = self.script.pop_front().unwrap_or_default();
        self.current = line.split_whitespace().map(str::to_string).collect();
        self.samples_seen = 0;
        self.words_sent = 0;
        Ok(())
    }
    fn push_audio(&mut self, samples: &[f32]) -> Result<(), String> {
        self.samples_seen += samples.len();
        let words = (self.samples_seen / (16 * self.ms_per_word as usize)).min(self.current.len());
        if words > self.words_sent {
            self.words_sent = words;
            self.send(Ev::Transcript(TranscriptUpdate::Partial(
                self.current[..words].join(" "),
            )));
        }
        Ok(())
    }
    fn end(&mut self) -> Result<(), String> {
        std::thread::sleep(self.final_delay);
        self.send(Ev::Transcript(TranscriptUpdate::EndOfUtterance));
        self.send(Ev::Transcript(TranscriptUpdate::final_text(
            self.current.join(" "),
        )));
        self.send(Ev::Done);
        Ok(())
    }
    fn request_usage(&mut self) -> bool {
        self.send(Ev::Usage(crate::usage::self_usage()));
        true
    }
    fn usage_scope(&self) -> &'static str {
        "reflex-voice-bench process (the fake runs in-process)"
    }
}
