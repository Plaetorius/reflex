//! The app's side of the log: [`RequestLog`] implements
//! [`reflex_types::Recorder`] and appends what the app did to the same file
//! the CLI labels and reports on.

use crate::corrections;
use crate::error::Result;
use crate::hash::{Hasher, SALT_FILE};
use crate::record::Record;
use crate::sound;
use crate::store::{
    Store, ACTIONS_FILE, CORRECTIONS_FILE, REQUESTS_FILE, RESOLUTIONS_FILE, SOUNDS_FILE,
};
use reflex_types::{
    ActionRecord, CorrectionRecord, Recorder, RequestRecord, ResolutionRecord, SoundRecord,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Environment variable that turns on hashed request text when set to `1`.
pub const HASH_ENV: &str = "REFLEX_LOG_HASH";

/// Options for [`RequestLog`]. Everything is off by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogOptions {
    /// Store a salted hash of each request instead of its words. Labeling
    /// and `misses` then show hashes, which makes the H1 study impractical;
    /// identical requests still group together.
    pub hash_requests: bool,
    /// Also append every [`ActionRecord`] to `actions.jsonl` beside the
    /// request log: the seven clocks, the gate's decision, the confirmation
    /// and retries of each action. Typed text is never written: see
    /// [`RequestLog::write_action`].
    pub record_actions: bool,
}

impl LogOptions {
    /// Defaults, with `hash_requests` on when [`HASH_ENV`] is `1`.
    pub fn from_env() -> Self {
        LogOptions {
            hash_requests: hash_from_env(),
            record_actions: false,
        }
    }
}

/// True when [`HASH_ENV`] is set to `1`.
pub fn hash_from_env() -> bool {
    std::env::var_os(HASH_ENV).is_some_and(|v| v == "1")
}

/// Appends each [`RequestRecord`] as one JSON line (`kind: run`) to the
/// request log, each [`SoundRecord`] to `sounds.jsonl` beside it, each
/// [`CorrectionRecord`] to `corrections.jsonl`, each [`ResolutionRecord`]
/// to `resolutions.jsonl`, and, when enabled, each [`ActionRecord`] to
/// `actions.jsonl`.
///
/// Text logging is on by default; [`RequestLog::set_text_logging`] turns it
/// off (see there for what is then dropped).
///
/// [`RequestLog::off`] is the log switched off: it writes nothing at all,
/// sounds and corrections included.
///
/// Safe to share between threads (`Send + Sync`). Every append takes the
/// file's exclusive lock, opens the file afresh and writes the whole line
/// at once, so it never interleaves with other appenders and never lands on
/// a file that a `label` rewrite is replacing. [`Recorder`] methods cannot
/// return errors: failures are counted in [`RequestLog::errors`], and the
/// `write_*` methods return them.
#[derive(Debug)]
pub struct RequestLog {
    /// `None` when the log is off.
    requests: Option<Store>,
    sounds: Option<Store>,
    corrections: Option<Store>,
    actions: Option<Store>,
    resolutions: Option<Store>,
    hasher: Option<Hasher>,
    /// False when the log keeps no request text.
    text: AtomicBool,
    errors: AtomicU64,
}

impl RequestLog {
    /// A log at `~/Library/Application Support/Reflex/logs/requests.jsonl`
    /// (home resolved now, at run time).
    pub fn open_default(options: LogOptions) -> Result<Self> {
        Self::open(Store::default_path()?, options)
    }

    /// A log at `path`. With `record_actions`, actions go to
    /// `actions.jsonl` in the same directory. With `hash_requests`, the salt
    /// is loaded or created in the same directory.
    pub fn open(path: impl Into<PathBuf>, options: LogOptions) -> Result<Self> {
        let path = path.into();
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let hasher = if options.hash_requests {
            Some(Hasher::load_or_create(&dir)?)
        } else {
            None
        };
        Ok(RequestLog {
            actions: options
                .record_actions
                .then(|| Store::new(dir.join(ACTIONS_FILE))),
            sounds: Some(Store::new(dir.join(SOUNDS_FILE))),
            corrections: Some(Store::new(dir.join(CORRECTIONS_FILE))),
            resolutions: Some(Store::new(dir.join(RESOLUTIONS_FILE))),
            requests: Some(Store::new(path)),
            hasher,
            text: AtomicBool::new(true),
            errors: AtomicU64::new(0),
        })
    }

    /// The log switched off: every method succeeds and writes nothing, no
    /// file or directory is created.
    pub fn off() -> Self {
        RequestLog {
            requests: None,
            sounds: None,
            corrections: None,
            actions: None,
            resolutions: None,
            hasher: None,
            text: AtomicBool::new(true),
            errors: AtomicU64::new(0),
        }
    }

    /// True unless this is [`RequestLog::off`].
    pub fn is_on(&self) -> bool {
        self.requests.is_some()
    }

    /// The request log file; empty when the log is off.
    pub fn path(&self) -> &Path {
        self.requests.as_ref().map_or(Path::new(""), Store::path)
    }

    /// The correction log file, when the log is on.
    pub fn corrections_path(&self) -> Option<&Path> {
        self.corrections.as_ref().map(Store::path)
    }

    /// The sound log file, when the log is on.
    pub fn sounds_path(&self) -> Option<&Path> {
        self.sounds.as_ref().map(Store::path)
    }

    /// Turns text logging on or off, from the next record on. With it off,
    /// no request text and no slot value reaches any file:
    ///
    /// - requests are written with an empty text;
    /// - correction records (all text) are not written;
    /// - sound records keep their vectors and lose their entity names;
    /// - action records lose the request, every text of the action but
    ///   roles and identifiers, the check predicate and the error;
    /// - resolution records keep intents, routines, verbs, apps, slot names
    ///   and types, and lose every slot value
    ///   ([`ResolutionRecord::without_values`]).
    pub fn set_text_logging(&self, on: bool) {
        self.text.store(on, Ordering::SeqCst);
    }

    /// [`RequestLog::set_text_logging`] as a builder.
    pub fn with_text_logging(self, on: bool) -> Self {
        self.set_text_logging(on);
        self
    }

    /// True unless text logging was turned off.
    pub fn text_logging(&self) -> bool {
        self.text.load(Ordering::SeqCst)
    }

    /// The resolution log file, when the log is on.
    pub fn resolutions_path(&self) -> Option<&Path> {
        self.resolutions.as_ref().map(Store::path)
    }

    /// The action log file, when actions are recorded.
    pub fn actions_path(&self) -> Option<&Path> {
        self.actions.as_ref().map(Store::path)
    }

    /// Appends one request record.
    pub fn write_request(&self, run: &RequestRecord) -> Result<()> {
        let Some(store) = &self.requests else {
            return Ok(());
        };
        let mut record = Record::from_run(run);
        if !self.text_logging() {
            record.text = String::new();
            if let Some(r) = record.run.as_mut() {
                r.request = String::new();
            }
        } else if let Some(h) = &self.hasher {
            record.text = h.hash(&run.request);
            record.hashed = true;
        }
        store.append(&record)
    }

    /// Appends one correction record to `corrections.jsonl`. In hashed mode
    /// the raw and corrected transcripts and each heard and canonical text
    /// are hashed with the request salt.
    pub fn write_correction(&self, record: &CorrectionRecord) -> Result<()> {
        let Some(store) = &self.corrections else {
            return Ok(());
        };
        if !self.text_logging() {
            return Ok(());
        }
        store.append_json(&corrections::for_storage(record, self.hasher.as_ref()))
    }

    /// Appends one sound record to `sounds.jsonl`: vectors packed as
    /// base64 little-endian `f32` with their dimension, never audio or a
    /// transcript. In hashed mode each entity name is hashed with the same
    /// salt as the requests.
    pub fn write_sound(&self, sound: &SoundRecord) -> Result<()> {
        let Some(store) = &self.sounds else {
            return Ok(());
        };
        let line = if self.text_logging() {
            sound::encode(sound, self.hasher.as_ref())
        } else {
            let mut s = sound.clone();
            for e in &mut s.entities {
                e.entity = String::new();
            }
            sound::encode(&s, None)
        };
        store.append_raw_line(line.as_bytes())
    }

    /// Appends one action record, when actions are recorded.
    ///
    /// Typed text values are never written, whatever the mode: the action
    /// passes through [`redact_typed`], which hides the text of `Type`, the
    /// value of `AxSet`, a key press that types a character and every
    /// `Call` argument under a free-text key, and removes that text from the
    /// check predicate and the error. In hashed mode the request is hashed
    /// and, as with text logging off, every text of the action but roles
    /// and identifiers, the predicate and the error are replaced.
    pub fn write_action(&self, action: &ActionRecord) -> Result<()> {
        let Some(store) = &self.actions else {
            return Ok(());
        };
        let mut a = redact_typed(action);
        if !self.text_logging() {
            a = without_text(&a);
        } else if let Some(h) = &self.hasher {
            // Titles, URLs, predicates and errors can hold slot values,
            // which hashed mode drops like the resolution log does.
            a = without_text(&a);
            a.request = h.hash(&action.request);
        }
        store.append_json(&a)
    }

    /// Appends one resolution record to `resolutions.jsonl`. Slot values
    /// follow the request text: in hashed mode or with text logging off
    /// they are dropped and only slot names and types are kept
    /// ([`ResolutionRecord::without_values`]).
    pub fn write_resolution(&self, record: &ResolutionRecord) -> Result<()> {
        let Some(store) = &self.resolutions else {
            return Ok(());
        };
        if self.hasher.is_some() || !self.text_logging() {
            store.append_json(&record.without_values())
        } else {
            store.append_json(record)
        }
    }

    /// Appends that failed since this log was opened.
    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    fn count(&self, r: Result<()>) {
        if r.is_err() {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Recorder for RequestLog {
    fn record(&self, record: &ActionRecord) {
        self.count(self.write_action(record));
    }

    fn record_request(&self, record: &RequestRecord) {
        self.count(self.write_request(record));
    }

    fn record_sound(&self, record: &SoundRecord) {
        self.count(self.write_sound(record));
    }

    fn record_correction(&self, record: &CorrectionRecord) {
        self.count(self.write_correction(record));
    }

    fn record_resolution(&self, record: &ResolutionRecord) {
        self.count(self.write_resolution(record));
    }
}

/// An action record with no text that may come from the request: the
/// request emptied; in the action, every string but roles and identifiers
/// replaced by [`REDACTED`] (key chords, app ids and scrolls are kept as
/// they carry no request text); the check predicate and the error replaced.
fn without_text(record: &ActionRecord) -> ActionRecord {
    use reflex_types::StepAction as A;
    let mut r = record.clone();
    r.request = String::new();
    if !matches!(r.action, A::Launch(_) | A::Quit(_) | A::Scroll { .. }) {
        fn walk(v: &mut serde_json::Value, key: Option<&str>) {
            match v {
                serde_json::Value::String(s) if !matches!(key, Some("role" | "identifier")) => {
                    *s = REDACTED.to_owned();
                }
                serde_json::Value::Array(xs) => xs.iter_mut().for_each(|x| walk(x, key)),
                serde_json::Value::Object(m) => {
                    for (k, x) in m.iter_mut() {
                        walk(x, Some(k.as_str()));
                    }
                }
                _ => {}
            }
        }
        // A press is kept unless it types a character: `redact_typed` has
        // already replaced that one.
        if !matches!(r.action, A::Press(_)) {
            let mut v = serde_json::to_value(&r.action).unwrap_or(serde_json::Value::Null);
            walk(&mut v, None);
            if let Ok(a) = serde_json::from_value(v) {
                r.action = a;
            } else {
                r.action = A::Type(REDACTED.to_owned());
            }
        }
    }
    if let Some(c) = r.check.as_mut() {
        c.predicate = REDACTED.to_owned();
    }
    r.error = r.error.map(|_| REDACTED.to_owned());
    r
}

/// What replaces typed text in an action record.
pub const REDACTED: &str = "<redacted>";

/// `record` with every typed text value removed.
///
/// - The action becomes [`reflex_types::StepAction::redacted`]: the text of
///   `Type`, the value of `AxSet` and a key press that types a character are
///   replaced by [`REDACTED`].
/// - A `Call` keeps its name and its arguments, except the values under the
///   gate's free-text keys ([`reflex_gate::FREE_TEXT_KEYS`]: `text`,
///   `body`, `message` and similar), which are message content.
/// - Each hidden value is also replaced wherever it appears in the check
///   predicate and the error, which render slot values.
pub fn redact_typed(record: &ActionRecord) -> ActionRecord {
    use reflex_types::StepAction;
    let mut out = record.clone();
    let mut hidden: Vec<String> = Vec::new();
    match &record.action {
        StepAction::Type(text) => hidden.push(text.clone()),
        StepAction::AxSet { value, .. } => hidden.push(value.clone()),
        StepAction::Call { name, args } => {
            let mut kept = args.clone();
            for (key, value) in kept.iter_mut() {
                if reflex_gate::FREE_TEXT_KEYS.contains(&key.to_lowercase().as_str()) {
                    hidden.push(std::mem::replace(value, REDACTED.to_owned()));
                }
            }
            out.action = StepAction::Call {
                name: name.clone(),
                args: kept,
            };
        }
        _ => {}
    }
    if !matches!(record.action, StepAction::Call { .. }) {
        out.action = record.action.redacted();
    }
    // A single character is too short to search for without destroying the
    // rest of the text; it is hidden in the action only.
    hidden.retain(|h| h.trim().chars().count() > 1);
    let scrub = |s: &mut String| {
        for h in &hidden {
            if s.contains(h.as_str()) {
                *s = s.replace(h.as_str(), REDACTED);
            }
        }
    };
    if let Some(check) = out.check.as_mut() {
        scrub(&mut check.predicate);
    }
    if let Some(error) = out.error.as_mut() {
        scrub(error);
    }
    out
}

/// Deletes the request log at `requests_path` and everything kept beside
/// it: `sounds.jsonl`, `corrections.jsonl`, `resolutions.jsonl`,
/// `actions.jsonl` and the hash salt. Each log is
/// removed under its own exclusive lock. Returns the file names removed.
/// Writers that append afterwards start new, empty files.
pub fn forget(requests_path: &Path) -> Result<Vec<&'static str>> {
    let mut removed = Vec::new();
    let sibling = |name: &str| requests_path.with_file_name(name);
    if Store::new(requests_path).remove()? {
        removed.push(REQUESTS_FILE);
    }
    for name in [
        SOUNDS_FILE,
        CORRECTIONS_FILE,
        RESOLUTIONS_FILE,
        ACTIONS_FILE,
    ] {
        if Store::new(sibling(name)).remove()? {
            removed.push(name);
        }
    }
    let salt = sibling(SALT_FILE);
    match std::fs::remove_file(&salt) {
        Ok(()) => removed.push(SALT_FILE),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(crate::Error::io("delete", &salt)(e)),
    }
    Ok(removed)
}
