//! The model picks an existing routine for a request no saved phrase
//! matched (D38). The model never writes steps: it is given a short list of
//! existing, reversible routines and answers one id or none. The user is
//! asked "Did you mean …?" before anything runs.
//!
//! What leaves the machine, and only when the fallback is configured: the
//! request text and, per option, its id, its sentence, up to three of its
//! phrases and its slot names ([`reflex_plan::pick`]). Nothing from the
//! screen, the vocabulary or the entity cache.

use reflex_match::plan::AppNames;
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick, MAX_PHRASES};
use reflex_types::{CancelToken, LlmError, Routine, SlotValues, Status, StepAction};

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

/// The options for one request: at most [`MAX_ROUTINE_OPTIONS`] of the
/// given routines, best first by a cheap deterministic score (how many of
/// the request's words, stop words left out, occur in the routine's
/// triggers and sentence; ties by id), each with its sentence, up to three
/// triggers (placeholders as written) and its slot names.
pub fn options(request: &str, routines: &[Routine], apps: &AppNames) -> Vec<RoutineOption> {
    let mut scored = scored(request, routines, apps);
    scored.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.id.cmp(&y.id)));
    scored
        .into_iter()
        .take(MAX_ROUTINE_OPTIONS)
        .map(|(_, o)| o)
        .collect()
}

/// The options for one request when the app in question has menu routines
/// ([`crate::menus`]): at most [`MAX_ROUTINE_OPTIONS`]. First the other
/// routines (hand-written, learned, generated open routines) that share a
/// word with the request, best first; then the app's menu routines, best
/// first (a wording that shares no word with a menu title, "make the text
/// bigger" for "Zoom In", still gets them); then the other routines that
/// share no word. Ties by id. Menu routines of other apps are never
/// offered: the caller passes only the app's.
pub fn options_with_menus(
    request: &str,
    routines: &[Routine],
    menus: &[Routine],
    apps: &AppNames,
) -> Vec<RoutineOption> {
    let order = |v: &mut Vec<(usize, RoutineOption)>| {
        v.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.id.cmp(&y.id)));
    };
    let (mut hit, mut rest): (Vec<_>, Vec<_>) = scored(request, routines, apps)
        .into_iter()
        .partition(|(score, _)| *score > 0);
    let mut menu = scored(request, menus, apps);
    order(&mut hit);
    order(&mut menu);
    order(&mut rest);
    hit.into_iter()
        .chain(menu)
        .chain(rest)
        .take(MAX_ROUTINE_OPTIONS)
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
                phrases: r.triggers.iter().take(MAX_PHRASES).cloned().collect(),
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
        assert_eq!(o.len(), MAX_ROUTINE_OPTIONS);
        assert_eq!(o[0].id.as_str(), "zz.week");
        assert_eq!(o[0].phrases, vec!["show the week view".to_string()]);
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
}
