use crate::corrections::CorrectionReview;
use crate::error::Error;
use crate::time;
use reflex_types::{RequestRecord, RoutineId, Tier};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// How a request reached the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Spoken, then transcribed, and captured by hand.
    Voice,
    /// Typed, and captured by hand.
    Typed,
    /// Handled by the running Reflex app, which logged it itself.
    App,
}

impl Source {
    /// The lowercase name used in the file and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Voice => "voice",
            Source::Typed => "typed",
            Source::App => "app",
        }
    }
}

impl FromStr for Source {
    type Err = Error;

    /// Parses `voice` or `typed`. `app` is not accepted: only the app's
    /// recorder writes app records.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "voice" => Ok(Source::Voice),
            "typed" => Ok(Source::Typed),
            _ => Err(Error::Usage("--source must be voice or typed".into())),
        }
    }
}

/// A human judgement about one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    /// The cheapest tier that would resolve the request.
    pub tier: Tier,
    /// The routine the request maps to, if any (often none at tier 3).
    pub routine: Option<RoutineId>,
    /// Whether the resulting action could be undone.
    pub reversible: bool,
}

/// One logged request: captured by hand, or handled by the app.
///
/// On disk every line has a `kind`: `captured` (the default when the field
/// is missing, which keeps files from before the field readable) or `run`.
/// A `run` line is the app's [`RequestRecord`] with `kind`, `ts`, `label`
/// and `request_hashed` added; [`Record::id`] and [`Record::text`] are its
/// `request_id` and `request`.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Unique identifier. For an app record, the request id.
    pub id: String,
    /// When the request was logged (for an app record, when the user's
    /// request ended), UTC ISO 8601.
    pub ts: String,
    /// How the request arrived.
    pub source: Source,
    /// The request text, or its hash when [`Record::hashed`]. Private:
    /// never put it in an error or a log.
    pub text: String,
    /// True when `text` is a salted hash, not the request itself.
    pub hashed: bool,
    /// The label, once the user has given one.
    pub label: Option<Label>,
    /// The user's review of the transcript corrections of this request,
    /// given in `label`.
    pub correction_review: Option<CorrectionReview>,
    /// What the app did, for a request the app handled. Its `request_id`
    /// and `request` are overridden by [`Record::id`] and [`Record::text`]
    /// when written.
    pub run: Option<RequestRecord>,
}

impl Record {
    /// A new unlabeled hand-captured record stamped with the current time.
    pub fn new(source: Source, text: impl Into<String>) -> Self {
        Self::at(time::now_utc(), source, text)
    }

    /// A new unlabeled hand-captured record with an explicit timestamp.
    pub fn at(ts: impl Into<String>, source: Source, text: impl Into<String>) -> Self {
        Record {
            id: new_id(),
            ts: ts.into(),
            source,
            text: text.into(),
            hashed: false,
            label: None,
            correction_review: None,
            run: None,
        }
    }

    /// An unlabeled record of a request the app handled.
    pub fn from_run(run: &RequestRecord) -> Self {
        let ms = run.request_end_unix_ms;
        Record {
            id: run.request_id.clone(),
            ts: time::format_unix((ms / 1000) as i64, (ms % 1000) as u32),
            source: Source::App,
            text: run.request.clone(),
            hashed: false,
            label: None,
            correction_review: None,
            run: Some(run.clone()),
        }
    }

    /// `captured` or `run`, as written in the `kind` field.
    pub fn kind(&self) -> &'static str {
        if self.run.is_some() {
            "run"
        } else {
            "captured"
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize)]
struct CapturedLine {
    #[serde(default)]
    kind: Option<String>,
    id: String,
    ts: String,
    source: Source,
    text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    text_hashed: bool,
    #[serde(default)]
    label: Option<Label>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correction_review: Option<CorrectionReview>,
}

#[derive(Serialize, Deserialize)]
struct RunLine {
    kind: String,
    ts: String,
    #[serde(default)]
    label: Option<Label>,
    #[serde(default, skip_serializing_if = "is_false")]
    request_hashed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    correction_review: Option<CorrectionReview>,
    #[serde(flatten)]
    run: RequestRecord,
}

impl Serialize for Record {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.run {
            None => CapturedLine {
                kind: Some("captured".into()),
                id: self.id.clone(),
                ts: self.ts.clone(),
                source: self.source,
                text: self.text.clone(),
                text_hashed: self.hashed,
                label: self.label.clone(),
                correction_review: self.correction_review.clone(),
            }
            .serialize(s),
            Some(run) => {
                let mut run = run.clone();
                run.request_id.clone_from(&self.id);
                run.request.clone_from(&self.text);
                RunLine {
                    kind: "run".into(),
                    ts: self.ts.clone(),
                    label: self.label.clone(),
                    request_hashed: self.hashed,
                    correction_review: self.correction_review.clone(),
                    run,
                }
                .serialize(s)
            }
        }
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        // Error messages stay generic: serde's own can quote the line.
        let kind = match v.get("kind") {
            None | Some(serde_json::Value::Null) => "captured",
            Some(k) => k
                .as_str()
                .ok_or_else(|| D::Error::custom("kind is not a string"))?,
        };
        match kind {
            "captured" => {
                let l = CapturedLine::deserialize(v)
                    .map_err(|_| D::Error::custom("not a valid captured record"))?;
                if l.source == Source::App {
                    return Err(D::Error::custom("a captured record cannot have source app"));
                }
                Ok(Record {
                    id: l.id,
                    ts: l.ts,
                    source: l.source,
                    text: l.text,
                    hashed: l.text_hashed,
                    label: l.label,
                    correction_review: l.correction_review,
                    run: None,
                })
            }
            "run" => {
                let l = RunLine::deserialize(v)
                    .map_err(|_| D::Error::custom("not a valid run record"))?;
                Ok(Record {
                    id: l.run.request_id.clone(),
                    ts: l.ts,
                    source: Source::App,
                    text: l.run.request.clone(),
                    hashed: l.request_hashed,
                    label: l.label,
                    correction_review: l.correction_review,
                    run: Some(l.run),
                })
            }
            _ => Err(D::Error::custom("unknown kind")),
        }
    }
}

fn new_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("r{nanos:x}-{:x}-{n:x}", std::process::id())
}

/// The tier's number as the user sees it: 1, 2 or 3.
pub fn tier_number(tier: Tier) -> u8 {
    match tier {
        Tier::Reflex => 1,
        Tier::Decide => 2,
        Tier::Plan => 3,
    }
}

/// The tier for a number 1, 2 or 3.
pub fn tier_from_number(n: u8) -> Option<Tier> {
    match n {
        1 => Some(Tier::Reflex),
        2 => Some(Tier::Decide),
        3 => Some(Tier::Plan),
        _ => None,
    }
}
