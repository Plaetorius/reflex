//! Phrases learned for existing routines (D38) and their export as bundled
//! phrases (D39).
//!
//! A learned phrase is an extra trigger of a routine that already exists.
//! It never overrides a hand-written trigger or negative, never attaches to
//! an irreversible routine, and never changes a routine's status: a phrase
//! on a shadow routine does not make it run.
//!
//! The export is an allowlist. A phrase leaves the machine only when every
//! word of it is a public word (the bundled maps' own words and a fixed list
//! of common English words), it names no entity, vocabulary term or alias of
//! this user, and its routine is a bundled one or a generated "open X"
//! routine, whose app name is replaced by `{app}`. The export writes and
//! sends nothing itself.

use crate::sqlite::{engine, SqliteStore};
use crate::startup::{
    bundled_map_files, fold_name, name_variants, norm, InstalledApp, BUNDLED_PHRASES,
    OPEN_PHRASINGS,
};
use crate::yaml::{parse_yaml, YamlDoc};
use reflex_types::{
    Entity, LearnedPhrase, PhraseOrigin, Routine, RoutineId, SlotValues, StoreError,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

/// A learned phrase is at most this many characters long.
pub const MAX_PHRASE_CHARS: usize = 120;
/// A learned phrase is at most this many words long.
pub const MAX_PHRASE_WORDS: usize = 16;
/// Uses a phrase needs, all successful, before it is exported.
pub const MIN_EXPORT_SUCCESSES: u32 = 2;
/// The routine pattern of a phrase for every generated "open X" routine.
pub const APP_PATTERN: &str = "open.{app}";
/// The placeholder for the app name in an [`APP_PATTERN`] phrase.
pub const APP_PLACEHOLDER: &str = "{app}";

/// What [`SqliteStore::learn_phrase`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Learned {
    /// A new phrase was stored.
    Added,
    /// The phrase was already learned and was updated (or, taught by the
    /// user, moved to another routine).
    Updated,
    /// Nothing was stored.
    Refused(PhraseRefusal),
}

/// Why a phrase was not learned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhraseRefusal {
    /// The phrase is empty once normalized.
    Empty,
    /// Over [`MAX_PHRASE_CHARS`] characters or [`MAX_PHRASE_WORDS`] words.
    TooLong,
    /// A newline or another control character.
    ControlCharacters,
    /// A brace that is not a placeholder of one of the routine's slots, or
    /// a placeholder in a phrase that is not a template.
    BadPlaceholder,
    /// Bundled phrases come from the phrase file, never from a learn call.
    BundledOrigin,
    /// No routine has that id.
    NoSuchRoutine,
    /// The routine is irreversible: `reversible: false`, a step with a
    /// declared risk or a quit step, or a verb such as quit, close, exit,
    /// send, delete, remove, pay, buy, post or publish. Never learned (D38).
    Irreversible,
    /// The phrase is already a trigger, or a bundled phrase.
    TakenByTrigger,
    /// The phrase is a negative or opposite of a routine of that app.
    TakenByNegative,
    /// Already learned for another routine; only a phrase taught by the
    /// user replaces it.
    LearnedForAnotherRoutine,
    /// A literal phrase (`template: false`) for a routine with slots: it
    /// would fire the routine without its slot values.
    NeedsTemplate,
}

/// What [`SqliteStore::record_phrase_result`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhraseResult {
    /// The counters were updated.
    Recorded(LearnedPhrase),
    /// It now has more failures than successes and was deleted.
    Deleted(LearnedPhrase),
    /// No such learned phrase.
    Unknown,
}

/// One entry of the phrase file: a phrase and the routine it triggers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedPhrase {
    /// The phrase, normalized; `{name}` placeholders for slots, `{app}` for
    /// the app name of an [`APP_PATTERN`] entry.
    pub phrase: String,
    /// A bundled routine id, or [`APP_PATTERN`].
    pub routine: String,
}

/// What the export may not let through, besides what the store knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportContext {
    /// More private words or names (for example the user's own name or
    /// the machine's), each checked as a word sequence.
    pub private_terms: Vec<String>,
    /// Successful uses a phrase needs ([`MIN_EXPORT_SUCCESSES`] by default).
    pub min_successes: u32,
}

impl Default for ExportContext {
    fn default() -> Self {
        ExportContext {
            private_terms: Vec::new(),
            min_successes: MIN_EXPORT_SUCCESSES,
        }
    }
}

/// Why a phrase was held back from the export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldReason {
    /// Taught by hand: a private shortcut.
    HandTaught,
    /// Holds literal slot values.
    NotTemplate,
    /// Fewer successful uses than required.
    TooFewUses,
    /// It failed at least once.
    HasFailures,
    /// Its routine is gone.
    UnknownRoutine,
    /// Its routine is irreversible.
    Irreversible,
    /// Its routine is neither bundled nor a generated "open X" routine.
    NotBundled,
    /// An "open X" phrase in which the app's name was not found.
    AppNameNotFound,
    /// It holds the name of an entity of the user's cache.
    Entity,
    /// It holds a vocabulary term, an alias or a private term of the
    /// context.
    PrivateTerm,
    /// A path, address, long number, over-long token or unknown
    /// placeholder.
    UnsafeToken,
    /// A word outside the public word list.
    UnknownWord,
    /// The same phrase is already bundled, generated or kept.
    Duplicate,
}

impl HoldReason {
    /// The fixed name of the reason, for the local screen.
    pub fn as_str(self) -> &'static str {
        match self {
            HoldReason::HandTaught => "hand_taught",
            HoldReason::NotTemplate => "not_template",
            HoldReason::TooFewUses => "too_few_uses",
            HoldReason::HasFailures => "has_failures",
            HoldReason::UnknownRoutine => "unknown_routine",
            HoldReason::Irreversible => "irreversible",
            HoldReason::NotBundled => "not_bundled",
            HoldReason::AppNameNotFound => "app_name_not_found",
            HoldReason::Entity => "entity",
            HoldReason::PrivateTerm => "private_term",
            HoldReason::UnsafeToken => "unsafe_token",
            HoldReason::UnknownWord => "unknown_word",
            HoldReason::Duplicate => "duplicate",
        }
    }
}

/// A phrase the export left out. For the local screen only: never written
/// into the phrase file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldBack {
    /// The phrase as learned.
    pub phrase: String,
    /// Its routine.
    pub routine: RoutineId,
    /// Why.
    pub reason: HoldReason,
}

/// The result of [`SqliteStore::export_shareable`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhraseExport {
    /// What may be written to the phrase file, sorted.
    pub kept: Vec<ExportedPhrase>,
    /// What was left out, and why.
    pub held_back: Vec<HeldBack>,
}

/// Verbs whose routines are never given a learned phrase, whatever their
/// `reversible` flag says.
const IRREVERSIBLE_VERBS: [&str; 10] = [
    "quit", "close", "exit", "send", "delete", "remove", "pay", "buy", "post", "publish",
];

/// True when the routine is never given a learned phrase: marked
/// irreversible, a step with a declared risk, a step that quits an app, or
/// one of [`IRREVERSIBLE_VERBS`] (the hand-written quits are marked
/// reversible).
fn irreversible(r: &Routine) -> bool {
    !r.reversible
        || r.verb
            .as_deref()
            .is_some_and(|v| IRREVERSIBLE_VERBS.contains(&v.trim().to_lowercase().as_str()))
        || r.routes
            .iter()
            .flat_map(|x| x.steps())
            .any(|s| s.risk.is_some() || matches!(s.action, reflex_types::StepAction::Quit(_)))
}

/// The normalized phrase and its placeholder names, or why it cannot be a
/// phrase.
fn check_text(raw: &str) -> Result<(String, Vec<String>), PhraseRefusal> {
    if raw.chars().any(char::is_control) {
        return Err(PhraseRefusal::ControlCharacters);
    }
    let phrase = norm(raw);
    if phrase.is_empty() {
        return Err(PhraseRefusal::Empty);
    }
    if phrase.chars().count() > MAX_PHRASE_CHARS || phrase.split(' ').count() > MAX_PHRASE_WORDS {
        return Err(PhraseRefusal::TooLong);
    }
    let names = placeholder_names(&phrase).ok_or(PhraseRefusal::BadPlaceholder)?;
    Ok((phrase, names))
}

/// The `{name}` placeholders of a phrase; `None` when a brace is not part
/// of one (`name` is lower case letters, digits and `_`).
fn placeholder_names(phrase: &str) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut rest = phrase;
    while let Some(open) = rest.find(['{', '}']) {
        if rest[open..].starts_with('}') {
            return None;
        }
        let after = &rest[open + 1..];
        let close = after.find('}')?;
        let name = &after[..close];
        let ok = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !ok {
            return None;
        }
        names.push(name.to_owned());
        rest = &after[close + 1..];
    }
    Some(names)
}

/// The request wording with each slot value replaced by `{name}`, for a
/// learned phrase. Every value given for one of the routine's slots must
/// occur in the text as whole words, else `None`: the caller then stores
/// the literal wording with `template: false`, which is never exported.
/// Also `None` for a text that holds a brace or a control character.
pub fn templated(request_text: &str, slots: &SlotValues, routine: &Routine) -> Option<String> {
    if request_text
        .chars()
        .any(|c| c.is_control() || c == '{' || c == '}')
    {
        return None;
    }
    let mut words: Vec<String> = norm(request_text).split(' ').map(str::to_owned).collect();
    let mut values: Vec<(&String, Vec<String>)> = Vec::new();
    for (name, value) in slots.iter().filter(|(n, _)| routine.slots.contains_key(*n)) {
        let v = norm(value.display());
        if v.is_empty() || v.contains(['{', '}']) {
            return None;
        }
        values.push((name, v.split(' ').map(str::to_owned).collect()));
    }
    // The longest value first, so a value inside another is not cut out.
    values.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    for (name, value) in values {
        let mut out = Vec::with_capacity(words.len());
        let mut i = 0;
        let mut found = false;
        while i < words.len() {
            if words[i..].starts_with(&value) {
                out.push(format!("{{{name}}}"));
                i += value.len();
                found = true;
            } else {
                out.push(words[i].clone());
                i += 1;
            }
        }
        if !found {
            return None;
        }
        words = out;
    }
    let text = words.join(" ");
    (!text.is_empty()).then_some(text)
}

/// The header of a written phrase file.
const FILE_HEADER: &str = "\
# Bundled phrases (D39): wordings learned on someone's machine, exported
# through the privacy filter of reflex-store (`export_shareable`) and read
# by a human before they were committed here. Each one is an extra trigger
# of a routine at tier 1, on every install.
#
# `routine` is the id of a routine in the bundled maps, or the pattern
# \"open.{app}\": the generated \"open X\" routine of every installed app,
# `{app}` standing for each of its names. This file is not an app map.
";

/// The phrase file for `kept`: a header comment, then one entry per line,
/// `- { phrase: \"...\", routine: \"...\" }`. Held-back phrases are never
/// given to it.
pub fn write_phrase_file(kept: &[ExportedPhrase]) -> String {
    let quote = |s: &str| {
        let mut q = String::with_capacity(s.len() + 2);
        q.push('"');
        for c in s.chars() {
            match c {
                '"' => q.push_str("\\\""),
                '\\' => q.push_str("\\\\"),
                c if c.is_control() => {}
                c => q.push(c),
            }
        }
        q.push('"');
        q
    };
    let mut out = String::from(FILE_HEADER);
    if kept.is_empty() {
        out.push_str("phrases: []\n");
        return out;
    }
    out.push_str("phrases:\n");
    for e in kept {
        out.push_str(&format!(
            "  - {{ phrase: {}, routine: {} }}\n",
            quote(&e.phrase),
            quote(&e.routine)
        ));
    }
    out
}

/// Reads a phrase file: a mapping with one key, `phrases`, a list of
/// `{ phrase, routine }`. Every phrase is normalized and must be a valid
/// phrase; an [`APP_PATTERN`] entry must hold [`APP_PLACEHOLDER`]. An
/// empty or comment-only text is an empty list.
pub fn parse_phrase_file(text: &str) -> Result<Vec<ExportedPhrase>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        phrases: Vec<ExportedPhrase>,
    }
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    if value.is_null() {
        return Ok(Vec::new());
    }
    let file: File = serde_yaml_ng::from_value(value).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(file.phrases.len());
    for (i, e) in file.phrases.into_iter().enumerate() {
        let (phrase, names) =
            check_text(&e.phrase).map_err(|r| format!("entry {}: {r:?}", i + 1))?;
        let routine = e.routine.trim().to_owned();
        if routine.is_empty() || routine.contains(char::is_whitespace) {
            return Err(format!("entry {}: bad routine {:?}", i + 1, e.routine));
        }
        if routine == APP_PATTERN && !names.iter().any(|n| n == "app") {
            return Err(format!(
                "entry {}: an {APP_PATTERN} phrase needs {APP_PLACEHOLDER}",
                i + 1
            ));
        }
        out.push(ExportedPhrase { phrase, routine });
    }
    Ok(out)
}

/// The phrases of the embedded phrase file. A file that does not parse
/// gives none (the bundled-maps test keeps it parsing).
pub(crate) fn embedded_phrases() -> Vec<ExportedPhrase> {
    parse_phrase_file(BUNDLED_PHRASES).unwrap_or_default()
}

/// The templates of the [`APP_PATTERN`] entries.
pub(crate) fn app_templates(phrases: &[ExportedPhrase]) -> Vec<String> {
    phrases
        .iter()
        .filter(|e| e.routine == APP_PATTERN)
        .map(|e| e.phrase.clone())
        .collect()
}

/// What the embedded bundled maps say, read once.
struct BundledText {
    ids: HashSet<String>,
    triggers: HashSet<String>,
    words: HashSet<String>,
}

fn bundled_text() -> &'static BundledText {
    static TEXT: OnceLock<BundledText> = OnceLock::new();
    TEXT.get_or_init(|| {
        let mut t = BundledText {
            ids: HashSet::new(),
            triggers: HashSet::new(),
            words: COMMON_WORDS.iter().map(|w| (*w).to_owned()).collect(),
        };
        let add_words = |text: &str, words: &mut HashSet<String>| {
            for w in text.split(|c: char| c.is_whitespace() || c == '_') {
                let w = trim_token(&w.to_lowercase());
                if !w.is_empty() && !w.contains(['{', '}']) {
                    words.insert(w);
                }
            }
        };
        for (_, text) in bundled_map_files() {
            let Ok(YamlDoc::Map(map)) = parse_yaml(text) else {
                continue;
            };
            for r in &map.routines {
                t.ids.insert(r.id.as_str().to_owned());
                for s in r.triggers.iter().chain(&r.negatives).chain(&r.opposites) {
                    add_words(s, &mut t.words);
                }
                for s in &r.triggers {
                    t.triggers.insert(norm(s));
                }
            }
            for l in &map.landmarks {
                add_words(&l.name, &mut t.words);
            }
        }
        t
    })
}

/// A token without the punctuation that may end or start a spoken word.
fn trim_token(w: &str) -> String {
    w.trim_matches(|c: char| matches!(c, '?' | '!' | ',' | ';' | '"' | '(' | ')'))
        .to_owned()
}

/// Whether one word of a phrase may leave the machine.
fn token_verdict(token: &str, public: &HashSet<String>) -> Result<(), HoldReason> {
    let t = trim_token(token);
    if t.is_empty() {
        return Ok(());
    }
    if t.chars().count() > 20 || t.contains(['@', '/', '\\', '.', ':']) {
        return Err(HoldReason::UnsafeToken);
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return match t.parse::<u32>() {
            Ok(n) if t.len() <= 2 && n <= 31 => Ok(()),
            _ => Err(HoldReason::UnsafeToken),
        };
    }
    if t.chars()
        .any(|c| !(c.is_alphabetic() || c == '\'' || c == '-'))
    {
        return Err(HoldReason::UnsafeToken);
    }
    if public.contains(&t) {
        Ok(())
    } else {
        Err(HoldReason::UnknownWord)
    }
}

/// True when `needle` occurs in `hay` as a run of whole words.
fn contains_run(hay: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// The words of a name, as private-term matching sees them.
fn words_of(s: &str) -> Vec<String> {
    let f = fold_name(s);
    if f.is_empty() {
        Vec::new()
    } else {
        f.split(' ').map(str::to_owned).collect()
    }
}

/// Replaces every whole-word occurrence of any of `names` (longest first)
/// by [`APP_PLACEHOLDER`]. `None` when none occurs.
fn generalize_app(phrase: &str, names: &[String]) -> Option<String> {
    let mut names: Vec<Vec<String>> = names
        .iter()
        .map(|n| n.split(' ').map(str::to_owned).collect())
        .collect();
    names.sort_by_key(|n: &Vec<String>| std::cmp::Reverse(n.len()));
    let words: Vec<String> = phrase.split(' ').map(str::to_owned).collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    let mut found = false;
    while i < words.len() {
        match names
            .iter()
            .find(|n| !n.is_empty() && words[i..].starts_with(n))
        {
            Some(n) => {
                out.push(APP_PLACEHOLDER.to_owned());
                i += n.len();
                found = true;
            }
            None => {
                out.push(words[i].clone());
                i += 1;
            }
        }
    }
    found.then(|| out.join(" "))
}

fn origin_text(o: PhraseOrigin) -> &'static str {
    match o {
        PhraseOrigin::ModelChoice => "model_choice",
        PhraseOrigin::AppLookup => "app_lookup",
        PhraseOrigin::User => "user",
        PhraseOrigin::Bundled => "bundled",
    }
}

fn origin_from(s: &str) -> PhraseOrigin {
    match s {
        "model_choice" => PhraseOrigin::ModelChoice,
        "app_lookup" => PhraseOrigin::AppLookup,
        "bundled" => PhraseOrigin::Bundled,
        // Unknown text is the most private reading: never exported.
        _ => PhraseOrigin::User,
    }
}

fn row_to_phrase(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearnedPhrase> {
    Ok(LearnedPhrase {
        phrase: r.get(0)?,
        routine: RoutineId::from(r.get::<_, String>(1)?),
        origin: origin_from(&r.get::<_, String>(2)?),
        template: r.get::<_, i64>(3)? != 0,
        successes: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
        failures: u32::try_from(r.get::<_, i64>(5)?).unwrap_or(u32::MAX),
        last_used_unix_ms: u64::try_from(r.get::<_, i64>(6)?).unwrap_or(0),
    })
}

const SELECT: &str =
    "SELECT phrase, routine, origin, template, successes, failures, last_used FROM learned_phrases";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn put(c: &rusqlite::Connection, p: &LearnedPhrase) -> Result<(), StoreError> {
    c.execute(
        "INSERT INTO learned_phrases
           (phrase, routine, origin, template, successes, failures, last_used)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (phrase) DO UPDATE SET routine = ?2, origin = ?3, template = ?4,
           successes = ?5, failures = ?6, last_used = ?7",
        params![
            p.phrase,
            p.routine.as_str(),
            origin_text(p.origin),
            i64::from(p.template),
            i64::from(p.successes),
            i64::from(p.failures),
            i64::try_from(p.last_used_unix_ms).unwrap_or(i64::MAX),
        ],
    )
    .map_err(engine)?;
    Ok(())
}

impl SqliteStore {
    /// Learns a phrase for an existing routine (D38). Refused (see
    /// [`PhraseRefusal`]): a bundled origin; an empty, over-long or
    /// control-character phrase; a bad placeholder; a routine that does
    /// not exist or is irreversible; a phrase that is already a trigger or
    /// bundled phrase of any routine, or a negative or opposite of a
    /// routine of the same app; a phrase learned for another routine,
    /// unless this one is taught by the user ([`PhraseOrigin::User`]), which
    /// replaces it. A phrase learned again for the same routine is updated:
    /// template flag, last use, and origin `user` when taught by hand.
    pub fn learn_phrase(&self, lp: &LearnedPhrase) -> Result<Learned, StoreError> {
        let refuse = |r| Ok(Learned::Refused(r));
        if lp.origin == PhraseOrigin::Bundled {
            return refuse(PhraseRefusal::BundledOrigin);
        }
        let (phrase, names) = match check_text(&lp.phrase) {
            Ok(x) => x,
            Err(r) => return refuse(r),
        };
        let base = self.base_routines()?;
        let Some(routine) = base.iter().find(|r| r.id == lp.routine) else {
            return refuse(PhraseRefusal::NoSuchRoutine);
        };
        if irreversible(routine) {
            return refuse(PhraseRefusal::Irreversible);
        }
        if (!lp.template && !names.is_empty())
            || names.iter().any(|n| !routine.slots.contains_key(n))
        {
            return refuse(PhraseRefusal::BadPlaceholder);
        }
        if !lp.template && !routine.slots.is_empty() {
            return refuse(PhraseRefusal::NeedsTemplate);
        }
        let bundled = self
            .bundled_phrases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if base
            .iter()
            .any(|r| r.triggers.iter().any(|t| norm(t) == phrase))
            || bundled.iter().any(|e| e.phrase == phrase)
        {
            return refuse(PhraseRefusal::TakenByTrigger);
        }
        let app = routine
            .valid_for
            .as_ref()
            .map(|v| v.app.as_str().to_lowercase());
        let same_app = |r: &&Routine| {
            r.id == routine.id
                || (app.is_some()
                    && r.valid_for.as_ref().map(|v| v.app.as_str().to_lowercase()) == app)
        };
        if base.iter().filter(same_app).any(|r| {
            r.negatives
                .iter()
                .chain(&r.opposites)
                .any(|n| norm(n) == phrase)
        }) {
            return refuse(PhraseRefusal::TakenByNegative);
        }
        let incoming = LearnedPhrase {
            phrase: phrase.clone(),
            ..lp.clone()
        };
        self.write(|c| {
            let old: Option<LearnedPhrase> = c
                .query_row(
                    &format!("{SELECT} WHERE phrase = ?1"),
                    [&phrase],
                    row_to_phrase,
                )
                .optional()
                .map_err(engine)?;
            match old {
                None => {
                    put(c, &incoming)?;
                    Ok(Learned::Added)
                }
                Some(old) if old.routine == incoming.routine => {
                    let merged = LearnedPhrase {
                        origin: if incoming.origin == PhraseOrigin::User {
                            PhraseOrigin::User
                        } else {
                            old.origin
                        },
                        template: incoming.template,
                        last_used_unix_ms: old.last_used_unix_ms.max(incoming.last_used_unix_ms),
                        ..old
                    };
                    put(c, &merged)?;
                    Ok(Learned::Updated)
                }
                Some(_) if incoming.origin == PhraseOrigin::User => {
                    put(c, &incoming)?;
                    Ok(Learned::Updated)
                }
                Some(_) => Ok(Learned::Refused(PhraseRefusal::LearnedForAnotherRoutine)),
            }
        })
    }

    /// Counts one run through a learned phrase and sets its last use to
    /// now. A phrase left with more failures than successes is deleted.
    pub fn record_phrase_result(&self, phrase: &str, ok: bool) -> Result<PhraseResult, StoreError> {
        let key = norm(phrase);
        self.write(|c| {
            let Some(mut p) = c
                .query_row(
                    &format!("{SELECT} WHERE phrase = ?1"),
                    [&key],
                    row_to_phrase,
                )
                .optional()
                .map_err(engine)?
            else {
                return Ok(PhraseResult::Unknown);
            };
            if ok {
                p.successes = p.successes.saturating_add(1);
            } else {
                p.failures = p.failures.saturating_add(1);
            }
            p.last_used_unix_ms = now_ms();
            if p.failures > p.successes {
                c.execute("DELETE FROM learned_phrases WHERE phrase = ?1", [&key])
                    .map_err(engine)?;
                return Ok(PhraseResult::Deleted(p));
            }
            put(c, &p)?;
            Ok(PhraseResult::Recorded(p))
        })
    }

    /// Deletes a learned phrase. True when there was one.
    pub fn forget_phrase(&self, phrase: &str) -> Result<bool, StoreError> {
        let key = norm(phrase);
        self.write(|c| {
            Ok(
                c.execute("DELETE FROM learned_phrases WHERE phrase = ?1", [&key])
                    .map_err(engine)?
                    > 0,
            )
        })
    }

    /// Every learned phrase, by phrase. Bundled phrases are not here.
    pub fn learned_phrases(&self) -> Result<Vec<LearnedPhrase>, StoreError> {
        let c = self.conn();
        let mut st = c
            .prepare(&format!("{SELECT} ORDER BY phrase"))
            .map_err(engine)?;
        let rows = st.query_map([], row_to_phrase).map_err(engine)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(engine)
    }

    /// Replaces the bundled phrases held in memory (the embedded
    /// `maps/phrases.yaml` at open). [`APP_PATTERN`] entries reach the
    /// generated routines at the next load; the others apply at once.
    pub fn set_bundled_phrases(&self, phrases: Vec<ExportedPhrase>) {
        *self
            .bundled_phrases
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = phrases;
    }

    /// The bundled phrases held in memory.
    pub fn bundled_phrases(&self) -> Vec<ExportedPhrase> {
        self.bundled_phrases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Adds the bundled phrases (by routine id) and the learned phrases to
    /// `routines` as triggers. A phrase is skipped when it is already a
    /// trigger or a negative of any routine, when its routine is missing or
    /// irreversible, or when a placeholder is not one of its slots. Bundled
    /// phrases come first. Status is never changed.
    pub(crate) fn overlay_phrases(&self, routines: &mut [Routine]) -> Result<(), StoreError> {
        let learned = self.learned_phrases()?;
        let bundled = self.bundled_phrases();
        if learned.is_empty() && bundled.iter().all(|e| e.routine == APP_PATTERN) {
            return Ok(());
        }
        let mut taken: HashSet<String> = routines
            .iter()
            .flat_map(|r| r.triggers.iter().chain(&r.negatives).map(|t| norm(t)))
            .collect();
        let entries = bundled
            .iter()
            .filter(|e| e.routine != APP_PATTERN)
            .map(|e| (e.phrase.clone(), e.routine.clone(), true))
            .chain(
                learned
                    .into_iter()
                    .map(|p| (p.phrase, p.routine.as_str().to_owned(), p.template)),
            );
        for (phrase, id, template) in entries {
            if taken.contains(&phrase) {
                continue;
            }
            let Some(r) = routines.iter_mut().find(|r| r.id.as_str() == id) else {
                continue;
            };
            let slots_ok = placeholder_names(&phrase)
                .is_some_and(|ns| ns.iter().all(|n| r.slots.contains_key(n)));
            // A literal phrase would fire a routine without its slot values.
            let literal_on_slots = !template && !r.slots.is_empty();
            if irreversible(r) || !slots_ok || literal_on_slots {
                continue;
            }
            r.triggers.push(phrase.clone());
            taken.insert(phrase);
        }
        Ok(())
    }

    /// The learned phrases that may ship (D39), and the ones held back with
    /// why. An allowlist: a phrase is kept only when all of these hold:
    ///
    /// - it is shareable ([`LearnedPhrase::shareable`]: a template, not
    ///   taught by hand), has at least `ctx.min_successes` successes and no
    ///   failure;
    /// - its routine exists, is not irreversible, and is a routine of the
    ///   bundled maps, or a generated "open X" routine, whose app name is
    ///   then replaced by `{app}` and the entry stored against
    ///   [`APP_PATTERN`] (held back when the name is not in the phrase);
    /// - it holds no name of an entity of the cache, no vocabulary term or
    ///   spoken form (except installed-app names), no alias and no term of
    ///   `ctx`, as whole words;
    /// - every word left after the placeholders is a public word: a word of
    ///   the bundled maps' triggers, negatives, opposites and landmark
    ///   names, or of a fixed list of common English words; a number only
    ///   from 0 to 31; no `@ / \ . :` and nothing over 20 characters;
    /// - it is not already a bundled trigger or phrase, a generated
    ///   phrasing, or kept once already.
    ///
    /// Writes nothing and sends nothing.
    pub fn export_shareable(&self, ctx: &ExportContext) -> Result<PhraseExport, StoreError> {
        let learned = self.learned_phrases()?;
        let routines = self.base_routines()?;
        let text = bundled_text();
        let bundled = self.bundled_phrases();
        let generated: HashSet<RoutineId> = self
            .generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let installed: Vec<InstalledApp> = self
            .installed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (entity_terms, private_terms) = self.private_word_runs(ctx)?;
        let mut dupes: HashSet<(String, String)> = bundled
            .iter()
            .map(|e| (e.phrase.clone(), e.routine.clone()))
            .collect();
        for p in OPEN_PHRASINGS {
            dupes.insert((format!("{p} {APP_PLACEHOLDER}"), APP_PATTERN.to_owned()));
        }

        let mut out = PhraseExport::default();
        let mut kept: BTreeSet<ExportedPhrase> = BTreeSet::new();
        for lp in learned {
            let verdict = (|| -> Result<ExportedPhrase, HoldReason> {
                if lp.origin == PhraseOrigin::User {
                    return Err(HoldReason::HandTaught);
                }
                if !lp.shareable() {
                    return Err(HoldReason::NotTemplate);
                }
                if lp.successes < ctx.min_successes {
                    return Err(HoldReason::TooFewUses);
                }
                if lp.failures > 0 {
                    return Err(HoldReason::HasFailures);
                }
                let routine = routines
                    .iter()
                    .find(|r| r.id == lp.routine)
                    .ok_or(HoldReason::UnknownRoutine)?;
                if irreversible(routine) {
                    return Err(HoldReason::Irreversible);
                }
                let id = lp.routine.as_str();
                let (phrase, target, allowed): (String, String, Vec<String>) =
                    if text.ids.contains(id) {
                        let slots = routine.slots.keys().cloned().collect();
                        (lp.phrase.clone(), id.to_owned(), slots)
                    } else if generated.contains(&lp.routine) && id.starts_with("open.") {
                        let key = &id["open.".len()..];
                        let app = installed
                            .iter()
                            .find(|a| a.bundle_id.trim().to_lowercase() == key)
                            .ok_or(HoldReason::AppNameNotFound)?;
                        let (_, names) = name_variants(app);
                        let general = generalize_app(&lp.phrase, &names)
                            .ok_or(HoldReason::AppNameNotFound)?;
                        (general, APP_PATTERN.to_owned(), vec!["app".to_owned()])
                    } else {
                        return Err(HoldReason::NotBundled);
                    };
                let names = placeholder_names(&phrase).ok_or(HoldReason::UnsafeToken)?;
                if names.iter().any(|n| !allowed.contains(n)) {
                    return Err(HoldReason::UnsafeToken);
                }
                let plain: Vec<String> = phrase
                    .split(' ')
                    .filter(|w| !(w.starts_with('{') && w.ends_with('}')))
                    .map(str::to_owned)
                    .collect();
                let folded: Vec<String> = plain.iter().flat_map(|w| words_of(w)).collect();
                if entity_terms.iter().any(|t| contains_run(&folded, t)) {
                    return Err(HoldReason::Entity);
                }
                if private_terms.iter().any(|t| contains_run(&folded, t)) {
                    return Err(HoldReason::PrivateTerm);
                }
                for w in &plain {
                    token_verdict(w, &text.words)?;
                }
                if (target != APP_PATTERN && text.triggers.contains(&phrase))
                    || dupes.contains(&(phrase.clone(), target.clone()))
                {
                    return Err(HoldReason::Duplicate);
                }
                Ok(ExportedPhrase {
                    phrase,
                    routine: target,
                })
            })();
            match verdict {
                Ok(e) if kept.contains(&e) => out.held_back.push(HeldBack {
                    phrase: lp.phrase,
                    routine: lp.routine,
                    reason: HoldReason::Duplicate,
                }),
                Ok(e) => {
                    kept.insert(e);
                }
                Err(reason) => out.held_back.push(HeldBack {
                    phrase: lp.phrase,
                    routine: lp.routine,
                    reason,
                }),
            }
        }
        out.kept = kept.into_iter().collect();
        Ok(out)
    }

    /// The word runs that must not leave the machine: entity names, then
    /// every vocabulary term and spoken form except installed-app names,
    /// every alias (heard and canonical), and the context's terms.
    fn private_word_runs(
        &self,
        ctx: &ExportContext,
    ) -> Result<(Vec<WordRun>, Vec<WordRun>), StoreError> {
        let c = self.conn();
        let mut entities = Vec::new();
        let mut st = c.prepare("SELECT body FROM entities").map_err(engine)?;
        for body in st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(engine)?
        {
            let body = body.map_err(engine)?;
            if let Ok(e) = serde_json::from_str::<Entity>(&body) {
                entities.push(words_of(&e.name));
            }
        }
        let mut private: Vec<Vec<String>> = Vec::new();
        let mut st = c
            .prepare("SELECT canonical, spoken_forms FROM terms WHERE source != 'installed_app'")
            .map_err(engine)?;
        for row in st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(engine)?
        {
            let (canonical, forms) = row.map_err(engine)?;
            private.push(words_of(&canonical));
            let forms: Vec<String> = serde_json::from_str(&forms).unwrap_or_default();
            private.extend(forms.iter().map(|f| words_of(f)));
        }
        let mut st = c
            .prepare("SELECT heard, canonical FROM term_aliases")
            .map_err(engine)?;
        for row in st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(engine)?
        {
            let (heard, canonical) = row.map_err(engine)?;
            private.push(words_of(&heard));
            private.push(words_of(&canonical));
        }
        private.extend(ctx.private_terms.iter().map(|t| words_of(t)));
        entities.retain(|t| !t.is_empty());
        private.retain(|t| !t.is_empty());
        Ok((entities, private))
    }
}

/// A name as a run of folded words.
type WordRun = Vec<String>;

/// Common English words a shipped phrase may use besides the bundled maps'
/// own words: articles, pronouns, prepositions, common command verbs, UI
/// nouns, time words, numbers and ordinals. No names.
const COMMON_WORDS: &[&str] = &[
    // articles, determiners, pronouns
    "a",
    "an",
    "the",
    "this",
    "that",
    "these",
    "those",
    "my",
    "your",
    "our",
    "its",
    "their",
    "me",
    "i",
    "you",
    "we",
    "it",
    "us",
    "them",
    "mine",
    "yours",
    "some",
    "any",
    "all",
    "every",
    "each",
    "no",
    "none",
    "other",
    "another",
    "same",
    "next",
    "previous",
    "last",
    "first",
    "new",
    "old",
    "current",
    "recent",
    "latest",
    "more",
    "less",
    "most",
    "few",
    "many",
    "both",
    "either",
    "one's",
    "what",
    "which",
    "who",
    "where",
    "when",
    "how",
    "why",
    "what's",
    "it's",
    "i'm",
    "let's",
    "don't",
    "can't",
    "won't",
    // prepositions, conjunctions, particles
    "to",
    "of",
    "in",
    "on",
    "at",
    "for",
    "from",
    "with",
    "without",
    "by",
    "about",
    "into",
    "onto",
    "over",
    "under",
    "up",
    "down",
    "out",
    "off",
    "back",
    "away",
    "around",
    "through",
    "between",
    "before",
    "after",
    "since",
    "until",
    "till",
    "near",
    "inside",
    "within",
    "and",
    "or",
    "but",
    "so",
    "then",
    "if",
    "as",
    "than",
    "also",
    "just",
    "only",
    "again",
    "now",
    "here",
    "there",
    "please",
    "thanks",
    "ok",
    "okay",
    "yes",
    "not",
    "too",
    "very",
    // helper verbs
    "is",
    "are",
    "be",
    "am",
    "was",
    "do",
    "does",
    "can",
    "could",
    "would",
    "will",
    "should",
    "want",
    "need",
    "like",
    "have",
    "has",
    "get",
    "got",
    "let",
    "may",
    "might",
    "must",
    // command verbs
    "open",
    "close",
    "show",
    "hide",
    "pull",
    "bring",
    "give",
    "take",
    "put",
    "make",
    "find",
    "search",
    "look",
    "switch",
    "go",
    "start",
    "stop",
    "launch",
    "run",
    "focus",
    "display",
    "view",
    "see",
    "check",
    "load",
    "reload",
    "refresh",
    "jump",
    "move",
    "scroll",
    "zoom",
    "turn",
    "toggle",
    "enable",
    "disable",
    "set",
    "change",
    "create",
    "add",
    "write",
    "type",
    "read",
    "play",
    "pause",
    "resume",
    "skip",
    "select",
    "pick",
    "choose",
    "copy",
    "paste",
    "cut",
    "undo",
    "redo",
    "save",
    "print",
    "share",
    "send",
    "reply",
    "forward",
    "mark",
    "list",
    "sort",
    "filter",
    "clear",
    "reset",
    "return",
    "head",
    "navigate",
    "visit",
    "browse",
    "flip",
    "fire",
    "bring",
    "keep",
    "leave",
    "exit",
    "quit",
    "minimize",
    "maximize",
    "expand",
    "collapse",
    "pin",
    "unpin",
    "lock",
    "mute",
    "unmute",
    "tell",
    "remind",
    "schedule",
    "book",
    "plan",
    "call",
    "ask",
    "help",
    "use",
    "try",
    "work",
    // UI and everyday nouns
    "app",
    "apps",
    "application",
    "window",
    "windows",
    "tab",
    "tabs",
    "page",
    "pages",
    "view",
    "screen",
    "menu",
    "bar",
    "sidebar",
    "panel",
    "pane",
    "list",
    "item",
    "items",
    "file",
    "files",
    "folder",
    "folders",
    "document",
    "documents",
    "note",
    "notes",
    "event",
    "events",
    "calendar",
    "message",
    "messages",
    "mail",
    "email",
    "inbox",
    "draft",
    "drafts",
    "chat",
    "settings",
    "preferences",
    "home",
    "desktop",
    "search",
    "results",
    "history",
    "bookmark",
    "bookmarks",
    "downloads",
    "link",
    "links",
    "thing",
    "things",
    "stuff",
    "everything",
    "something",
    "nothing",
    "schedule",
    "agenda",
    "day",
    "days",
    "week",
    "weeks",
    "month",
    "months",
    "year",
    "years",
    "time",
    "date",
    "hour",
    "hours",
    "minute",
    "minutes",
    // time words
    "today",
    "tomorrow",
    "yesterday",
    "tonight",
    "morning",
    "afternoon",
    "evening",
    "night",
    "weekend",
    "daily",
    "weekly",
    "monthly",
    "yearly",
    "soon",
    "later",
    "earlier",
    "ago",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "january",
    "february",
    "march",
    "april",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    // numbers and ordinals
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "second",
    "third",
    "fourth",
    "fifth",
    "sixth",
    "seventh",
    "eighth",
    "ninth",
    "tenth",
    "half",
    "top",
    "bottom",
    "left",
    "right",
    "middle",
    "end",
    "full",
];
