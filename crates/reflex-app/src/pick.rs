//! The model picks an existing routine for a request no saved phrase
//! matched (D38). The model never writes steps: it is given a short list of
//! existing, reversible routines and answers one id or none. A pick that
//! is safe runs straight away ([`auto_run`], config `pick_auto_run`, on by
//! default): it still goes through the gate and the executor, and the user
//! sees "Understood as: …". Any other pick asks "Did you mean …?" before
//! anything runs.
//!
//! What leaves the machine, and only when the fallback is configured: the
//! request text and, per option, its id, its sentence, up to three of its
//! phrases and its slot names ([`reflex_plan::pick`]). Nothing from the
//! screen, the vocabulary or the entity cache.

use reflex_match::plan::AppNames;
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick, MAX_PHRASES};
use reflex_types::{
    CancelToken, GateInput, LlmError, Routine, SafetyGate, SlotValues, Status, StepAction, Verdict,
};

pub use reflex_plan::pick::MAX_ROUTINE_OPTIONS;

/// Picks one of the given routines for a request, or none.
pub trait RoutinePicker: Send + Sync {
    /// One call. May take a second or two (a network round trip); `cancel`
    /// stops it.
    fn pick(
        &self,
        request: &str,
        options: &[RoutineOption],
        cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError>;
}

/// The real picker: Claude through `reflex-plan`, under its spend guard.
#[cfg(feature = "anthropic")]
pub struct AnthropicPicker(pub std::sync::Arc<reflex_plan::anthropic::AnthropicProvider>);

#[cfg(feature = "anthropic")]
impl RoutinePicker for AnthropicPicker {
    fn pick(
        &self,
        request: &str,
        options: &[RoutineOption],
        cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        self.0.pick_routine(request, options, cancel)
    }
}

/// Verbs whose routines are never offered, whatever their `reversible`
/// flag says (the same list the store refuses to learn phrases for).
pub const NEVER_OFFERED_VERBS: [&str; 10] = [
    "quit", "close", "exit", "send", "delete", "remove", "pay", "buy", "post", "publish",
];

/// True when a routine may be offered to the model: active (never shadow
/// or demoted), reversible, no step with a declared risk, no quit step, and
/// not one of [`NEVER_OFFERED_VERBS`]. The caller also asks the matcher
/// whether it treats the routine as irreversible.
pub fn offerable(r: &Routine) -> bool {
    // "Switch back" depends on what was in front before: never a model's
    // pick, so it is never offered for "undo" or learned for other words.
    if crate::everyday::is_switch_back(&r.id) {
        return false;
    }
    // A menu routine is irreversible with the risk `menu` only: offered (it
    // still asks on first use, and a pick is never remembered).
    if crate::menus::first_use_only(r) {
        return true;
    }
    r.status == Status::Active
        && r.reversible
        && !r
            .verb
            .as_deref()
            .is_some_and(|v| NEVER_OFFERED_VERBS.contains(&v.trim().to_lowercase().as_str()))
        && !r
            .routes
            .iter()
            .flat_map(|x| x.steps())
            .any(|s| s.risk.is_some() || matches!(s.action, StepAction::Quit(_)))
}

/// Why a picked routine asks "Did you mean …?" instead of running straight
/// away ([`auto_run`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsksFirst {
    /// Not active, not reversible, or irreversible by its verb or frame.
    Irreversible,
    /// A step declares a risk, or is a built-in action the executor gives
    /// one.
    Risky,
    /// A step quits an app.
    Quits,
    /// A step types text, or sets a value that holds a slot.
    TypesText,
    /// A step launches an app that is not installed, or one named by a
    /// slot.
    LaunchesUnknownApp,
    /// The gate would not allow a step outright.
    GateAsks,
    /// The request joins several commands ("… and then …"); one routine
    /// would do only part of it.
    SeveralParts,
    /// A slot value is not in the user's own words.
    InventedSlot,
    /// A routine generated from an app's menu bar: it asks on first use.
    MenuItem,
}

impl AsksFirst {
    /// True when the question is only whether the pick does what was said
    /// (it types text the model chose, fills a slot with other words, does
    /// one part of several, or presses a menu item never run before), not
    /// whether a step is risky. With step planning allowed, such a request
    /// is planned instead of asked: every planned step goes through the
    /// gate on its own, so nothing risky runs unasked either way.
    pub fn plannable(&self) -> bool {
        matches!(
            self,
            AsksFirst::TypesText
                | AsksFirst::InventedSlot
                | AsksFirst::SeveralParts
                | AsksFirst::MenuItem
        )
    }
}

/// Gate reasons that only say what is not known before the run (the label
/// of an element found by its identifier, the secure state of a field):
/// the gate checks the step again when it runs, with the element read, and
/// asks then if it must.
const KNOWN_AT_RUN: [&str; 2] = ["unknown-target", "secure-unknown"];

/// Whether the request joins several commands with "then". A single
/// routine picked for such a request does only part of it, so it asks.
fn has_several_parts(request: &str) -> bool {
    let words: Vec<String> = request
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    words
        .iter()
        .skip(1)
        .any(|w| w == "then" || w == "puis" || w == "ensuite")
}

/// Whether a routine the model picked runs straight away, or why it asks
/// first. It runs only when all of this holds:
///
/// - active, reversible, and not irreversible for the matcher
///   (`irreversible`, by its verb or frame);
/// - no step declares a risk or is a built-in action with one, quits an
///   app, types text or sets a value holding a slot; a launched app is
///   installed (`installed`) and never named by a slot;
/// - the gate allows every step of every route on what is known before the
///   run: nothing but [`KNOWN_AT_RUN`] reasons (those are checked again,
///   with the element read, when the step runs);
/// - every slot value the model gave is in the user's own words
///   (`request`), word for word.
pub fn auto_run(
    routine: &Routine,
    irreversible: bool,
    gate: &dyn SafetyGate,
    values: &std::collections::BTreeMap<String, String>,
    request: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<(), AsksFirst> {
    if has_several_parts(request) {
        return Err(AsksFirst::SeveralParts);
    }
    // A menu routine is stored irreversible with the declared risk `menu`
    // (asked on first use): its own reason, before the general one.
    if routine.status == Status::Active && crate::menus::is_menu_routine(routine) {
        return Err(AsksFirst::MenuItem);
    }
    if routine.status != Status::Active || !routine.reversible || irreversible {
        return Err(AsksFirst::Irreversible);
    }
    if routine
        .verb
        .as_deref()
        .is_some_and(|v| NEVER_OFFERED_VERBS.contains(&v.trim().to_lowercase().as_str()))
    {
        return Err(AsksFirst::Irreversible);
    }
    let steps: Vec<reflex_types::Step> = routine.routes.iter().flat_map(|r| r.steps()).collect();
    for s in &steps {
        if s.risk.is_some() || reflex_act::system::action_risk(&s.action).is_some() {
            return Err(AsksFirst::Risky);
        }
        match &s.action {
            StepAction::Quit(_) => return Err(AsksFirst::Quits),
            StepAction::Type(_) => return Err(AsksFirst::TypesText),
            StepAction::AxSet { value, .. } if value.contains('{') => {
                return Err(AsksFirst::TypesText)
            }
            StepAction::Launch(app) if app.contains('{') || !installed(app) => {
                return Err(AsksFirst::LaunchesUnknownApp)
            }
            _ => {}
        }
    }
    for s in &steps {
        let d = gate.assess(&GateInput {
            action: s.action.clone(),
            target_label: None,
            target_role: None,
            context: None,
            target_secure: None,
            declared_risk: s.risk.clone(),
            advisory_score: None,
        });
        let outright = match d.verdict {
            Verdict::Allow => true,
            Verdict::Confirm => d.reasons.iter().all(|r| KNOWN_AT_RUN.contains(&r.as_str())),
        };
        if !outright {
            return Err(AsksFirst::GateAsks);
        }
    }
    let said = said_words(request);
    for v in values.values() {
        let w = said_words(v);
        if w.is_empty() || !said.windows(w.len()).any(|x| x == w.as_slice()) {
            return Err(AsksFirst::InventedSlot);
        }
    }
    Ok(())
}

/// Words a paraphrase adds around a routine without naming anything of its
/// own, on top of [`reflex_match::normalize::FUNCTION_WORDS`]: extent and
/// degree ("all the way", "the whole year", "a bit"), verb particles
/// ("zoom out", "turn up"), and the helpers of a purpose clause ("so I can
/// see …"). A noun or a name is never here: it is what a pick must cover.
const PARAPHRASE_WORDS: &[&str] = &[
    "way",
    "whole",
    "entire",
    "completely",
    "fully",
    "bit",
    "little",
    "lot",
    "more",
    "less",
    "much",
    "very",
    "really",
    "too",
    "also",
    "again",
    "instead",
    "out",
    "up",
    "down",
    "off",
    "over",
    "back",
    "away",
    "around",
    "see",
    "look",
    "get",
    "go",
    "make",
    "need",
    "there",
    "here",
    "then",
    "into",
    "onto",
    "by",
    "as",
    "if",
    "when",
    "than",
    "that",
    "which",
    "what",
    "how",
    "thing",
    "things",
    "everything",
    "something",
    "one",
    "ones",
    "am",
    "was",
    "were",
    "been",
    "have",
    "has",
    "had",
    "hey",
    "thanks",
    "thank",
    "kindly",
    "quickly",
];

/// The content words of `request` that the picked `routine` leaves out:
/// empty when the pick covers the request. A pick that drops words which
/// carry the meaning ("open the Reflex Bench folder on my desktop" picked
/// as "open my desktop folder") never runs without asking and is never
/// learned.
///
/// The rule is the matcher's residue rule ([`reflex_match::Tier1::residue`])
/// with a wider set of words that name nothing: a word is accounted for
/// when it is a function or paraphrase word, a word of one of the
/// routine's triggers or of its sentence (`sentence`), its verb or one of
/// that verb's aliases, a word of one of its apps' names, or a word of a
/// slot value the model gave. A paraphrase swaps words, so the words left
/// are offset by the number of content words of the closest trigger the
/// request does not use ("zoom my calendar all the way out so I can see the
/// whole year" for "calendar year view": "zoom" for "view"). A word that
/// names another app is left out even when a trigger uses it, unless the
/// request also names the routine's own app ("search my notes for …" is
/// not a pick of Obsidian's vault search).
pub fn uncovered(
    request: &str,
    routine: &Routine,
    sentence: &str,
    values: &std::collections::BTreeMap<String, String>,
    apps: &AppNames,
) -> Vec<String> {
    use reflex_match::normalize::{is_function_word, normalize};
    let content_of = |text: &str| -> Vec<String> {
        normalize(text)
            .into_iter()
            .filter(|w| !is_function_word(w) && !PARAPHRASE_WORDS.contains(&w.as_str()))
            .collect()
    };
    let near = |a: &str, b: &str| {
        a == b
            || a.strip_suffix('s') == Some(b)
            || b.strip_suffix('s') == Some(a)
            || (a.len() >= 5 && b.len() >= 5 && reflex_match::phonetic::edit_distance(a, b) <= 1)
    };
    // Triggers without their placeholders.
    let triggers: Vec<Vec<String>> = routine
        .triggers
        .iter()
        .map(|t| {
            let plain: String = t
                .split_whitespace()
                .filter(|w| !w.contains('{'))
                .collect::<Vec<_>>()
                .join(" ");
            content_of(&plain)
        })
        .collect();
    let mut known: Vec<String> = triggers.iter().flatten().cloned().collect();
    known.extend(content_of(sentence));
    for v in values.values() {
        known.extend(content_of(v));
    }
    if let Some(verb) = &routine.verb {
        known.extend(normalize(verb));
        if let Some(f) = reflex_match::default_frames()
            .into_iter()
            .find(|f| f.verb.eq_ignore_ascii_case(verb.trim()))
        {
            for a in &f.aliases {
                known.extend(normalize(a));
            }
        }
    }
    let mut app_ids: Vec<String> = routine
        .valid_for
        .iter()
        .map(|v| v.app.to_string())
        .collect();
    for s in routine.routes.iter().flat_map(|r| r.steps()) {
        if let StepAction::Launch(app) = &s.action {
            app_ids.push(app.clone());
        }
    }
    for id in &app_ids {
        known.extend(normalize(id));
        known.extend(normalize(&apps.display(id)));
        for n in apps.names(id) {
            known.extend(normalize(&n));
        }
    }
    let asked = content_of(request);
    let extra: Vec<String> = asked
        .iter()
        .filter(|w| !known.iter().any(|k| near(w, k)))
        .cloned()
        .collect();
    let swapped = triggers
        .iter()
        .map(|t| {
            t.iter()
                .filter(|l| !asked.iter().any(|w| near(w, l)))
                .count()
        })
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = extra.into_iter().skip(swapped).collect();
    // A word that names another app ("notes" for a routine of Obsidian)
    // is never covered by the routine's triggers, even when one of them
    // happens to use it ("… across my obsidian notes"), unless the request
    // also names the routine's own app.
    let own = |w: &str| {
        app_ids.iter().any(|id| {
            normalize(id).iter().any(|n| n == w)
                || apps
                    .names(id)
                    .iter()
                    .any(|n| normalize(n).iter().any(|k| k == w))
        })
    };
    if !asked.iter().any(|w| own(w)) {
        for w in &asked {
            if apps.knows(w) && !own(w) && !out.contains(w) {
                out.push(w.clone());
            }
        }
    }
    out
}

/// Every word, lowercased, punctuation dropped (stop words kept: a slot
/// value is matched word for word).
fn said_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Words that say nothing about which routine is meant.
const STOP_WORDS: [&str; 16] = [
    "a", "an", "the", "to", "my", "me", "in", "on", "of", "for", "and", "please", "it", "this",
    "that", "with",
];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .filter(|w| !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

/// Most options sent in one pick. The pick's answer waits on every
/// input token (the planner waits on the pick's "none"), so the list is
/// cut well below what the picker accepts ([`MAX_ROUTINE_OPTIONS`]).
pub const MAX_SENT_OPTIONS: usize = 24;

/// Sample phrases sent per option: the routine's sentence says what it
/// does; one phrase shows how it is asked for.
pub const SENT_PHRASES: usize = 1;

/// True for a routine generated for every installed app (`open.<bundle
/// id>`, `quit.<bundle id>`): the app lookup answers those requests before
/// the pick, so among options of equal score they come last.
fn generated(id: &reflex_types::RoutineId) -> bool {
    let id = id.as_str();
    id.starts_with("open.") || id.starts_with("quit.")
}

/// The options for one request: at most [`MAX_SENT_OPTIONS`] of the
/// given routines, best first by a cheap deterministic score (how many of
/// the request's words, stop words left out, occur in the routine's
/// triggers and sentence; then hand-written and learned routines before
/// the generated `open.` and `quit.` ones; ties by id), each with its
/// sentence, its first [`SENT_PHRASES`] trigger (placeholders as written)
/// and its slot names.
pub fn options(request: &str, routines: &[Routine], apps: &AppNames) -> Vec<RoutineOption> {
    options_with_menus(request, routines, &[], apps)
}

/// The options for one request when the app in question has menu routines
/// ([`crate::menus`]): at most [`MAX_SENT_OPTIONS`]. First the other
/// routines (hand-written, learned, generated open routines) that share a
/// word with the request, best first; then the app's menu routines, best
/// first (a wording that shares no word with a menu title, "make the text
/// bigger" for "Zoom In", still gets them); then the other routines that
/// share no word, those with slots first. Within each part, as
/// [`options`] orders them. Menu
/// routines of other apps are never offered: the caller passes only the
/// app's.
pub fn options_with_menus(
    request: &str,
    routines: &[Routine],
    menus: &[Routine],
    apps: &AppNames,
) -> Vec<RoutineOption> {
    let order = |v: &mut Vec<(usize, RoutineOption)>| {
        v.sort_by(|(a, x), (b, y)| {
            b.cmp(a)
                .then_with(|| generated(&x.id).cmp(&generated(&y.id)))
                .then_with(|| x.id.cmp(&y.id))
        });
    };
    let (mut hit, mut rest): (Vec<_>, Vec<_>) = scored(request, routines, apps)
        .into_iter()
        .partition(|(score, _)| *score > 0);
    let mut menu = scored(request, menus, apps);
    order(&mut hit);
    order(&mut menu);
    order(&mut rest);
    // A request that shares no word with a routine carries its meaning in
    // words of its own, often a slot's value ("bring up maria garcia"):
    // among those, routines with slots first.
    rest.sort_by_key(|(_, o)| o.slots.is_empty());
    hit.into_iter()
        .chain(menu)
        .chain(rest)
        .take(MAX_SENT_OPTIONS.min(MAX_ROUTINE_OPTIONS))
        .map(|(_, o)| o)
        .collect()
}

/// Each routine as an option, with how many of the request's words occur
/// in its triggers and sentence.
fn scored(request: &str, routines: &[Routine], apps: &AppNames) -> Vec<(usize, RoutineOption)> {
    let asked: Vec<String> = words(request);
    routines
        .iter()
        .map(|r| {
            let sentence = crate::everyday::sentence(r, &SlotValues::new(), apps, "");
            let mut known: Vec<String> = words(&sentence);
            for t in &r.triggers {
                known.extend(words(t));
            }
            let score = asked.iter().filter(|w| known.contains(w)).count();
            let option = RoutineOption {
                id: r.id.clone(),
                sentence,
                phrases: r
                    .triggers
                    .iter()
                    .take(SENT_PHRASES.min(MAX_PHRASES))
                    .cloned()
                    .collect(),
                slots: r.slots.keys().cloned().collect(),
            };
            (score, option)
        })
        .collect()
}

/// What became of one pick call, for the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Picked {
    /// A routine and its slot values (copied from the request text).
    Routine(RoutinePick),
    /// None fits, or the answer was rejected.
    Nothing,
    /// The spend guard refused the call: one fixed line.
    Budget(&'static str),
    /// Cancelled.
    Cancelled,
    /// Any other failure (no key, network), in words that never hold a
    /// key: the request goes on as a no match.
    Failed(String),
}

/// The fixed line for a refusal of the spend guard.
pub fn budget_line(b: &reflex_plan::anthropic::BudgetRefusal) -> &'static str {
    use reflex_plan::anthropic::BudgetRefusal;
    match b {
        BudgetRefusal::Daily { .. } => "Daily budget reached",
        BudgetRefusal::Monthly { .. } => "Monthly budget reached",
        BudgetRefusal::PerRequest { .. } => "Request over the per-request budget",
        BudgetRefusal::LedgerUnreadable | BudgetRefusal::LedgerDamaged { .. } => {
            "Spend ledger cannot be read"
        }
    }
}

/// Sorts a picker's answer.
pub fn classify(r: Result<RoutinePick, PickError>) -> Picked {
    match r {
        Ok(p) if p.routine.is_some() && p.rejected.is_none() => Picked::Routine(p),
        Ok(_) => Picked::Nothing,
        Err(PickError::Llm(LlmError::Cancelled)) => Picked::Cancelled,
        // Refused by the spend guard before anything was sent.
        Err(PickError::Budget(b)) => Picked::Budget(budget_line(&b)),
        Err(e @ (PickError::Input(_) | PickError::Llm(_))) => Picked::Failed(e.to_string()),
    }
}

/// The size the pick's request body is kept under for an ordinary store
/// (see the test `the_pick_body_stays_small`).
#[cfg(test)]
const PICK_BODY_TARGET_BYTES: usize = 9 * 1024 / 2;

#[cfg(test)]
mod tests {
    use super::*;

    fn routine(json: &str) -> Routine {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_active_reversible_harmless_routines_are_offered() {
        let ok = routine(
            r#"{"id":"cal.week","triggers":["show the week"],"reversible":true,"status":"active",
            "routes":[{"via":"ui","steps":[{"launch":"com.example.x"}]}]}"#,
        );
        assert!(offerable(&ok));
        let mut shadow = ok.clone();
        shadow.status = Status::Shadow;
        assert!(!offerable(&shadow));
        let mut irreversible = ok.clone();
        irreversible.reversible = false;
        assert!(!offerable(&irreversible));
        let mut quit = ok.clone();
        quit.verb = Some("Quit".into());
        assert!(!offerable(&quit));
    }

    #[test]
    fn options_are_ranked_by_shared_words_and_capped() {
        let mut rs = Vec::new();
        for i in 0..60 {
            rs.push(routine(&format!(
                r#"{{"id":"r{i:02}","triggers":["do thing {i}"],"reversible":true,"status":"active",
                "routes":[{{"via":"ui","steps":[{{"launch":"com.example.x"}}]}}]}}"#
            )));
        }
        rs.push(routine(
            r#"{"id":"zz.week","triggers":["show the week view"],"reversible":true,"status":"active",
            "routes":[{"via":"ui","steps":[{"launch":"com.example.x"}]}]}"#,
        ));
        let o = options("pull up my week", &rs, &AppNames::new());
        assert_eq!(o.len(), MAX_SENT_OPTIONS);
        assert_eq!(o[0].id.as_str(), "zz.week");
        assert_eq!(o[0].phrases, vec!["show the week view".to_string()]);
        // A generated open routine comes after a hand-written one of the
        // same score.
        let mut with_open = rs.clone();
        with_open.push(routine(
            r#"{"id":"open.com.example.week","triggers":["open week"],"reversible":true,
            "status":"active","routes":[{"via":"ui","steps":[{"launch":"com.example.week"}]}]}"#,
        ));
        let o = options("week", &with_open, &AppNames::new());
        assert_eq!(o[0].id.as_str(), "zz.week");
        assert_eq!(o[1].id.as_str(), "open.com.example.week");
    }

    /// Invented routines shaped like a real store: generated "open"
    /// routines for many apps, a few everyday ones, and menu commands.
    fn store_like() -> (Vec<Routine>, Vec<Routine>) {
        let mut rs = Vec::new();
        for i in 0..70 {
            rs.push(routine(&format!(
                r#"{{"id":"open.com.example.app{i:02}","verb":"open","triggers":["open app{i:02}",
                "launch app{i:02}","start app{i:02}","switch to app{i:02}"],"reversible":true,
                "status":"active","routes":[{{"via":"ui","steps":[{{"launch":"com.example.app{i:02}"}}]}}]}}"#
            )));
        }
        for (id, t) in [
            ("everyday.new_window", "new window"),
            ("everyday.close_tab", "close this tab"),
            ("everyday.web_search", "search the web for {query}"),
            ("everyday.zoom_in", "make it bigger"),
            ("everyday.show_desktop", "show the desktop"),
            ("everyday.screenshot", "take a screenshot"),
        ] {
            rs.push(routine(&format!(
                r#"{{"id":"{id}","triggers":["{t}","please {t}","{t} now"],"reversible":true,
                "status":"active","routes":[{{"via":"ui","steps":[{{"press":"cmd+n"}}]}}]}}"#
            )));
        }
        let mut menus = Vec::new();
        for (i, t) in [
            "New Folder",
            "Duplicate",
            "Rename",
            "Get Info",
            "Show View Options",
        ]
        .iter()
        .enumerate()
        {
            menus.push(routine(&format!(
                r#"{{"id":"menu.com.apple.finder.{i}","triggers":["{t}"],"reversible":true,
                "status":"active","routes":[{{"via":"ui","steps":[{{"press":"cmd+{i}"}}]}}]}}"#
            )));
        }
        (rs, menus)
    }

    /// Request sizes of the pick for a few invented requests over
    /// [`store_like`] (printed with `--nocapture`): the body stays well
    /// under what it was before options were trimmed.
    #[test]
    fn the_pick_body_stays_small() {
        let (rs, menus) = store_like();
        let cfg = reflex_plan::anthropic::AnthropicConfig::default();
        for request in [
            "open the Reflex Bench folder on my desktop in finder",
            "right click Bench oldname in Reflex Bench and rename it to Bench newname",
            "type the numbers one to five each on its own line",
        ] {
            let o = options_with_menus(request, &rs, &menus, &AppNames::new());
            let body = reflex_plan::pick::request_body(&cfg, request, &o).unwrap();
            let bytes = body.to_string().len();
            eprintln!("pick body: {} options, {bytes} bytes", o.len());
            assert!(bytes <= PICK_BODY_TARGET_BYTES, "{bytes}");
        }
    }

    #[test]
    fn guard_refusals_become_one_fixed_line() {
        use reflex_plan::anthropic::BudgetRefusal;
        let b = |r| classify(Err(PickError::Budget(r)));
        assert_eq!(
            b(BudgetRefusal::Daily {
                spent_usd: 1.0,
                limit_usd: 1.0
            }),
            Picked::Budget("Daily budget reached")
        );
        assert_eq!(
            b(BudgetRefusal::Monthly {
                spent_usd: 9.0,
                limit_usd: 9.0
            }),
            Picked::Budget("Monthly budget reached")
        );
        assert_eq!(
            b(BudgetRefusal::PerRequest {
                estimate_usd: 1.0,
                limit_usd: 0.1
            }),
            Picked::Budget("Request over the per-request budget")
        );
        assert_eq!(
            b(BudgetRefusal::LedgerUnreadable),
            Picked::Budget("Spend ledger cannot be read")
        );
        // The old wording as a provider error is not a budget refusal.
        let e = |m: &str| Err(PickError::Llm(LlmError::Provider(m.into())));
        assert!(matches!(
            classify(e("daily fallback budget reached: $1.00 of $1.00")),
            Picked::Failed(_)
        ));
        assert_eq!(
            classify(Err(PickError::Llm(LlmError::Cancelled))),
            Picked::Cancelled
        );
        assert_eq!(classify(Ok(RoutinePick::default())), Picked::Nothing);
    }

    fn with_steps(steps: &str) -> Routine {
        serde_yaml_ng::from_str(&format!(
            "id: zz.x\nverb: show\ntriggers: [\"zz x\"]\nreversible: true\nstatus: active\nroutes:\n  - via: ui\n    steps:\n{steps}"
        ))
        .unwrap()
    }

    fn check(r: &Routine, values: &[(&str, &str)], request: &str) -> Result<(), AsksFirst> {
        let values: std::collections::BTreeMap<String, String> = values
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let installed = |b: &str| b == "com.example.notes";
        auto_run(
            r,
            false,
            &reflex_gate::WordGate::new(),
            &values,
            request,
            &installed,
        )
    }

    #[test]
    fn only_a_safe_pick_runs_without_asking() {
        use AsksFirst::*;
        let ok = |steps: &str| check(&with_steps(steps), &[], "zz");
        assert_eq!(ok("      - { press: cmd+4 }\n"), Ok(()));
        // An element found by its identifier: its label is read, and the
        // gate checks it again, when the step runs.
        assert_eq!(
            ok("      - ax_press: { role: MenuItem, identifier: year-view-menu-item }\n"),
            Ok(())
        );
        assert_eq!(ok("      - { launch: com.example.notes }\n"), Ok(()));
        assert_eq!(
            ok("      - { launch: com.example.other }\n"),
            Err(LaunchesUnknownApp)
        );
        assert_eq!(
            ok("      - { launch: \"{app}\" }\n"),
            Err(LaunchesUnknownApp)
        );
        assert_eq!(ok("      - { type: hello }\n"), Err(TypesText));
        assert_eq!(ok("      - { press: return }\n"), Err(GateAsks));
        assert_eq!(ok("      - { press: cmd+1, risk: menu }\n"), Err(Risky));
        assert_eq!(ok("      - { quit: com.example.notes }\n"), Err(Quits));
        let mut r = with_steps("      - { press: cmd+4 }\n");
        r.reversible = false;
        assert_eq!(check(&r, &[], "zz"), Err(Irreversible));
        let r = with_steps("      - { press: cmd+4 }\n");
        assert_eq!(
            auto_run(
                &r,
                true,
                &reflex_gate::WordGate::new(),
                &Default::default(),
                "zz",
                &|_| true
            ),
            Err(Irreversible)
        );
    }

    #[test]
    fn a_slot_value_must_be_in_the_users_own_words() {
        let r = with_steps("      - { press: cmd+4 }\n");
        let said = "open my chat with Maria Garcia, please";
        assert_eq!(check(&r, &[("person", "maria garcia")], said), Ok(()));
        assert_eq!(
            check(&r, &[("person", "jack smith")], said),
            Err(AsksFirst::InventedSlot)
        );
        // Word for word: a part of a word is not the word.
        assert_eq!(
            check(&r, &[("person", "mari")], said),
            Err(AsksFirst::InventedSlot)
        );
    }
}

#[cfg(test)]
mod several_parts_tests {
    use super::has_several_parts;

    #[test]
    fn a_request_joined_by_then_has_several_parts() {
        assert!(has_several_parts("open notes and then switch to calendar"));
        assert!(has_several_parts("open notes, then the week view"));
        assert!(!has_several_parts("show the whole year in my calendar"));
        assert!(!has_several_parts("then again"));
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::uncovered;
    use reflex_match::plan::AppNames;
    use reflex_types::{Routine, SlotValues};
    use std::collections::{BTreeMap, HashSet};

    fn shipped(id: &str) -> Routine {
        let calendar =
            match reflex_store::parse_yaml(include_str!("../../../maps/calendar.yaml")).unwrap() {
                reflex_store::YamlDoc::Map(m) => m.routines,
                reflex_store::YamlDoc::Routines(r) => r,
            };
        let system =
            reflex_store::system_routines(&HashSet::new(), &HashSet::new(), &HashSet::new());
        let direct = reflex_store::direct_routines(&HashSet::new(), &HashSet::new());
        calendar
            .into_iter()
            .chain(system)
            .chain(direct)
            .find(|r| r.id.as_str() == id)
            .unwrap_or_else(|| panic!("no routine {id}"))
    }

    fn left_out(request: &str, id: &str) -> Vec<String> {
        let r = shipped(id);
        let apps = AppNames::new();
        let sentence = crate::everyday::sentence(&r, &SlotValues::new(), &apps, "");
        uncovered(request, &r, &sentence, &BTreeMap::new(), &apps)
    }

    #[test]
    fn a_pick_that_drops_the_named_folder_leaves_words_out() {
        assert_eq!(
            left_out(
                "open the Reflex Bench folder on my desktop in finder",
                "finder.open_desktop"
            ),
            ["reflex", "bench"]
        );
        assert!(left_out("open my desktop folder in finder", "finder.open_desktop").is_empty());
    }

    #[test]
    fn a_paraphrase_of_the_routine_leaves_nothing_out() {
        for (request, id) in [
            (
                "zoom my calendar all the way out so I can see the whole year",
                "calendar.view_year",
            ),
            (
                "I want to see the entire month at once in my calendar",
                "calendar.view_month",
            ),
            ("show the week view in calendar", "calendar.view_week"),
            ("calendar day view", "calendar.view_day"),
        ] {
            assert!(
                left_out(request, id).is_empty(),
                "{request}: {:?}",
                left_out(request, id)
            );
        }
    }

    #[test]
    fn an_added_object_is_left_out() {
        assert_eq!(
            left_out(
                "show the year view of the budget calendar",
                "calendar.view_year"
            ),
            ["budget"]
        );
    }

    fn obsidian_search() -> Routine {
        match reflex_store::parse_yaml(include_str!("../../../maps/obsidian.yaml")).unwrap() {
            reflex_store::YamlDoc::Map(m) => m.routines,
            reflex_store::YamlDoc::Routines(r) => r,
        }
        .into_iter()
        .find(|r| r.id.as_str() == "obsidian.search_vault")
        .unwrap()
    }

    #[test]
    fn a_pick_in_another_app_than_the_one_named_leaves_the_app_out() {
        let r = obsidian_search();
        let mut apps = AppNames::new();
        apps.add("Notes", &["com.apple.Notes", "notes", "apple notes"]);
        apps.add("Obsidian", &["md.obsidian", "obsidian"]);
        let values = BTreeMap::from([("query".to_owned(), "kiwi jam".to_owned())]);
        let sentence = crate::everyday::sentence(&r, &SlotValues::new(), &apps, "");
        let left = |request: &str| uncovered(request, &r, &sentence, &values, &apps);
        // "notes" names Apple Notes; one of the vault search's triggers
        // uses the word, but the request is not about Obsidian.
        assert_eq!(left("er find kiwi jam in my notes please"), ["notes"]);
        // Named together with Obsidian, "notes" is just a word.
        assert!(left("look for kiwi jam across my obsidian notes").is_empty());
        assert!(left("search obsidian for kiwi jam").is_empty());
    }
}
