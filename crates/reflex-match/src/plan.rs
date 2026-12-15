//! Resolving a whole request into intents before any route is chosen:
//! clause splitting, redundant steps, and the intended-outcome sentence.

use crate::frames::Frames;
use reflex_types::{placeholders, render, Route, Routine, SlotValue, SlotValues, StepAction};
use std::collections::HashSet;

/// Words that join two clauses. `and then` and `after that` are handled as
/// one joint.
const JOINTS: &[&[&str]] = &[
    &["and", "then"],
    &["after", "that"],
    &["and", "also"],
    &["and"],
    &["then"],
    &["also"],
];

/// Every way of cutting the words at clause joints, from most clauses to
/// two: first at every joint, then at each joint alone. Each cut has at
/// least two non-empty clauses. Empty when the words have no joint.
pub fn cuts(words: &[String]) -> Vec<Vec<Vec<String>>> {
    // Joints as (start, length), left to right, not overlapping.
    let mut joints = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let hit = JOINTS.iter().find(|j| {
            words.len() >= i + j.len()
                && words[i..i + j.len()]
                    .iter()
                    .zip(j.iter())
                    .all(|(w, p)| w == p)
        });
        match hit {
            Some(j) => {
                joints.push((i, j.len()));
                i += j.len();
            }
            None => i += 1,
        }
    }
    let cut_at = |chosen: &[(usize, usize)]| -> Option<Vec<Vec<String>>> {
        let mut out = Vec::new();
        let mut from = 0;
        for &(at, len) in chosen {
            out.push(words[from..at].to_vec());
            from = at + len;
        }
        out.push(words[from..].to_vec());
        out.iter().all(|c| !c.is_empty()).then_some(out)
    };
    let mut all = Vec::new();
    if joints.len() > 1 {
        all.extend(cut_at(&joints));
    }
    for j in &joints {
        all.extend(cut_at(std::slice::from_ref(j)));
    }
    all
}

/// True when the routine's first route, in time-to-done order, opens its
/// app by itself: a deep link, or a first step that launches an app.
pub fn route_opens_app(routine: &Routine) -> bool {
    let Some(&first) = routine.routes_by_time_to_done().first() else {
        return false;
    };
    match &routine.routes[first] {
        Route::Link { .. } => true,
        Route::Ui { steps } => steps
            .first()
            .is_some_and(|s| matches!(s.action, StepAction::Launch(_) | StepAction::Open(_))),
        Route::Api { .. } => false,
    }
}

/// True when the routine only opens or brings forward its app: its frame
/// is `open`, `show` or `switch to` and it takes no slot.
pub fn only_opens_app(routine: &Routine, frames: &Frames) -> bool {
    routine.valid_for.is_some()
        && routine.slots.is_empty()
        && frames
            .of_routine(routine)
            .is_some_and(|f| matches!(f.verb.as_str(), "open" | "show" | "switch to"))
}

/// Slots whose value is typed or set into a field. The intended-outcome
/// sentence never shows them: the field may be secure.
pub fn typed_slots(routine: &Routine) -> HashSet<String> {
    let mut out = HashSet::new();
    for step in routine.routes.iter().flat_map(Route::steps) {
        let text = match &step.action {
            StepAction::Type(t) => t,
            StepAction::AxSet { value, .. } => value,
            _ => continue,
        };
        out.extend(placeholders(text).unwrap_or_default());
    }
    out
}

/// The intended outcome in a short sentence: the routine's first trigger
/// with its slot values, first letter capitalized, and the app when the
/// trigger does not name it. A slot typed into a field shows as `…`.
pub fn sentence(routine: &Routine, slots: &SlotValues) -> String {
    let hidden = typed_slots(routine);
    let mut shown = SlotValues::new();
    for name in routine.slots.keys() {
        let v = match slots.get(name) {
            Some(v) if !hidden.contains(name) => v.clone(),
            _ => SlotValue::Text("…".into()),
        };
        shown.insert(name.clone(), v);
    }
    let base = routine.triggers.first().cloned().unwrap_or_default();
    // Field placeholders such as `{person.name}` render the display value.
    let base = base.replace(".name}", "}");
    let mut s = render(&base, &shown).unwrap_or(base);
    if let Some(v) = &routine.valid_for {
        let app = v.app.as_str();
        if app != "system" && !s.to_lowercase().contains(&app.to_lowercase()) {
            s.push_str(&format!(" in {}", capitalize(app)));
        }
    }
    capitalize(&s)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::normalize;
    use reflex_types::Entity;

    fn r(json: &str) -> Routine {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn cuts_at_joints() {
        let c = cuts(&normalize("open slack and message jack"));
        assert_eq!(c.len(), 1);
        assert_eq!(
            c[0],
            vec![normalize("open slack"), normalize("message jack")]
        );
        let c = cuts(&normalize("open safari and then search for flights"));
        assert_eq!(c[0][1], normalize("search for flights"));
        let c = cuts(&normalize("mute and pause the music then lock the screen"));
        assert_eq!(c[0].len(), 3);
        assert_eq!(c.len(), 3);
        assert!(cuts(&normalize("open slack")).is_empty());
        assert!(cuts(&normalize("and")).is_empty());
    }

    #[test]
    fn routes_that_open_their_app() {
        let dm = r(
            r#"{"id":"slack.dm","triggers":["dm {person}"],"reversible":false,
            "slots":{"person":{"type":"Contact"}},
            "routes":[{"via":"link","open":"slack://user?id={person.user_id}"}]}"#,
        );
        assert!(route_opens_app(&dm));
        let mute = r(r#"{"id":"m","triggers":["mute"],"reversible":true,
            "routes":[{"via":"api","call":"system.mute"}]}"#);
        assert!(!route_opens_app(&mute));
        let ui = r(
            r#"{"id":"d","triggers":["open downloads"],"reversible":true,
            "routes":[{"via":"ui","steps":[{"launch":"finder"},{"press":"cmd+alt+l"}]}]}"#,
        );
        assert!(route_opens_app(&ui));
    }

    #[test]
    fn sentences_hide_typed_text() {
        let dm = r(
            r#"{"id":"slack.dm","triggers":["message {person} on slack saying {text}"],"reversible":false,
            "valid_for":{"app":"slack"},
            "slots":{"person":{"type":"Contact"},"text":{"type":"String"}},
            "routes":[{"via":"ui","steps":[{"type":"{text}"}]}]}"#,
        );
        let mut slots = SlotValues::new();
        slots.insert(
            "person".into(),
            SlotValue::Entity(Entity {
                name: "Jack Smith".into(),
                app: "slack".into(),
                kind: reflex_types::SlotType::Contact,
                ids: Default::default(),
                resolved_by: reflex_types::ResolvedBy::User,
                last_used: None,
            }),
        );
        slots.insert("text".into(), SlotValue::Text("hunter2".into()));
        let s = sentence(&dm, &slots);
        assert_eq!(s, "Message Jack Smith on slack saying …");
        assert!(!s.contains("hunter2"));
        let open = r(
            r#"{"id":"o","triggers":["open downloads"],"reversible":true,
            "valid_for":{"app":"finder"},"routes":[{"via":"ui","steps":[]}]}"#,
        );
        assert_eq!(
            sentence(&open, &SlotValues::new()),
            "Open downloads in Finder"
        );
    }
}
