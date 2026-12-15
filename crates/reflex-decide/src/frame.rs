//! Verb-frame restriction of the tier 2 choice (amendment 2).
//!
//! After the leading verb, the candidate list given to the decision model
//! holds only routines of that verb's frame, and a slot question holds only
//! candidates of the frame's object types. Fewer options means a shorter
//! prompt and fewer ways to be wrong.
//!
//! A wrong frame must not hide the right answer silently. The fallback is
//! fixed and measured by the benchmark:
//!
//! - intent: when no routine of the shortlist belongs to the frame, or when
//!   the model answers "none of these" to the restricted question, the
//!   question is asked again unrestricted, and that answer stands;
//! - slot: a candidate whose type is unknown is kept. When the frame drops
//!   some candidates, the restricted question offers the kept ones plus
//!   "none of these"; that answer, or no candidate kept at all, asks the
//!   question again unrestricted. A single kept candidate is therefore
//!   still confirmed by the model, never taken silently. When the frame
//!   drops nothing, the restricted question is the unrestricted one.
//!
//! Unrestricted behaviour is the default everywhere: every function here
//! takes `Option<&VerbFrame>`, and `None` changes nothing.
//!
//! The frames themselves ship in `reflex-match`, which depends on this
//! crate, so they are passed in by the caller.

use crate::question::{intent_question, slot_question, IntentQuestion, NONE_OF_THESE};
use reflex_types::{
    CancelToken, DecideContext, DecideError, DecideQuestion, DecisionModel, ObjectType, Routine,
    RoutineId, VerbFrame,
};
use serde::{Deserialize, Serialize};

fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// True when the routine's `verb` names this frame, by its verb or one of
/// its aliases. A routine with no verb belongs to no frame.
pub fn routine_in_frame(routine: &Routine, frame: &VerbFrame) -> bool {
    verb_in_frame(routine.verb.as_deref(), frame)
}

/// True when `verb` names this frame, by its verb or one of its aliases.
pub fn verb_in_frame(verb: Option<&str>, frame: &VerbFrame) -> bool {
    let Some(verb) = verb else {
        return false;
    };
    let v = norm(verb);
    std::iter::once(&frame.verb)
        .chain(&frame.aliases)
        .any(|f| norm(f) == v)
}

/// The routines of the frame, in order. With no frame, all of them.
pub fn restrict_routines<'a>(
    routines: &[&'a Routine],
    frame: Option<&VerbFrame>,
) -> Vec<&'a Routine> {
    match frame {
        None => routines.to_vec(),
        Some(f) => routines
            .iter()
            .copied()
            .filter(|r| routine_in_frame(r, f))
            .collect(),
    }
}

/// A slot candidate with the kind of object it is, when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedCandidate {
    /// The candidate as shown to the model.
    pub text: String,
    /// The kind of object, when the source knows it (installed apps, open
    /// tabs, entity cache, recent files).
    #[serde(default)]
    pub object: Option<ObjectType>,
}

/// Indexes of the candidates the frame allows: those of one of its object
/// types, and those of unknown type. With no frame, all of them.
pub fn restrict_candidates(candidates: &[TypedCandidate], frame: Option<&VerbFrame>) -> Vec<usize> {
    (0..candidates.len())
        .filter(|&i| match (frame, candidates[i].object) {
            (Some(f), Some(o)) => f.objects.contains(&o),
            _ => true,
        })
        .collect()
}

/// An intent question built under an optional frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FramedIntent {
    /// The question over the restricted shortlist, or `None` when no
    /// routine of the shortlist belongs to the frame.
    pub restricted: Option<IntentQuestion>,
    /// The question over the whole shortlist: the fallback.
    pub unrestricted: IntentQuestion,
}

/// [`intent_question`] under an optional frame. With no frame the restricted
/// question is the unrestricted one.
pub fn intent_question_in(
    request: &str,
    routines: &[&Routine],
    frame: Option<&VerbFrame>,
    context: &DecideContext,
) -> FramedIntent {
    let unrestricted = intent_question(request, routines, context);
    let kept = restrict_routines(routines, frame);
    let restricted = if frame.is_none() {
        Some(unrestricted.clone())
    } else if kept.is_empty() {
        None
    } else {
        Some(intent_question(request, &kept, context))
    };
    FramedIntent {
        restricted,
        unrestricted,
    }
}

/// A slot question built under an optional frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FramedSlot {
    /// The question over the allowed candidates, followed by "none of
    /// these" when the frame dropped some; `None` when it kept none.
    pub restricted: Option<DecideQuestion>,
    /// Index in the full candidate list of each allowed candidate, in the
    /// order of the restricted options.
    pub kept: Vec<usize>,
    /// The question over every candidate: the fallback.
    pub unrestricted: DecideQuestion,
}

/// [`slot_question`] under an optional frame.
pub fn slot_question_in(
    request: &str,
    slot: &str,
    candidates: &[TypedCandidate],
    frame: Option<&VerbFrame>,
    context: &DecideContext,
) -> FramedSlot {
    let all: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
    let unrestricted = slot_question(request, slot, &all, context);
    let kept = restrict_candidates(candidates, frame);
    let restricted = if kept.len() == all.len() {
        Some(unrestricted.clone())
    } else if kept.is_empty() {
        None
    } else {
        let mut texts: Vec<&str> = kept.iter().map(|&i| all[i]).collect();
        texts.push(NONE_OF_THESE);
        Some(slot_question(request, slot, &texts, context))
    };
    FramedSlot {
        restricted,
        kept,
        unrestricted,
    }
}

/// Why a restricted question was asked again unrestricted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    /// No routine or candidate of the shortlist fits the frame.
    EmptyRestriction,
    /// The model answered "none of these" to the restricted question.
    AnsweredNone,
}

/// The outcome of a framed decision.
#[derive(Debug, Clone, PartialEq)]
pub struct FramedAnswer {
    /// The chosen option, as an index into the unrestricted options.
    pub option: usize,
    /// Its probability in the answer that decided.
    pub prob: f32,
    /// Set when the restricted question fell back to the unrestricted one.
    pub fallback: Option<Fallback>,
    /// Model calls made: 1 or 2.
    pub calls: usize,
}

impl FramedAnswer {
    /// For an intent question, the routine chosen, or `None` for "none of
    /// these".
    pub fn routine<'a>(&self, q: &'a FramedIntent) -> Option<&'a RoutineId> {
        q.unrestricted.routine_at(self.option)
    }
}

fn best(
    model: &dyn DecisionModel,
    q: &DecideQuestion,
    cancel: &CancelToken,
) -> Result<(usize, f32), DecideError> {
    let answer = model.decide(q, cancel)?;
    if answer.probs.len() != q.options.len() {
        return Err(DecideError::Runtime(format!(
            "{} probabilities for {} options",
            answer.probs.len(),
            q.options.len()
        )));
    }
    answer
        .best()
        .ok_or_else(|| DecideError::Runtime("empty answer".into()))
}

/// Answers a framed intent question with the fallback rule of this module.
pub fn decide_intent(
    model: &dyn DecisionModel,
    q: &FramedIntent,
    cancel: &CancelToken,
) -> Result<FramedAnswer, DecideError> {
    let ask_unrestricted = |fallback, calls: usize| -> Result<FramedAnswer, DecideError> {
        let (option, prob) = best(model, &q.unrestricted.question, cancel)?;
        Ok(FramedAnswer {
            option,
            prob,
            fallback,
            calls: calls + 1,
        })
    };
    let Some(r) = &q.restricted else {
        return ask_unrestricted(Some(Fallback::EmptyRestriction), 0);
    };
    let (option, prob) = best(model, &r.question, cancel)?;
    if option == r.none_index {
        if r == &q.unrestricted {
            // Not restricted: "none" is the answer.
            return Ok(FramedAnswer {
                option: q.unrestricted.none_index,
                prob,
                fallback: None,
                calls: 1,
            });
        }
        return ask_unrestricted(Some(Fallback::AnsweredNone), 1);
    }
    let id = &r.routine_ids[option];
    let option = q
        .unrestricted
        .routine_ids
        .iter()
        .position(|u| u == id)
        .ok_or_else(|| DecideError::Runtime("restricted routine not in the shortlist".into()))?;
    Ok(FramedAnswer {
        option,
        prob,
        fallback: None,
        calls: 1,
    })
}

/// Answers a framed slot question with the fallback rule of this module.
pub fn decide_slot(
    model: &dyn DecisionModel,
    q: &FramedSlot,
    cancel: &CancelToken,
) -> Result<FramedAnswer, DecideError> {
    let ask_unrestricted = |fallback, calls: usize| -> Result<FramedAnswer, DecideError> {
        let (option, prob) = best(model, &q.unrestricted, cancel)?;
        Ok(FramedAnswer {
            option,
            prob,
            fallback: Some(fallback),
            calls: calls + 1,
        })
    };
    let Some(r) = &q.restricted else {
        return ask_unrestricted(Fallback::EmptyRestriction, 0);
    };
    let (i, prob) = best(model, r, cancel)?;
    match q.kept.get(i) {
        // Past the kept candidates: "none of these".
        None => ask_unrestricted(Fallback::AnsweredNone, 1),
        Some(&option) => Ok(FramedAnswer {
            option,
            prob,
            fallback: None,
            calls: 1,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::NONE_OF_THESE;
    use crate::shortlist::tests::routine;
    use crate::FakeDecider;
    use reflex_types::{DecideAnswer, RiskClass};

    fn frame(verb: &str, aliases: &[&str], objects: &[ObjectType]) -> VerbFrame {
        VerbFrame {
            verb: verb.into(),
            aliases: aliases.iter().map(|a| (*a).into()).collect(),
            objects: objects.to_vec(),
            required_slots: vec![],
            risk: RiskClass::Reversible,
        }
    }

    fn with_verb(mut r: Routine, verb: &str) -> Routine {
        r.verb = Some(verb.into());
        r
    }

    fn catalog() -> Vec<Routine> {
        vec![
            with_verb(routine("slack.open", &["open slack"]), "open"),
            with_verb(routine("slack.close", &["close slack"]), "close"),
            with_verb(
                routine("slack.dm", &["message {person} on slack"]),
                "message",
            ),
            routine("system.mute", &["mute"]),
        ]
    }

    #[test]
    fn routines_are_kept_by_verb_or_alias() {
        let cat = catalog();
        let refs: Vec<&Routine> = cat.iter().collect();
        let open = frame("open", &["launch"], &[ObjectType::App]);
        let kept = restrict_routines(&refs, Some(&open));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id.as_str(), "slack.open");
        assert_eq!(restrict_routines(&refs, None).len(), 4);
        let r = with_verb(routine("x", &["launch x"]), " Launch ");
        assert!(routine_in_frame(&r, &open));
        // No verb, no frame.
        assert!(!routine_in_frame(&cat[3], &open));
    }

    #[test]
    fn no_frame_changes_nothing() {
        let cat = catalog();
        let refs: Vec<&Routine> = cat.iter().collect();
        let ctx = DecideContext::default();
        let f = intent_question_in("open slack", &refs, None, &ctx);
        assert_eq!(f.restricted.as_ref(), Some(&f.unrestricted));
        assert_eq!(f.unrestricted, intent_question("open slack", &refs, &ctx));
        let cands = [
            TypedCandidate {
                text: "a".into(),
                object: Some(ObjectType::App),
            },
            TypedCandidate {
                text: "b".into(),
                object: None,
            },
        ];
        let s = slot_question_in("x", "s", &cands, None, &ctx);
        assert_eq!(s.restricted.as_ref(), Some(&s.unrestricted));
        assert_eq!(s.kept, vec![0, 1]);
    }

    #[test]
    fn restricted_intent_has_fewer_options_and_maps_back() {
        let cat = catalog();
        let refs: Vec<&Routine> = cat.iter().collect();
        let close = frame("close", &[], &[ObjectType::App]);
        let f = intent_question_in(
            "close slack",
            &refs,
            Some(&close),
            &DecideContext::default(),
        );
        let r = f.restricted.as_ref().unwrap();
        assert_eq!(r.question.options.len(), 2);
        assert_eq!(r.question.options[1], NONE_OF_THESE);
        assert_eq!(f.unrestricted.question.options.len(), 5);
        let a = decide_intent(&FakeDecider::new(), &f, &CancelToken::new()).unwrap();
        assert_eq!(a.routine(&f).unwrap().as_str(), "slack.close");
        assert_eq!((a.calls, a.fallback), (1, None));
    }

    #[test]
    fn a_wrong_frame_falls_back_instead_of_hiding_the_answer() {
        let cat = catalog();
        let refs: Vec<&Routine> = cat.iter().collect();
        let ctx = DecideContext::default();
        // "close" frame, but the user asked to open: restricted shortlist
        // holds only slack.close, the model says none, and the unrestricted
        // question finds slack.open.
        let close = frame("close", &[], &[ObjectType::App]);
        let f = intent_question_in("open slack", &refs, Some(&close), &ctx);
        let a = decide_intent(&FakeDecider::new(), &f, &CancelToken::new()).unwrap();
        assert_eq!(a.fallback, Some(Fallback::AnsweredNone));
        assert_eq!(a.calls, 2);
        assert_eq!(a.routine(&f).unwrap().as_str(), "slack.open");
        // A frame no routine belongs to: empty restriction, one call.
        let play = frame("play", &[], &[ObjectType::Media]);
        let f = intent_question_in("open slack", &refs, Some(&play), &ctx);
        assert!(f.restricted.is_none());
        let a = decide_intent(&FakeDecider::new(), &f, &CancelToken::new()).unwrap();
        assert_eq!(a.fallback, Some(Fallback::EmptyRestriction));
        assert_eq!(a.calls, 1);
        assert_eq!(a.routine(&f).unwrap().as_str(), "slack.open");
        // Unrestricted "none" is final.
        let f = intent_question_in("order a pizza", &refs, None, &ctx);
        let a = decide_intent(&FakeDecider::new(), &f, &CancelToken::new()).unwrap();
        assert_eq!(a.option, f.unrestricted.none_index);
        assert_eq!((a.calls, a.fallback), (1, None));
    }

    #[test]
    fn slot_candidates_are_restricted_by_object_type() {
        let ctx = DecideContext::default();
        let c = |t: &str, o: Option<ObjectType>| TypedCandidate {
            text: t.into(),
            object: o,
        };
        let cands = [
            c("Slack", Some(ObjectType::App)),
            c("#slack-help", Some(ObjectType::Conversation)),
            c("slack-notes.txt", Some(ObjectType::File)),
            c("Slack Desk", None),
        ];
        let quit = frame("quit", &[], &[ObjectType::App]);
        let s = slot_question_in("quit slack", "object", &cands, Some(&quit), &ctx);
        assert_eq!(s.kept, vec![0, 3], "unknown types are kept");
        assert_eq!(
            s.restricted.as_ref().unwrap().options,
            vec!["Slack", "Slack Desk", NONE_OF_THESE]
        );
        // The answer maps back to the full candidate list.
        let pick = |n: usize| {
            FakeDecider::from_fn(move |q| {
                let mut probs = vec![0.0; q.options.len()];
                probs[n.min(q.options.len() - 1)] = 1.0;
                Ok(DecideAnswer { probs })
            })
        };
        let a = decide_slot(&pick(1), &s, &CancelToken::new()).unwrap();
        assert_eq!((a.option, a.calls, a.fallback), (3, 1, None));

        // One allowed candidate is still asked, with "none of these", and
        // "none" asks again over every candidate: a wrong frame does not
        // hide the answer.
        let s = slot_question_in("quit slack", "object", &cands[..3], Some(&quit), &ctx);
        assert_eq!(
            s.restricted.as_ref().unwrap().options,
            vec!["Slack", NONE_OF_THESE]
        );
        let a = decide_slot(&pick(0), &s, &CancelToken::new()).unwrap();
        assert_eq!((a.option, a.calls, a.fallback), (0, 1, None));
        let a = decide_slot(&pick(2), &s, &CancelToken::new()).unwrap();
        assert_eq!((a.option, a.calls), (2, 2));
        assert_eq!(a.fallback, Some(Fallback::AnsweredNone));

        // None allowed: asked unrestricted.
        let play = frame("play", &[], &[ObjectType::Media]);
        let s = slot_question_in("play slack", "object", &cands[..3], Some(&play), &ctx);
        assert!(s.restricted.is_none() && s.kept.is_empty());
        let a = decide_slot(&pick(1), &s, &CancelToken::new()).unwrap();
        assert_eq!(
            (a.option, a.fallback),
            (1, Some(Fallback::EmptyRestriction))
        );

        // A frame that drops nothing asks the unrestricted question.
        let open = frame(
            "open",
            &[],
            &[ObjectType::App, ObjectType::Conversation, ObjectType::File],
        );
        let s = slot_question_in("open slack", "object", &cands, Some(&open), &ctx);
        assert_eq!(s.restricted.as_ref(), Some(&s.unrestricted));
    }
}
