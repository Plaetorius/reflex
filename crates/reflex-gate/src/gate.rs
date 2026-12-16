//! The gate itself.

use crate::normalize::{normalize, normalize_joined, percent_decode, split_identifier};
use crate::words::{
    AFFIRMATIVE_WORDS, BACK_OUT_WORDS, CONTEXT_WORDS, FREE_TEXT_KEYS, RISKY_CHORDS, RISK_WORDS,
    SAFE_CTRL_CHORDS,
};
use reflex_types::{GateDecision, GateInput, KeyChord, SafetyGate, Selector, StepAction, Verdict};
use std::collections::{HashMap, HashSet};

/// Countdown of a confirmation when none is configured, in milliseconds.
pub const DEFAULT_COUNTDOWN_MS: u64 = 3000;

/// Advisory score at or above which the gate confirms, when none is
/// configured.
pub const DEFAULT_ADVISORY_THRESHOLD: f32 = 0.5;

/// Roles of text inputs, the only roles role context relaxes. Compared
/// ignoring case and a leading `AX`.
pub const TEXT_INPUT_ROLES: &[&str] = &["TextField", "TextArea", "SearchField", "ComboBox"];

/// Roles of elements a key press activates as a whole: `space` presses them,
/// and `return` on them presses the default button whose label the executor
/// passes. Compared ignoring case and a leading `AX`.
pub const BUTTON_LIKE_ROLES: &[&str] = &[
    "Button",
    "MenuItem",
    "MenuButton",
    "PopUpButton",
    "CheckBox",
    "RadioButton",
    "Link",
    "Tab",
    "DisclosureTriangle",
    "Row",
    "Cell",
];

/// Keys whose press role context may relax inside a text input: editing and
/// moving keys that cannot submit, and `space`, which types. `return` is not
/// here, and neither is any chord with `cmd`, `ctrl` or `alt`. A single
/// printable character (with or without `shift`) is relaxed too: it types.
const EDITING_KEYS: &[&str] = &[
    "tab", "escape", "delete", "space", "up", "down", "left", "right", "home", "end", "pageup",
    "pagedown",
];

/// One entry of the word index: a normalized word or phrase.
#[derive(Debug, Clone)]
struct Entry {
    /// The phrase split into words.
    words: Vec<String>,
    /// The phrase, words joined by one space. Used in reasons.
    name: String,
    /// True when the entry came from [`WordGate::with_extra_words`].
    extra: bool,
    /// True when the entry belongs to the credential family, which role
    /// context never relaxes.
    credential: bool,
    /// True when the entry is read in dialog text only ([`CONTEXT_WORDS`]).
    context_only: bool,
}

/// How a piece of text is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Text shown to a person about the target: a label, a selector title, a
    /// list item.
    Label,
    /// Text written for machines: an identifier, a call name, an argument, a
    /// URL. Also read split at case changes, so `postMessage` holds `post`.
    Machine,
    /// The text of the enclosing dialog. Read like a label, and also against
    /// the context-only words.
    Context,
}

/// The deterministic safety gate.
///
/// `WordGate` decides from a fixed, multilingual list of words for
/// irreversible actions, the declared risk label, the secure-field flag, the
/// role of the target and an advisory score. There is no model in it.
///
/// Rules, in the order they are reported:
///
/// | Rule | Reason | Effect |
/// |---|---|---|
/// | `target_secure` is `Some(true)` | `secure-field` | Confirm |
/// | `declared_risk` is a non-empty string | `declared:<label>` | Confirm |
/// | `Press` of a chord in [`RISKY_CHORDS`] | `chord:<chord>` | Confirm |
/// | `Press` of `delete` or a single character, no modifier but `shift`, when the role is not a text input (or unknown) | `key:outside-text-input` | Confirm |
/// | `Press` of a `ctrl` chord that is not return-like, not risky and not in [`SAFE_CTRL_CHORDS`] | `ctrl-chord:<chord>` | Confirm |
/// | `Press` of `return`/`enter` (any modifiers), `ctrl+m` or `ctrl+j`, unless the role is `SearchField` or a button-like role with a known label | `submit:unknown-effect` | Confirm |
/// | `Press` of `space` outside a text input with no known label; `AxPress`, `Click` or `Choose` with no label, title or item text | `unknown-target` | Confirm |
/// | `target_secure` is `None` and the action writes text (`Type`, `AxSet`) | `secure-unknown` | Confirm |
/// | `advisory_score` is NaN or at or above the threshold | `advisory:<score>` | Confirm |
/// | A built-in risk word or phrase appears in scanned text | `word:<word>` | Confirm |
/// | A press of a known element whose every label is a neutral affirmative (`OK`, `Yes`, `Continue`, ...) and `context` is `None` | `context:unknown` | Confirm |
/// | A built-in risk word or phrase appears in `context` (the enclosing dialog), for an activating action | `context:<word>` | Confirm |
/// | A configured extra word appears in scanned text or, for an activating action, in `context` | `extra:<word>` | Confirm |
/// | Back-out: a press, click or choose whose every label is wholly a back-out word | `back-out:<label>` | Allow, unless `secure-field`, `declared` or `extra` fired |
/// | Role context: built-in words found only in the label of a known-not-secure text input that is focused, typed or set | `role-context:<word>` | Allow, unless anything else fired |
///
/// Every rule only adds confirmations, with exactly two exceptions where
/// extra context lowers a verdict, both described on
/// [`SafetyGate::assess`]: back-out buttons and role context. Neither can
/// lower a verdict when a risk is declared, when the target is a known
/// secure field, or when a configured extra word matched.
#[derive(Debug, Clone)]
pub struct WordGate {
    /// Entries by their first word.
    index: HashMap<String, Vec<Entry>>,
    /// Normalized back-out labels.
    back_out: HashSet<String>,
    /// Normalized neutral affirmative labels.
    affirmative: HashSet<String>,
    /// Normalized argument keys whose values are not scanned.
    free_text_keys: HashSet<String>,
    /// Parsed [`RISKY_CHORDS`], with the chord as written.
    chords: Vec<(KeyChord, &'static str)>,
    /// Parsed [`SAFE_CTRL_CHORDS`].
    safe_ctrl: Vec<KeyChord>,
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
            affirmative: AFFIRMATIVE_WORDS
                .iter()
                .flat_map(|(_, words)| words.iter())
                .map(|w| normalize(w))
                .filter(|w| !w.is_empty())
                .collect(),
            back_out: BACK_OUT_WORDS
                .iter()
                .flat_map(|(_, words)| words.iter())
                .map(|w| normalize(w))
                .filter(|w| !w.is_empty())
                .collect(),
            free_text_keys: FREE_TEXT_KEYS.iter().map(|k| normalize(k)).collect(),
            chords: RISKY_CHORDS
                .iter()
                .map(|(c, _)| (c.parse().expect("RISKY_CHORDS entries parse"), *c))
                .collect(),
            safe_ctrl: SAFE_CTRL_CHORDS
                .iter()
                .map(|(c, _)| c.parse().expect("SAFE_CTRL_CHORDS entries parse"))
                .collect(),
            countdown_ms: DEFAULT_COUNTDOWN_MS,
            threshold: DEFAULT_ADVISORY_THRESHOLD,
        };
        for (concept, _, words) in RISK_WORDS {
            for word in *words {
                gate.add(word, false, concept.is_credential(), false);
            }
        }
        for (_, words) in CONTEXT_WORDS {
            for word in *words {
                gate.add(word, false, false, true);
            }
        }
        gate
    }

    /// Adds words or phrases that confirm, on top of the built-in list.
    ///
    /// Words are normalized like any scanned text and matched as whole words
    /// or whole phrases. A word that normalizes to nothing is ignored. Extra
    /// words only ever add confirmations: there is no allow list, no way to
    /// remove a built-in word, and an extra word that matches is never set
    /// aside by the back-out or the role-context rule.
    pub fn with_extra_words<I, S>(mut self, words: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for word in words {
            self.add(word.as_ref(), true, false, false);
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

    fn add(&mut self, word: &str, extra: bool, credential: bool, context_only: bool) {
        let name = normalize(word);
        if name.is_empty() {
            return;
        }
        let words: Vec<String> = name.split(' ').map(str::to_owned).collect();
        let bucket = self.index.entry(words[0].clone()).or_default();
        if let Some(e) = bucket.iter_mut().find(|e| e.name == name) {
            // A configured word that is also built in is reported as built in.
            e.extra &= extra;
            // A word in any credential group is a credential word.
            e.credential |= credential;
            // A word on the main list is read everywhere.
            e.context_only &= context_only;
            return;
        }
        bucket.push(Entry {
            words,
            name,
            extra,
            credential,
            context_only,
        });
    }

    /// Finds every entry in one normalized reading.
    fn match_reading(&self, reading: &str, kind: Kind, hits: &mut Hits) {
        let words: Vec<&str> = reading.split(' ').filter(|w| !w.is_empty()).collect();
        for i in 0..words.len() {
            let Some(bucket) = self.index.get(words[i]) else {
                continue;
            };
            for entry in bucket {
                if entry.context_only && kind != Kind::Context {
                    continue;
                }
                let n = entry.words.len();
                if i + n <= words.len() && words[i..i + n].iter().eq(entry.words.iter()) {
                    hits.push(entry, kind);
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
            self.match_reading(r, kind, hits);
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

    /// Reasons that come from the shape of the action rather than its words:
    /// a risky chord, a `return` whose effect is unknown, an activation with
    /// nothing to read. None of the lowering exceptions sets these aside.
    fn structural_reasons(&self, input: &GateInput) -> Vec<String> {
        let mut out = Vec::new();
        let role = input.target_role.as_deref();
        let label_known = known(input.target_label.as_deref());
        match &input.action {
            StepAction::Press(chord) => {
                let Ok(k) = chord.parse::<KeyChord>() else {
                    out.push("chord:unparsed".to_owned());
                    return out;
                };
                if let Some((_, name)) = self.chords.iter().find(|(c, _)| *c == k) {
                    out.push(format!("chord:{name}"));
                }
                if is_return_like(&k) {
                    // Return submits whatever has focus. It stays Allow only in
                    // a search field (a search can be run again) or on a
                    // button-like element whose label is known, where the word
                    // rules read that label.
                    let narrow = role.is_some_and(|r| {
                        role_in(r, &["SearchField"]) || (is_button_like_role(r) && label_known)
                    });
                    if !narrow {
                        out.push("submit:unknown-effect".to_owned());
                    }
                } else if k.key == "space" {
                    // Space types in a text input and presses anything else.
                    let typing = role.is_some_and(is_text_input_role);
                    if !typing && !label_known {
                        out.push("unknown-target".to_owned());
                    }
                }
                // Outside a text input, a plain key is an app shortcut, not
                // typing: `delete` deletes the selected message in Mail, `#`
                // deletes in Gmail. Only `delete` and single characters, with
                // no modifier but `shift`; arrows, tab, escape and pages move.
                let plain = !k.mods.cmd && !k.mods.ctrl && !k.mods.alt;
                let shortcut_key = k.key == "delete" || k.key.chars().count() == 1;
                if plain && shortcut_key && !role.is_some_and(is_text_input_role) {
                    out.push("key:outside-text-input".to_owned());
                }
                // Control chords have effects the label rules cannot see:
                // end of input, interrupt, kill line, app shortcuts. Only
                // the listed cursor-moving and window chords pass.
                if k.mods.ctrl
                    && !is_return_like(&k)
                    && !self.chords.iter().any(|(c, _)| *c == k)
                    && !self.safe_ctrl.contains(&k)
                {
                    out.push(format!("ctrl-chord:{k}"));
                }
            }
            StepAction::AxPress(sel) | StepAction::Click(sel)
                if !label_known
                    && !known(sel.title.as_deref())
                    && !known(sel.title_contains.as_deref()) =>
            {
                out.push("unknown-target".to_owned());
            }
            StepAction::Choose(item) if !label_known && !known(Some(item)) => {
                out.push("unknown-target".to_owned());
            }
            _ => {}
        }
        out
    }

    /// The normalized labels of a press of one known element: `AxPress`,
    /// `Click` (selector title, `title_contains`, `target_label`), `Choose`
    /// (the item and `target_label`), and `return` or `space` on a
    /// button-like role with a known `target_label`. `None` for any other
    /// action or when no label is known. Identifiers do not count.
    fn pressed_labels(input: &GateInput) -> Option<Vec<String>> {
        let mut labels: Vec<&str> = Vec::new();
        match &input.action {
            StepAction::AxPress(sel) | StepAction::Click(sel) => {
                labels.extend(sel.title.as_deref());
                labels.extend(sel.title_contains.as_deref());
            }
            StepAction::Choose(item) => labels.push(item),
            StepAction::Press(chord) => {
                let k = chord.parse::<KeyChord>().ok()?;
                let on_button = input
                    .target_role
                    .as_deref()
                    .is_some_and(is_button_like_role);
                if !(on_button && (is_return_like(&k) || k.key == "space")) {
                    return None;
                }
            }
            _ => return None,
        }
        labels.extend(input.target_label.as_deref());
        let labels: Vec<String> = labels
            .into_iter()
            .map(normalize)
            .filter(|l| !l.is_empty())
            .collect();
        (!labels.is_empty()).then_some(labels)
    }

    /// The back-out label of a press of one known element, when every label
    /// it carries is a whole back-out word.
    fn back_out_label(&self, input: &GateInput) -> Option<String> {
        let labels = Self::pressed_labels(input)?;
        labels
            .iter()
            .all(|l| self.back_out.contains(l))
            .then(|| labels[0].clone())
    }

    /// True when every label of a press of one known element is a neutral
    /// affirmative such as `OK`, `Yes`, `Continue`, `Oui` or `Ja`.
    fn is_affirmative(&self, input: &GateInput) -> bool {
        Self::pressed_labels(input)
            .is_some_and(|labels| labels.iter().all(|l| self.affirmative.contains(l)))
    }

    /// True for actions that commit whatever the enclosing dialog proposes:
    /// `AxPress`, `Click`, `Choose`, any `return`, and `space` outside a text
    /// input. The dialog text is scanned for these only; typing into a field
    /// of a dialog commits nothing, and the button that does is scanned.
    fn activates(input: &GateInput) -> bool {
        match &input.action {
            StepAction::AxPress(_) | StepAction::Click(_) | StepAction::Choose(_) => true,
            StepAction::Press(chord) => match chord.parse::<KeyChord>() {
                Ok(k) if is_return_like(&k) => true,
                Ok(k) if k.key == "space" => {
                    !input.target_role.as_deref().is_some_and(is_text_input_role)
                }
                _ => false,
            },
            _ => false,
        }
    }
}

fn role_in(role: &str, names: &[&str]) -> bool {
    let r = role.trim();
    let r = r
        .strip_prefix("AX")
        .or_else(|| r.strip_prefix("ax"))
        .unwrap_or(r);
    names.iter().any(|t| t.eq_ignore_ascii_case(r))
}

/// True when `role` names a text input, ignoring case and a leading `AX`.
pub fn is_text_input_role(role: &str) -> bool {
    role_in(role, TEXT_INPUT_ROLES)
}

/// True when `role` names an element a key press activates as a whole
/// ([`BUTTON_LIKE_ROLES`]), ignoring case and a leading `AX`.
pub fn is_button_like_role(role: &str) -> bool {
    role_in(role, BUTTON_LIKE_ROLES)
}

/// True when the text normalizes to something.
fn known(text: Option<&str>) -> bool {
    text.is_some_and(|t| !normalize(t).is_empty())
}

/// True when a chord submits like `return`: `return` or `enter` with any
/// modifiers, and `ctrl+m` (carriage return) or `ctrl+j` (line feed), with or
/// without `shift`, which macOS text fields and terminals treat as return.
/// Every place the gate special-cases `return` goes through this.
pub fn is_return_like(k: &KeyChord) -> bool {
    k.key == "return"
        || (k.mods.ctrl && !k.mods.cmd && !k.mods.alt && (k.key == "m" || k.key == "j"))
}

/// True when a key chord only edits or moves inside a text input.
fn is_editing_chord(chord: &str) -> bool {
    let Ok(k) = chord.parse::<KeyChord>() else {
        return false;
    };
    if is_return_like(&k) || k.mods.cmd || k.mods.ctrl || k.mods.alt {
        return false;
    }
    if EDITING_KEYS.contains(&k.key.as_str()) {
        return true;
    }
    let mut chars = k.key.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_whitespace() && !c.is_control())
}

/// True when the input is one role context may relax: a known, not secure
/// text input that the action only focuses, types into, sets, or edits with
/// a plain key. Never for a press, click, choose, `return`, `space`, a chord
/// with `cmd`, `ctrl` or `alt`, an unknown role or an unknown secure state.
fn role_context_applies(input: &GateInput) -> bool {
    if input.target_secure != Some(false) {
        return false;
    }
    if !input.target_role.as_deref().is_some_and(is_text_input_role) {
        return false;
    }
    match &input.action {
        StepAction::AxFocus(_) | StepAction::Type(_) | StepAction::AxSet { .. } => true,
        StepAction::Press(chord) => is_editing_chord(chord),
        _ => false,
    }
}

/// Matches found while scanning, in order, without repeats.
#[derive(Default)]
struct Hits {
    builtin: Vec<String>,
    extra: Vec<String>,
    /// A built-in word was found outside a label (identifier, URL, call).
    outside_label: bool,
    /// A built-in word of the credential family was found.
    credential: bool,
}

impl Hits {
    fn push(&mut self, entry: &Entry, kind: Kind) {
        let list = if entry.extra {
            &mut self.extra
        } else {
            self.outside_label |= kind == Kind::Machine;
            self.credential |= entry.credential;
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
    /// Every rule only adds a confirmation, except these two, where extra
    /// deterministic context lowers a verdict that built-in words or the
    /// advisory score would otherwise raise:
    ///
    /// 1. Back-out. When the action is `AxPress`, `Click` or `Choose` and
    ///    every label it carries (selector title, `title_contains`, the chosen
    ///    item, `target_label`) is as a whole a back-out word, built-in word
    ///    matches (from an identifier, say) and the advisory score are set
    ///    aside and the verdict is Allow, reason `back-out:<label>`.
    /// 2. Role context. When `target_role` is a text input (`TextField`,
    ///    `TextArea`, `SearchField`, `ComboBox`), `target_secure` is
    ///    `Some(false)`, the action is `AxFocus`, `Type`, `AxSet`, or a
    ///    `Press` of an editing key or single character with no `cmd`, `ctrl`
    ///    or `alt` (never `return` or `space`), and every built-in word was
    ///    found only in a label (`target_label`, selector title or
    ///    `title_contains`) and none is in the credential family (password,
    ///    credentials, sign in), the verdict is Allow, reason
    ///    `role-context:<word>`. Typing into a field named "Reply to" is not
    ///    a send. It does not apply when anything else fired: a declared
    ///    risk, a secure or unknown secure state, an advisory score at or
    ///    above the threshold, a configured extra word, or a word in an
    ///    identifier, a URL, a call name or a call argument. An unknown role
    ///    relaxes nothing.
    ///
    /// Neither exception ever sets aside `chord:`, `submit:unknown-effect` or
    /// `unknown-target`.
    ///
    /// Neither exception can lower a verdict when a risk is declared, when
    /// `target_secure` is `Some(true)`, or when a configured extra word
    /// matched: a label or a role read from the screen is untrusted and must
    /// not suppress a risk the routine, the app map or the user declared.
    fn assess(&self, input: &GateInput) -> GateDecision {
        // Firm reasons: no exception sets them aside.
        let mut firm: Vec<String> = Vec::new();
        if input.target_secure == Some(true) {
            firm.push("secure-field".to_owned());
        }
        if let Some(declared) = input.declared_risk.as_deref().filter(|d| !d.is_empty()) {
            let n = normalize(declared);
            firm.push(if n.is_empty() {
                "declared".to_owned()
            } else {
                format!("declared:{n}")
            });
        }
        firm.extend(self.structural_reasons(input));

        // The enclosing dialog. Read for activations only, and only ever to
        // add reasons. A neutral affirmative with no dialog text known could
        // be the OK of "Delete 3 items?", so it confirms.
        let mut context_hits = Hits::default();
        if Self::activates(input) {
            match input.context.as_deref() {
                Some(text) => self.scan(text, Kind::Context, &mut context_hits),
                None if self.is_affirmative(input) => firm.push("context:unknown".to_owned()),
                None => {}
            }
        }

        // Soft reasons other than words. Back-out may set these aside; role
        // context never applies when one is present.
        let mut soft: Vec<String> = Vec::new();
        // Unknown is secure for actions that write text, so a failed tree
        // read cannot open the gate for a typed password. Back-out never
        // applies to those actions.
        if input.target_secure.is_none() && input.action.writes_text() {
            soft.push("secure-unknown".to_owned());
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
        let words: Vec<String> = hits.builtin.iter().map(|w| format!("word:{w}")).collect();
        let context: Vec<String> = context_hits
            .builtin
            .iter()
            .map(|w| format!("context:{w}"))
            .collect();
        let mut extra: Vec<String> = hits.extra.iter().map(|w| format!("extra:{w}")).collect();
        for w in &context_hits.extra {
            let r = format!("extra:{w}");
            if !extra.contains(&r) {
                extra.push(r);
            }
        }

        if let Some(label) = self.back_out_label(input) {
            if firm.is_empty() && extra.is_empty() {
                return GateDecision {
                    verdict: Verdict::Allow,
                    reasons: vec![format!("back-out:{label}")],
                    countdown_ms: 0,
                };
            }
            return self.confirm(firm.into_iter().chain(extra).collect());
        }

        let only_label_words = !hits.builtin.is_empty()
            && !hits.outside_label
            && !hits.credential
            && firm.is_empty()
            && soft.is_empty()
            && context.is_empty()
            && extra.is_empty();
        if only_label_words && role_context_applies(input) {
            return GateDecision {
                verdict: Verdict::Allow,
                reasons: hits
                    .builtin
                    .iter()
                    .map(|w| format!("role-context:{w}"))
                    .collect(),
                countdown_ms: 0,
            };
        }

        let reasons: Vec<String> = firm
            .into_iter()
            .chain(soft)
            .chain(words)
            .chain(context)
            .chain(extra)
            .collect();
        if reasons.is_empty() {
            GateDecision::allow()
        } else {
            self.confirm(reasons)
        }
    }
}

impl WordGate {
    fn confirm(&self, reasons: Vec<String>) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons,
            countdown_ms: self.countdown_ms,
        }
    }
}
