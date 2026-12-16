//! The app's side of the log: [`RequestLog`] implements
//! [`reflex_types::Recorder`] and appends what the app did to the same file
//! the CLI labels and reports on.

use crate::error::Result;
use crate::hash::Hasher;
use crate::record::Record;
use crate::store::{Store, ACTIONS_FILE};
use reflex_types::{ActionRecord, Recorder, RequestRecord};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
    /// request log. Action records hold the actions as rendered, which can
    /// include typed text (secure fields are redacted by the caller).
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
/// request log, and, when enabled, each [`ActionRecord`] to a second file.
///
/// Safe to share between threads (`Send + Sync`). Every append takes the
/// log's shared lock, opens the file afresh and writes the whole line at
/// once, so it never interleaves with other appenders and never lands on a
/// file that a `label` rewrite is replacing. [`Recorder`] methods cannot
/// return errors: failures are counted in [`RequestLog::errors`], and the
/// `write_*` methods return them.
#[derive(Debug)]
pub struct RequestLog {
    requests: Store,
    actions: Option<Store>,
    hasher: Option<Hasher>,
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
            requests: Store::new(path),
            hasher,
            errors: AtomicU64::new(0),
        })
    }

    /// The request log file.
    pub fn path(&self) -> &Path {
        self.requests.path()
    }

    /// The action log file, when actions are recorded.
    pub fn actions_path(&self) -> Option<&Path> {
        self.actions.as_ref().map(Store::path)
    }

    /// Appends one request record.
    pub fn write_request(&self, run: &RequestRecord) -> Result<()> {
        let mut record = Record::from_run(run);
        if let Some(h) = &self.hasher {
            record.text = h.hash(&run.request);
            record.hashed = true;
        }
        self.requests.append(&record)
    }

    /// Appends one action record, when actions are recorded. In hashed mode
    /// the request is hashed and the action passes through
    /// [`reflex_types::StepAction::redacted`], so no typed text is kept.
    pub fn write_action(&self, action: &ActionRecord) -> Result<()> {
        let Some(store) = &self.actions else {
            return Ok(());
        };
        match &self.hasher {
            None => store.append_json(action),
            Some(h) => {
                let mut a = action.clone();
                a.request = h.hash(&action.request);
                a.action = action.action.redacted();
                store.append_json(&a)
            }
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
}
