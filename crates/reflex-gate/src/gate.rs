//! The gate itself.

use crate::normalize::{normalize, normalize_joined, percent_decode, split_identifier};
use crate::surface::Surface;
use crate::words::{
    AFFIRMATIVE_WORDS, BACK_OUT_WORDS, COLUMN_HEADER_ROLES, CONTEXT_WORDS, DRAWING_ROLES,
    DROP_TARGET_WORDS, FREE_TEXT_KEYS, NAVIGATION_ROLES, REVERSIBLE_PHRASES, RISKY_CHORDS,
    RISK_WORDS, SAFE_CTRL_CHORDS, SECTION_NOUNS, TEXT_EDIT_CHORDS,
};
use reflex_types::{
    GateContext, GateDecision, GateInput, KeyChord, MouseButton, SafetyGate, Selector, StepAction,
    Verdict,
};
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

/// Bundle identifiers of document editors where `return` (alone, or with
/// `shift` or `alt`) in the document body only inserts a new line: there is
/// no send, post or submit bound to it. An allow list on purpose: in chat
/// and mail apps (Messages, Slack, Discord, Mail quick reply) a text area
/// and `return` send, and the gate gets nothing else that tells a message
/// composer from a document (no nearby Send button, no default button), so
/// only apps known to have no composer are listed. Compared ignoring case.
/// See [`WordGate`], rule "newline".
pub const NEWLINE_RETURN_BUNDLE_IDS: &[&str] = &["com.apple.TextEdit", "com.apple.Notes"];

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
    /// True when the entry is read in a drag's drop target only
    /// ([`DROP_TARGET_WORDS`]).
    drop_only: bool,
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
/// | `Press` of `space` outside a text input with no known label; `AxPress`, `Click`, `PointerClick` (but a native context-menu click), `Choose` or a drag's source with no label, title or item text | `unknown-target` | Confirm |
/// | `Drag` whose drop target selector has no `title` or `title_contains` | `drop:unknown-target` | Confirm |
/// | `Drag` whose drop target holds a risk word or a [`DROP_TARGET_WORDS`] entry (Trash, Corbeille, Outbox, AirDrop) | `drop:<word>` | Confirm |
/// | `Stroke` off a native surface, on a role not in [`DRAWING_ROLES`], or with the secure state unknown | `stroke:surface-not-native`, `stroke:not-a-drawing-surface`, `stroke:secure-unknown` | Confirm |
/// | `target_secure` is `None` and the action writes text (`Type`, `AxSet`) | `secure-unknown` | Confirm |
/// | `advisory_score` is NaN or at or above the threshold | `advisory:<score>` | Confirm |
/// | A built-in risk word or phrase appears in scanned text | `word:<word>` | Confirm |
/// | A press of a known element whose every label is a neutral affirmative (`OK`, `Yes`, `Continue`, ...) and `context` is `None` | `context:unknown` | Confirm |
/// | A built-in risk word or phrase appears in `context` (the enclosing dialog), for an activating action | `context:<word>` | Confirm |
/// | A configured extra word appears in scanned text or, for an activating action, in `context` | `extra:<word>` | Confirm |
/// | Context menu: a single right click with no hold on a native surface; built-in words in its labels are set aside | `context-menu:<word>` | Allow, unless a firm, soft or `extra` reason fired |
/// | Back-out: a press, click or choose whose every label is wholly a back-out word | `back-out:<label>` | Allow, unless `secure-field`, `declared` or `extra` fired |
/// | Role context: built-in words found only in the label of a known-not-secure text input that is focused, typed or set | `role-context:<word>` | Allow, unless anything else fired |
/// | Full read, reversible phrase: the whole label is in [`REVERSIBLE_PHRASES`] | `reversible:<label>` | Allow, unless anything else fired |
/// | Full read, section name: the whole label is in [`SECTION_NOUNS`] and the role is a `Link` or `Tab` | `navigation:<label>` | Allow, unless anything else fired |
/// | Full read, column header: the role is `ColumnHeader` and the title one word | `column-header:<word>` | Allow, unless anything else fired |
/// | Full read, text edit: a chord of [`TEXT_EDIT_CHORDS`] in a known, not secure text input | `text-edit:<chord>` | Allow, unless anything else fired |
/// | Newline: `return`, `shift+return` or `alt+return` in a document body of an app on [`NEWLINE_RETURN_BUNDLE_IDS`] (see [`WordGate::assess_in`]) | `newline:<chord>` | Allow, unless anything else fired |
///
/// A `PointerClick` other than a native context-menu click (a double,
/// triple, middle or held click, or a right click off a native surface) is
/// judged exactly as a `Click` of its target.
///
/// Every rule only adds confirmations, with the exceptions described on
/// [`SafetyGate::assess`] where extra deterministic context lowers a
/// verdict: back-out buttons, role context, the full-read rules and the
/// context-menu click. None
/// can lower a verdict when a risk is declared, when the target is a known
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
    /// Normalized [`REVERSIBLE_PHRASES`].
    reversible: HashSet<String>,
    /// Normalized [`SECTION_NOUNS`].
    sections: HashSet<String>,
    /// Parsed [`TEXT_EDIT_CHORDS`], with the chord as written.
    text_edit: Vec<(KeyChord, &'static str)>,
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
            reversible: normalized(REVERSIBLE_PHRASES),
            sections: normalized(SECTION_NOUNS),
            text_edit: TEXT_EDIT_CHORDS
                .iter()
                .map(|(c, _)| (c.parse().expect("TEXT_EDIT_CHORDS entries parse"), *c))
                .collect(),
            countdown_ms: DEFAULT_COUNTDOWN_MS,
            threshold: DEFAULT_ADVISORY_THRESHOLD,
        };
        for (concept, _, words) in RISK_WORDS {
            for word in *words {
                gate.add(word, false, concept.is_credential(), Only::Everywhere);
            }
        }
        for (_, words) in CONTEXT_WORDS {
            for word in *words {
                gate.add(word, false, false, Only::Context);
            }
        }
        for (_, words) in DROP_TARGET_WORDS {
            for word in *words {
                gate.add(word, false, false, Only::DropTarget);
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
            self.add(word.as_ref(), true, false, Only::Everywhere);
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

    fn add(&mut self, word: &str, extra: bool, credential: bool, only: Only) {
        let context_only = only == Only::Context;
        let drop_only = only == Only::DropTarget;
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
            e.drop_only &= drop_only;
            return;
        }
        bucket.push(Entry {
            words,
            name,
            extra,
            credential,
            context_only,
            drop_only,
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
                if (entry.context_only && kind != Kind::Context)
                    || (entry.drop_only && !hits.drop_target)
                {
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
            StepAction::PointerClick { target: sel, .. }
            | StepAction::Stroke { target: sel, .. } => self.scan_selector(sel, hits),
            // The drop target is read apart, with the drop-target words
            // (`drop_reasons`).
            StepAction::Drag { from, .. } => self.scan_selector(from, hits),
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
    fn structural_reasons(
        &self,
        input: &GateInput,
        surface: Surface,
        bundle_id: Option<&str>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let role = input.target_role.as_deref();
        let label_known = known(input.target_label.as_deref());
        match &input.action {
            StepAction::Press(chord) => {
                let Ok(k) = chord.parse::<KeyChord>() else {
                    out.push("chord:unparsed".to_owned());
                    return out;
                };
                // A text-editing chord in a fully read, not secure text
                // input only edits text: neither its chord rule nor the
                // control-chord rule applies (see `text_edit_chord`).
                let editing = self.text_edit_chord(input, surface).is_some();
                if let Some((_, name)) = self
                    .chords
                    .iter()
                    .find(|(c, _)| *c == k)
                    .filter(|_| !editing)
                {
                    out.push(format!("chord:{name}"));
                }
                if is_return_like(&k) {
                    // Return submits whatever has focus. It stays Allow only in
                    // a search field (a search can be run again), on a
                    // button-like element whose label is known, where the word
                    // rules read that label, or in the body of a listed
                    // document editor, where it inserts a new line.
                    let narrow = role.is_some_and(|r| {
                        role_in(r, &["SearchField"]) || (is_button_like_role(r) && label_known)
                    }) || newline_return(input, surface, bundle_id).is_some();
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
                    && !editing
                    && !is_return_like(&k)
                    && !self.chords.iter().any(|(c, _)| *c == k)
                    && !self.safe_ctrl.contains(&k)
                {
                    out.push(format!("ctrl-chord:{k}"));
                }
            }
            // A native context-menu click activates nothing: nothing to read.
            StepAction::PointerClick { .. } if opens_context_menu(&input.action, surface) => {}
            StepAction::AxPress(sel)
            | StepAction::Click(sel)
            | StepAction::PointerClick { target: sel, .. }
                if !label_known && !titled(sel) =>
            {
                out.push("unknown-target".to_owned());
            }
            // A drag presses its source and releases on its drop target:
            // each needs something to read.
            StepAction::Drag { from, to, .. } => {
                if !label_known && !titled(from) {
                    out.push("unknown-target".to_owned());
                }
                if !titled(to) {
                    out.push("drop:unknown-target".to_owned());
                }
            }
            // A stroke draws only on a drawing surface of a native app, known
            // not secure; anywhere else it drags or selects what it starts on.
            StepAction::Stroke { .. } => {
                if surface != Surface::Native {
                    out.push("stroke:surface-not-native".to_owned());
                }
                if !role.is_some_and(|r| role_in(r, DRAWING_ROLES)) {
                    out.push("stroke:not-a-drawing-surface".to_owned());
                }
                if input.target_secure.is_none() {
                    out.push("stroke:secure-unknown".to_owned());
                }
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
            StepAction::AxPress(sel)
            | StepAction::Click(sel)
            | StepAction::PointerClick { target: sel, .. } => {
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

    /// The labels of a press of one fully read element: as
    /// [`Self::pressed_labels`], but `None` when a selector matches by
    /// `title_contains` (the element's whole title may say more), when
    /// neither the selector `title`, the chosen item nor `target_label`
    /// gives the whole title, or when the role is unknown.
    fn full_labels(input: &GateInput) -> Option<Vec<String>> {
        input.target_role.as_deref().filter(|r| known(Some(r)))?;
        let whole_title = match &input.action {
            StepAction::AxPress(sel)
            | StepAction::Click(sel)
            | StepAction::PointerClick { target: sel, .. } => {
                if sel.title_contains.is_some() {
                    return None;
                }
                known(sel.title.as_deref())
            }
            StepAction::Choose(item) => known(Some(item)),
            _ => false,
        };
        if !whole_title && !known(input.target_label.as_deref()) {
            return None;
        }
        Self::pressed_labels(input)
    }

    /// The full-read rule that clears a press, with its reason: a
    /// reversible phrase, a section name on a navigation role, or a column
    /// header. The caller checks that nothing else fired, that the window
    /// was read and that the target is known not secure.
    fn full_read_clearing(&self, input: &GateInput, words: &[String]) -> Option<Vec<String>> {
        let labels = Self::full_labels(input)?;
        let role = input.target_role.as_deref()?;
        if labels.iter().all(|l| self.reversible.contains(l)) {
            return Some(vec![format!("reversible:{}", labels[0])]);
        }
        if role_in(role, NAVIGATION_ROLES) && labels.iter().all(|l| self.sections.contains(l)) {
            return Some(vec![format!("navigation:{}", labels[0])]);
        }
        // A column header sorts; its title names the column. Only a one-word
        // title is read as a column name: a header that says more is not
        // relaxed.
        if role_in(role, COLUMN_HEADER_ROLES) && labels.iter().all(|l| !l.contains(' ')) {
            return Some(words.iter().map(|w| format!("column-header:{w}")).collect());
        }
        None
    }

    /// The chord of [`TEXT_EDIT_CHORDS`] this input presses, when the rule
    /// applies: the target is known native ([`Surface::Native`]: a web page
    /// binds its own keys), the focus is a text input of known role, known
    /// not secure,
    /// the window was read (`context` is `Some`) and its dialog text holds
    /// no risk word (in a "will be permanently deleted" sheet nothing is
    /// relaxed), and no risk is declared.
    fn text_edit_chord(&self, input: &GateInput, surface: Surface) -> Option<&'static str> {
        if surface != Surface::Native {
            return None;
        }
        let StepAction::Press(chord) = &input.action else {
            return None;
        };
        let k = chord.parse::<KeyChord>().ok()?;
        let name = self.text_edit.iter().find(|(c, _)| *c == k)?.1;
        let declared = input
            .declared_risk
            .as_deref()
            .is_some_and(|d| !d.is_empty());
        if declared
            || input.target_secure != Some(false)
            || !input.target_role.as_deref().is_some_and(is_text_input_role)
        {
            return None;
        }
        let mut dialog = Hits::default();
        self.scan(input.context.as_deref()?, Kind::Context, &mut dialog);
        (dialog.builtin.is_empty() && dialog.extra.is_empty()).then_some(name)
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
    /// `AxPress`, `Click`, `Choose`, a pointer click (but a context-menu
    /// click on a native surface), a drag, any `return`, and `space` outside
    /// a text input. The dialog text is scanned for these only; typing into
    /// a field of a dialog commits nothing, and the button that does is
    /// scanned.
    fn activates(input: &GateInput, surface: Surface) -> bool {
        match &input.action {
            StepAction::AxPress(_)
            | StepAction::Click(_)
            | StepAction::Choose(_)
            | StepAction::Drag { .. } => true,
            StepAction::PointerClick { .. } => !opens_context_menu(&input.action, surface),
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

/// Every entry of a per-language list, normalized.
fn normalized(lists: &[(crate::words::Lang, &[&str])]) -> HashSet<String> {
    lists
        .iter()
        .flat_map(|(_, words)| words.iter())
        .map(|w| normalize(w))
        .filter(|w| !w.is_empty())
        .collect()
}

/// True when the text normalizes to something.
fn known(text: Option<&str>) -> bool {
    text.is_some_and(|t| !normalize(t).is_empty())
}

/// True when a selector carries a title to read: `title` or
/// `title_contains`.
fn titled(sel: &Selector) -> bool {
    known(sel.title.as_deref()) || known(sel.title_contains.as_deref())
}

/// True for a single right click with no hold on a native surface: it opens
/// the element's context menu and activates nothing. The item chosen from
/// the menu is its own step, judged as a press. On a web page or an unknown
/// surface a right click is judged as a press: a page handles it itself.
fn opens_context_menu(action: &StepAction, surface: Surface) -> bool {
    surface == Surface::Native
        && matches!(
            action,
            StepAction::PointerClick {
                button: MouseButton::Right,
                count: 1,
                hold_ms: 0,
                ..
            }
        )
}

/// True when a chord submits like `return`: `return` or `enter` with any
/// modifiers, and `ctrl+m` (carriage return) or `ctrl+j` (line feed), with or
/// without `shift`, which macOS text fields and terminals treat as return.
/// Every place the gate special-cases `return` goes through this.
pub fn is_return_like(k: &KeyChord) -> bool {
    k.key == "return"
        || (k.mods.ctrl && !k.mods.cmd && !k.mods.alt && (k.key == "m" || k.key == "j"))
}

/// The chord, as parsed, when a `return` only inserts a new line: every one
/// of these holds, or `None` and the press keeps `submit:unknown-effect`.
///
/// - the chord is `return` with no modifier but `shift` or `alt` (not
///   `cmd`, not `ctrl`, so neither `ctrl+m` nor `ctrl+j`);
/// - the target is [`Surface::Native`]: the bundle id is known and the whole
///   path from the window to the focused element was read (a tree read in
///   part gives no `in_web_area`) with no web area on it;
/// - the bundle id is on [`NEWLINE_RETURN_BUNDLE_IDS`];
/// - the focused element's role is `TextArea` (multi-line; a `TextField`
///   submits its form);
/// - it is known not secure;
/// - `context` is `Some("")`: the window was read and the element sits in
///   no sheet, dialog, alert or popover, inside a standard window;
/// - no default button is reported (`target_label` unknown): a `return`
///   that would press one is that button's effect;
/// - no risk is declared.
fn newline_return(
    input: &GateInput,
    surface: Surface,
    bundle_id: Option<&str>,
) -> Option<KeyChord> {
    if surface != Surface::Native {
        return None;
    }
    let bundle = bundle_id?.trim();
    if !NEWLINE_RETURN_BUNDLE_IDS
        .iter()
        .any(|b| b.eq_ignore_ascii_case(bundle))
    {
        return None;
    }
    let StepAction::Press(chord) = &input.action else {
        return None;
    };
    let k = chord.parse::<KeyChord>().ok()?;
    if k.key != "return" || k.mods.cmd || k.mods.ctrl {
        return None;
    }
    let declared = input
        .declared_risk
        .as_deref()
        .is_some_and(|d| !d.is_empty());
    let in_no_dialog = input
        .context
        .as_deref()
        .is_some_and(|c| c.trim().is_empty());
    let text_area = input
        .target_role
        .as_deref()
        .is_some_and(|r| role_in(r, &["TextArea"]));
    (text_area
        && input.target_secure == Some(false)
        && in_no_dialog
        && !known(input.target_label.as_deref())
        && !declared)
        .then_some(k)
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

/// Where a word of the index is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Only {
    /// In every text scanned.
    Everywhere,
    /// In dialog text only ([`CONTEXT_WORDS`]).
    Context,
    /// In a drag's drop target only ([`DROP_TARGET_WORDS`]).
    DropTarget,
}

/// Matches found while scanning, in order, without repeats.
#[derive(Default)]
struct Hits {
    /// Reading a drag's drop target: the drop-target words count.
    drop_target: bool,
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
    /// Every rule only adds a confirmation, except these four, where extra
    /// deterministic context lowers a verdict that built-in words, a chord
    /// rule or the advisory score would otherwise raise:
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
    /// 3. Full read. Only when the element and its window were read: the
    ///    role is known, `target_secure` is `Some(false)`, `context` is
    ///    `Some` and holds no risk word, the element's whole title is known
    ///    (a selector `title`, the chosen item or `target_label`; never a
    ///    `title_contains` match), and nothing fired but built-in words in
    ///    labels outside the credential family. Then a press is allowed when
    ///    every label is wholly a reversible phrase ("Remove filter",
    ///    "Restart video": `reversible:<label>`), a section name on a `Link`
    ///    or `Tab` ("Payments": `navigation:<label>`), or a one-word title
    ///    on a `ColumnHeader`, which sorts (`column-header:<word>`). Only
    ///    on a target known native: see [`WordGate::assess_on`].
    /// 4. Text edit. A chord of [`TEXT_EDIT_CHORDS`] (`cmd+delete`,
    ///    `alt+delete`, `ctrl+k`) in a text input of known role, known not
    ///    secure, with the window read and its dialog text free of risk
    ///    words and no declared risk, only edits text: its `chord:` or
    ///    `ctrl-chord:` reason is not raised, reason `text-edit:<chord>`.
    ///    Only on a target known native.
    ///
    /// Apart from rule 4 for its own chords, and the newline rule of
    /// [`SafetyGate::assess_in`] for `return`, no exception ever sets aside
    /// `chord:`, `submit:unknown-effect` or `unknown-target`.
    ///
    /// No exception can lower a verdict when a risk is declared, when
    /// `target_secure` is `Some(true)`, or when a configured extra word
    /// matched: a label or a role read from the screen is untrusted and must
    /// not suppress a risk the routine, the app map or the user declared.
    ///
    /// The full-read and text-edit rules apply only to a target known to be
    /// native. `GateInput` does not say where the target lives, so this
    /// judges every input as [`Surface::Unknown`] and those two rules never
    /// apply here; [`SafetyGate::assess_in`] and [`WordGate::assess_on`] take it.
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.assess_on(input, Surface::Unknown)
    }

    /// [`WordGate::assess_on`] with the surface from
    /// [`Surface::classify`]`(context.bundle_id, context.in_web_area)`:
    /// native only when both are known (a bundle id not on
    /// [`crate::WEB_BUNDLE_IDS`] and no web-area ancestor on a fully read
    /// path); anything unknown is [`Surface::Unknown`], as in `assess`.
    ///
    /// The bundle id also feeds one rule `assess_on` cannot apply, newline:
    /// a `return`, `shift+return` or `alt+return` that would otherwise
    /// confirm with `submit:unknown-effect` is allowed, reason
    /// `newline:<chord>`, when the app is on [`NEWLINE_RETURN_BUNDLE_IDS`]
    /// (TextEdit, Notes), the target is native, the focus is a known, not
    /// secure `TextArea`, `context` is `Some("")` (read, in no dialog, sheet,
    /// alert or popover), no default button is reported and nothing else
    /// fired. Chat and mail apps are not listed: there `return` sends.
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        let bundle_id = context.bundle_id.as_deref();
        let surface = Surface::classify(bundle_id, context.in_web_area);
        self.assess_where(input, surface, bundle_id)
    }
}

impl WordGate {
    /// [`SafetyGate::assess`] with the target's [`Surface`] known. The
    /// full-read rules (reversible phrase, section name, column header) and
    /// the text-edit rule apply only on [`Surface::Native`]: inside web
    /// content, or when it is not known, they clear nothing.
    pub fn assess_on(&self, input: &GateInput, surface: Surface) -> GateDecision {
        self.assess_where(input, surface, None)
    }

    /// [`WordGate::assess_on`] with the target app's bundle id, which only
    /// the newline rule reads. `None` clears nothing.
    fn assess_where(
        &self,
        input: &GateInput,
        surface: Surface,
        bundle_id: Option<&str>,
    ) -> GateDecision {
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
        firm.extend(self.structural_reasons(input, surface, bundle_id));
        let mut drop_extra: Vec<String> = Vec::new();
        if let StepAction::Drag { to, .. } = &input.action {
            let mut drop = Hits {
                drop_target: true,
                ..Hits::default()
            };
            self.scan_selector(to, &mut drop);
            firm.extend(drop.builtin.iter().map(|w| format!("drop:{w}")));
            drop_extra.extend(drop.extra.iter().map(|w| format!("extra:{w}")));
        }

        // The enclosing dialog. Read for activations only, and only ever to
        // add reasons. A neutral affirmative with no dialog text known could
        // be the OK of "Delete 3 items?", so it confirms.
        let mut context_hits = Hits::default();
        if Self::activates(input, surface) {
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
        for r in context_hits
            .extra
            .iter()
            .map(|w| format!("extra:{w}"))
            .chain(drop_extra)
        {
            if !extra.contains(&r) {
                extra.push(r);
            }
        }

        // A context-menu click on a native surface opens a menu and
        // activates nothing: built-in words in its labels are set aside.
        // The item chosen next is its own step.
        if opens_context_menu(&input.action, surface)
            && firm.is_empty()
            && soft.is_empty()
            && extra.is_empty()
        {
            return GateDecision {
                verdict: Verdict::Allow,
                reasons: hits
                    .builtin
                    .iter()
                    .map(|w| format!("context-menu:{w}"))
                    .collect(),
                countdown_ms: 0,
            };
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

        // The full-read rules: the target is known native (a web page sets
        // its own roles and titles), the element and its window were read
        // (`context` is `Some`), the target is known not secure, and only
        // built-in label words fired.
        if surface == Surface::Native
            && only_label_words
            && input.context.is_some()
            && input.target_secure == Some(false)
        {
            if let Some(reasons) = self.full_read_clearing(input, &hits.builtin) {
                return GateDecision {
                    verdict: Verdict::Allow,
                    reasons,
                    countdown_ms: 0,
                };
            }
        }

        let reasons: Vec<String> = firm
            .into_iter()
            .chain(soft)
            .chain(words)
            .chain(context)
            .chain(extra)
            .collect();
        if reasons.is_empty() {
            let cleared = self
                .text_edit_chord(input, surface)
                .map(|chord| format!("text-edit:{chord}"))
                .or_else(|| {
                    newline_return(input, surface, bundle_id).map(|k| format!("newline:{k}"))
                });
            match cleared {
                Some(reason) => GateDecision {
                    verdict: Verdict::Allow,
                    reasons: vec![reason],
                    countdown_ms: 0,
                },
                None => GateDecision::allow(),
            }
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
