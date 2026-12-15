//! The gate itself.

use crate::normalize::{normalize, normalize_joined, percent_decode, split_identifier};
use crate::words::{BACK_OUT_WORDS, FREE_TEXT_KEYS, RISK_WORDS};
use reflex_types::{GateDecision, GateInput, SafetyGate, Selector, StepAction, Verdict};
use std::collections::{HashMap, HashSet};

/// Countdown of a confirmation when none is configured, in milliseconds.
pub const DEFAULT_COUNTDOWN_MS: u64 = 3000;

/// Advisory score at or above which the gate confirms, when none is
/// configured.
pub const DEFAULT_ADVISORY_THRESHOLD: f32 = 0.5;

/// One entry of the word index: a normalized word or phrase.
#[derive(Debug, Clone)]
struct Entry {
    /// The phrase split into words.
    words: Vec<String>,
    /// The phrase, words joined by one space. Used in reasons.
    name: String,
    /// True when the entry came from [`WordGate::with_extra_words`].
    extra: bool,
}

/// How a piece of text is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Text shown to a person: a label, a title, a list item.
    Label,
    /// Text written for machines: an identifier, a call name, an argument, a
    /// URL. Also read split at case changes, so `postMessage` holds `post`.
    Machine,
}

/// The deterministic safety gate.
///
/// `WordGate` decides from a fixed, multilingual list of words for
/// irreversible actions, the declared risk label, the secure-field flag and
/// an advisory score. There is no model in it. Every rule can only add a
/// confirmation, except the back-out rule (see [`SafetyGate::assess`] on this
/// type), which the specification requires and which cannot override a
/// declared risk or a secure field.
///
/// Rules, in the order they are reported:
///
/// | Rule | Reason | Effect |
/// |---|---|---|
/// | `target_secure` is `Some(true)` | `secure-field` | Confirm |
/// | `target_secure` is `None` and the action writes text (`Type`, `AxSet`) | `secure-unknown` | Confirm |
/// | `declared_risk` is a non-empty string | `declared:<label>` | Confirm |
/// | `advisory_score` is NaN or at or above the threshold | `advisory:<score>` | Confirm |
/// | A built-in risk word or phrase appears in scanned text | `word:<word>` | Confirm |
/// | A configured extra word appears in scanned text | `extra:<word>` | Confirm |
/// | A press, click or choose whose whole label is a back-out word | `back-out:<label>` | Allow, unless `secure-field`, `declared` or `extra` fired |
#[derive(Debug, Clone)]
pub struct WordGate {
    /// Entries by their first word.
    index: HashMap<String, Vec<Entry>>,
    /// Normalized back-out labels.
    back_out: HashSet<String>,
    /// Normalized argument keys whose values are not scanned.
    free_text_keys: HashSet<String>,
    countdown_ms: u64,
    threshold: f32,
}

impl Default for WordGate {
    fn default() -> Self {
        WordGate::new()
    }
}

impl WordGate {
    /// A gate with the built-in lists, a countdown of
    /// [`DEFAULT_COUNTDOWN_MS`] and an advisory threshold of
    /// [`DEFAULT_ADVISORY_THRESHOLD`].
    pub fn new() -> Self {
        let mut gate = WordGate {
            index: HashMap::new(),
            back_out: BACK_OUT_WORDS
                .iter()
                .flat_map(|(_, words)| words.iter())
                .map(|w| normalize(w))
                .filter(|w| !w.is_empty())
                .collect(),
            free_text_keys: FREE_TEXT_KEYS.iter().map(|k| normalize(k)).collect(),
            countdown_ms: DEFAULT_COUNTDOWN_MS,
            threshold: DEFAULT_ADVISORY_THRESHOLD,
        };
        for (_, _, words) in RISK_WORDS {
            for word in *words {
                gate.add(word, false);
            }
        }
        gate
    }

    /// Adds words or phrases that confirm, on top of the built-in list.
    ///
    /// Words are normalized like any scanned text and matched as whole words
    /// or whole phrases. A word that normalizes to nothing is ignored. Extra
    /// words only ever add confirmations: there is no allow list, no way to
    /// remove a built-in word, and an extra word that matches is never
    /// suppressed by the back-out rule.
    pub fn with_extra_words<I, S>(mut self, words: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for word in words {
            self.add(word.as_ref(), true);
        }
        self
    }

    /// Sets the confirmation countdown in milliseconds.
    pub fn with_countdown_ms(mut self, countdown_ms: u64) -> Self {
        self.countdown_ms = countdown_ms;
        self
    }

    /// Sets the advisory threshold. Scores at or above it confirm.
    ///
    /// The value is clamped to `0.0..=1.0`, so configuration cannot switch
    /// the advisory rule off for a score of 1. A NaN threshold is ignored and
    /// the previous value kept.
    pub fn with_advisory_threshold(mut self, threshold: f32) -> Self {
        if !threshold.is_nan() {
            self.threshold = threshold.clamp(0.0, 1.0);
        }
        self
    }

    /// The configured countdown in milliseconds.
    pub fn countdown_ms(&self) -> u64 {
        self.countdown_ms
    }

    /// The configured advisory threshold.
    pub fn advisory_threshold(&self) -> f32 {
        self.threshold
    }

    /// The risk words and extra words found in a label, normalized, in the
    /// order they were found. Useful to explain a decision or to check the
    /// lists; the gate itself uses [`SafetyGate::assess`].
    pub fn risk_words_in(&self, label: &str) -> Vec<String> {
        let mut hits = Hits::default();
        self.scan(label, Kind::Label, &mut hits);
        hits.builtin.into_iter().chain(hits.extra).collect()
    }

    /// True when the whole normalized `label` is a back-out word such as
    /// `Cancel`, `Annuler` or `Schließen`.
    pub fn is_back_out(&self, label: &str) -> bool {
        self.back_out.contains(&normalize(label))
    }

    fn add(&mut self, word: &str, extra: bool) {
        let name = normalize(word);
        if name.is_empty() {
            return;
        }
        let words: Vec<String> = name.split(' ').map(str::to_owned).collect();
        let bucket = self.index.entry(words[0].clone()).or_default();
        if let Some(e) = bucket.iter_mut().find(|e| e.name == name) {
            // A configured word that is also built in is reported as built in.
            e.extra &= extra;
            return;
        }
        bucket.push(Entry { words, name, extra });
    }

    /// Finds every entry in one normalized reading.
    fn match_reading(&self, reading: &str, hits: &mut Hits) {
        let words: Vec<&str> = reading.split(' ').filter(|w| !w.is_empty()).collect();
        for i in 0..words.len() {
            let Some(bucket) = self.index.get(words[i]) else {
                continue;
            };
            for entry in bucket {
                let n = entry.words.len();
                if i + n <= words.len() && words[i..i + n].iter().eq(entry.words.iter()) {
                    hits.push(entry);
                }
            }
        }
    }

    /// Scans one piece of untrusted text in every reading.
    fn scan(&self, text: &str, kind: Kind, hits: &mut Hits) {
        if text.is_empty() {
            return;
        }
        let mut readings = vec![normalize(text), normalize_joined(text)];
        if kind == Kind::Machine {
            let split = split_identifier(text);
            readings.push(normalize(&split));
            readings.push(normalize_joined(&split));
        }
        readings.sort();
        readings.dedup();
        for r in &readings {
            self.match_reading(r, hits);
        }
    }

    fn scan_selector(&self, sel: &Selector, hits: &mut Hits) {
        for t in [&sel.title, &sel.title_contains].into_iter().flatten() {
            self.scan(t, Kind::Label, hits);
        }
        if let Some(id) = &sel.identifier {
            self.scan(id, Kind::Machine, hits);
        }
    }

    /// Scans every text of the input the gate looks at. Typed text, the value
    /// of `AxSet`, key chords, app names of `Launch` and `Quit`, and values of
    /// free-text call arguments are not scanned.
    fn scan_input(&self, input: &GateInput, hits: &mut Hits) {
        if let Some(label) = &input.target_label {
            self.scan(label, Kind::Label, hits);
        }
        match &input.action {
            StepAction::Call { name, args } => {
                self.scan(name, Kind::Machine, hits);
                for (key, value) in args {
                    self.scan(key, Kind::Machine, hits);
                    if !self.free_text_keys.contains(&normalize(key)) {
                        self.scan(value, Kind::Machine, hits);
                    }
                }
            }
            StepAction::Open(url) => self.scan(&percent_decode(url), Kind::Machine, hits),
            StepAction::AxPress(sel) | StepAction::AxFocus(sel) | StepAction::Click(sel) => {
                self.scan_selector(sel, hits)
            }
            StepAction::AxSet { target, .. } => self.scan_selector(target, hits),
            StepAction::Choose(item) => self.scan(item, Kind::Label, hits),
            StepAction::Launch(_)
            | StepAction::Quit(_)
            | StepAction::Press(_)
            | StepAction::Type(_)
            | StepAction::Scroll { .. } => {}
        }
    }

    /// The back-out label of a press, click or choose, when every label it
    /// carries is a whole back-out word. Identifiers do not count as labels.
    fn back_out_label(&self, input: &GateInput) -> Option<String> {
        let mut labels: Vec<&str> = Vec::new();
        match &input.action {
            StepAction::AxPress(sel) | StepAction::Click(sel) => {
                labels.extend(sel.title.as_deref());
                labels.extend(sel.title_contains.as_deref());
            }
            StepAction::Choose(item) => labels.push(item),
            _ => return None,
        }
        labels.extend(input.target_label.as_deref());
        let mut first = None;
        for label in labels {
            let n = normalize(label);
            if !self.back_out.contains(&n) {
                return None;
            }
            first.get_or_insert(n);
        }
        first
    }
}

/// Matches found while scanning, in order, without repeats.
#[derive(Default)]
struct Hits {
    builtin: Vec<String>,
    extra: Vec<String>,
}

impl Hits {
    fn push(&mut self, entry: &Entry) {
        let list = if entry.extra {
            &mut self.extra
        } else {
            &mut self.builtin
        };
        if !list.contains(&entry.name) {
            list.push(entry.name.clone());
        }
    }
}

impl SafetyGate for WordGate {
    /// Decides whether one action needs a confirmation.
    ///
    /// The back-out rule: when the action is `AxPress`, `Click` or `Choose`
    /// and every label it carries (selector title, `title_contains`, the
    /// chosen item, `target_label`) is as a whole a back-out word, built-in
    /// word matches and the advisory score are set aside and the verdict is
    /// Allow. It is still Confirm when `target_secure` is `Some(true)`, when
    /// the routine declared a risk, or when a configured extra word matched:
    /// a label on screen is untrusted and must not suppress a risk the
    /// routine or the user declared.
    fn assess(&self, input: &GateInput) -> GateDecision {
        let mut firm: Vec<String> = Vec::new();
        let mut soft: Vec<String> = Vec::new();
        match input.target_secure {
            Some(true) => firm.push("secure-field".to_owned()),
            // Unknown is secure for actions that write text, so a failed tree
            // read cannot open the gate for a typed password. Back-out never
            // applies to those actions, so this reason is never set aside.
            None if input.action.writes_text() => soft.push("secure-unknown".to_owned()),
            None | Some(false) => {}
        }
        if let Some(declared) = input.declared_risk.as_deref().filter(|d| !d.is_empty()) {
            let n = normalize(declared);
            firm.push(if n.is_empty() {
                "declared".to_owned()
            } else {
                format!("declared:{n}")
            });
        }

        if let Some(score) = input.advisory_score {
            if score.is_nan() {
                soft.push("advisory:nan".to_owned());
            } else if score >= self.threshold {
                soft.push(format!("advisory:{score:.2}"));
            }
        }

        let mut hits = Hits::default();
        self.scan_input(input, &mut hits);
        soft.extend(hits.builtin.iter().map(|w| format!("word:{w}")));
        firm.extend(hits.extra.iter().map(|w| format!("extra:{w}")));

        let back_out = self.back_out_label(input);
        let reasons = match back_out {
            Some(label) if firm.is_empty() => {
                return GateDecision {
                    verdict: Verdict::Allow,
                    reasons: vec![format!("back-out:{label}")],
                    countdown_ms: 0,
                };
            }
            Some(_) => firm,
            None => {
                let mut all = firm;
                // Keep the documented order: secure, declared, advisory, words, extra.
                let extra_from = all.iter().position(|r| r.starts_with("extra:"));
                let tail = extra_from.map(|i| all.split_off(i)).unwrap_or_default();
                all.extend(soft);
                all.extend(tail);
                all
            }
        };

        if reasons.is_empty() {
            GateDecision::allow()
        } else {
            GateDecision {
                verdict: Verdict::Confirm,
                reasons,
                countdown_ms: self.countdown_ms,
            }
        }
    }
}
